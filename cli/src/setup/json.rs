//! Edits of Claude Code's `.claude.json`.
//!
//! The file belongs to Claude Code and holds much more than MCP servers. So this module never
//! writes the document again: it finds byte ranges and replaces only those.

use std::fmt;
use std::ops::Range;

use serde::Serialize;
use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::Value;
use serde_json::json;
use serde_json::value::RawValue;

use super::SERVER_NAME;

const SERVERS: &str = "mcpServers";

/// Returns the new text, or `None` when nothing has to change.
pub fn add(text: Option<&str>, command: &str) -> Result<Option<String>, String> {
    let entry = json!({"type": "stdio", "command": command, "args": ["mcp"], "env": {}});
    let mut text = text.unwrap_or("{}\n").to_owned();

    let top = top_level(&text)?;
    let Some(servers) = object_member(&text, &top, SERVERS)? else {
        let servers = json!({ SERVER_NAME: entry });
        return set(&text, top, SERVERS, &servers).map(Some);
    };
    let Some(mut ours) = object_member(&text, &servers, SERVER_NAME)? else {
        return set(&text, servers, SERVER_NAME, &entry).map(Some);
    };

    let mut changed = false;
    for key in ["type", "command", "args"] {
        let wanted = &entry[key];
        let current = find(&text, &ours, key)?;
        let same = current.is_some_and(|m| {
            serde_json::from_str::<Value>(&text[m.value]).is_ok_and(|value| value == *wanted)
        });
        if !same {
            let before = text.len();
            text = set(&text, ours.clone(), key, wanted)?;
            ours.end = ours.end + text.len() - before;
            changed = true;
        }
    }
    Ok(changed.then_some(text))
}

pub fn remove(text: &str) -> Result<Option<String>, String> {
    let top = top_level(text)?;
    let Some(servers) = object_member(text, &top, SERVERS)? else {
        return Ok(None);
    };
    if find(text, &servers, SERVER_NAME)?.is_none() {
        return Ok(None);
    }
    let all = members(text, &servers)?;
    let index = all.iter().position(|m| m.name == SERVER_NAME).unwrap_or(0);
    // Take one neighbouring comma along.
    let cut = match (index.checked_sub(1), all.get(index + 1)) {
        (Some(previous), _) => all[previous].value.end..all[index].value.end,
        (None, Some(next)) => all[index].key.start..next.key.start,
        (None, None) => servers.start + 1..servers.end - 1,
    };
    Ok(Some(splice(text, cut, "")))
}

struct Member {
    name: String,
    key: Range<usize>,
    value: Range<usize>,
}

fn top_level(text: &str) -> Result<Range<usize>, String> {
    let raw: &RawValue =
        serde_json::from_str(text).map_err(|e| format!("the file is not valid JSON: {e}"))?;
    let range = range_in(text, raw);
    if is_object(text, &range) {
        Ok(range)
    } else {
        Err("the file does not contain a JSON object".into())
    }
}

/// The range of an object below `parent`, or `None` when the key does not exist.
fn object_member(
    text: &str,
    parent: &Range<usize>,
    name: &str,
) -> Result<Option<Range<usize>>, String> {
    match find(text, parent, name)? {
        None => Ok(None),
        Some(member) if is_object(text, &member.value) => Ok(Some(member.value)),
        Some(_) => Err(format!("\"{name}\" in the file is not an object")),
    }
}

fn find(text: &str, object: &Range<usize>, name: &str) -> Result<Option<Member>, String> {
    let mut hits = members(text, object)?
        .into_iter()
        .filter(|m| m.name == name);
    let first = hits.next();
    if hits.next().is_some() {
        return Err(format!("\"{name}\" occurs more than once"));
    }
    Ok(first)
}

fn members(text: &str, object: &Range<usize>) -> Result<Vec<Member>, String> {
    struct Members;
    impl<'de> Visitor<'de> for Members {
        type Value = Vec<(&'de RawValue, &'de RawValue)>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an object")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut all = Vec::new();
            while let Some(entry) = map.next_entry()? {
                all.push(entry);
            }
            Ok(all)
        }
    }
    let pairs = serde_json::Deserializer::from_str(&text[object.clone()])
        .deserialize_map(Members)
        .map_err(|e| format!("the file is not valid JSON: {e}"))?;
    Ok(pairs
        .into_iter()
        .map(|(key, value)| Member {
            // A key with a lone surrogate is no Rust string, but it is not ours either.
            name: serde_json::from_str(key.get()).unwrap_or_else(|_| key.get().to_owned()),
            key: range_in(text, key),
            value: range_in(text, value),
        })
        .collect())
}

/// `raw` must be borrowed from `text`.
fn range_in(text: &str, raw: &RawValue) -> Range<usize> {
    let start = raw.get().as_ptr() as usize - text.as_ptr() as usize;
    start..start + raw.get().len()
}

fn is_object(text: &str, range: &Range<usize>) -> bool {
    text[range.clone()].starts_with('{')
}

fn splice(text: &str, range: Range<usize>, new: &str) -> String {
    [&text[..range.start], new, &text[range.end..]].concat()
}

/// Sets one member of `object`, in the style of the lines around it.
fn set(text: &str, object: Range<usize>, name: &str, value: &Value) -> Result<String, String> {
    let all = members(text, &object)?;
    if let Some(member) = all.iter().find(|m| m.name == name) {
        let indent = own_line_indent(text, member.key.start);
        let new = render(text, value, indent)?;
        return Ok(splice(text, member.value.clone(), &new));
    }
    let key = Value::from(name).to_string();
    if let Some(last) = all.last() {
        let head = &text[..last.key.start];
        let gap = &head[head.trim_end().len()..];
        let indent = own_line_indent(text, last.key.start);
        let new = match indent {
            Some(indent) => format!(
                ",{}{indent}{key}: {}",
                newline(text),
                render(text, value, Some(indent))?
            ),
            None => format!(
                ",{gap}{key}{}{}",
                &text[last.key.end..last.value.start],
                render(text, value, None)?
            ),
        };
        return Ok(splice(text, last.value.end..last.value.end, &new));
    }
    let new = if text.contains('\n') {
        let line_start = text[..object.start].rfind('\n').map_or(0, |i| i + 1);
        let line = &text[line_start..object.start];
        let outer = &line[..line.len() - line.trim_start().len()];
        let inner = format!("{outer}{}", unit(text));
        let nl = newline(text);
        let value = render(text, value, Some(&inner))?;
        format!("{{{nl}{inner}{key}: {value}{nl}{outer}}}")
    } else {
        format!("{{{key}:{}}}", render(text, value, None)?)
    };
    Ok(splice(text, object, &new))
}

/// The indentation of the token at `position`, if the token is the first one on its line.
fn own_line_indent(text: &str, position: usize) -> Option<&str> {
    let line = &text[text[..position].rfind('\n')? + 1..position];
    line.trim_start().is_empty().then_some(line)
}

fn newline(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// One level of indentation: that of the first top-level key.
fn unit(text: &str) -> &str {
    text.find('"')
        .and_then(|key| own_line_indent(text, key))
        .filter(|indent| !indent.is_empty())
        .unwrap_or("  ")
}

/// Without `indent` on a single line.
fn render(text: &str, value: &Value, indent: Option<&str>) -> Result<String, String> {
    let Some(indent) = indent else {
        return Ok(value.to_string());
    };
    let mut out = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(unit(text).as_bytes());
    value
        .serialize(&mut serde_json::Serializer::with_formatter(
            &mut out, formatter,
        ))
        .map_err(|e| e.to_string())?;
    let out = String::from_utf8(out).map_err(|e| e.to_string())?;
    Ok(out.replace('\n', &format!("{}{indent}", newline(text))))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"C:\Program Files\BarWren\barwren.exe";

    fn added(text: &str) -> String {
        let new = add(Some(text), EXE).unwrap().unwrap();
        let servers = object_member(&new, &top_level(&new).unwrap(), SERVERS);
        let entry = object_member(&new, &servers.unwrap().unwrap(), SERVER_NAME);
        let entry: Value = serde_json::from_str(&new[entry.unwrap().unwrap()]).unwrap();
        assert_eq!(entry["type"], "stdio");
        assert_eq!(entry["command"], EXE);
        assert_eq!(entry["args"], json!(["mcp"]));
        assert_eq!(add(Some(&new), EXE).unwrap(), None, "second run");
        new
    }

    #[test]
    fn creates_a_new_document() {
        let new = add(None, r"C:\r.exe").unwrap().unwrap();
        let expected = r#"{
  "mcpServers": {
    "barwren": {
      "type": "stdio",
      "command": "C:\\r.exe",
      "args": [
        "mcp"
      ],
      "env": {}
    }
  }
}
"#;
        assert_eq!(new, expected);
    }

    #[test]
    fn keeps_every_other_byte() {
        for (text, name) in [
            (
                "{\n\t\"z\": 1.10,\n\t\"mcpServers\": {\n\t\t\"b\": {\"x\": 12345678901234567890123},\n\t\t\"a\": { }\n\t},\n\t\"big\": 1E400, \"s\": \"\\u00e7\"\n}\n",
                "tabs",
            ),
            (
                "{\r\n    \"mcpServers\": {\r\n        \"a\": {}\r\n    }\r\n}",
                "crlf",
            ),
            (
                r#"{"a":-0.0,"mcpServers":{"x":{"command":"y"}},"b":[1,2]}"#,
                "compact",
            ),
            (
                r#"{ "mcpServers": { "x": {} }, "b": "\ud800" }"#,
                "one line",
            ),
        ] {
            let new = added(text);
            assert_eq!(remove(&new).unwrap().as_deref(), Some(text), "{name}");
            assert_eq!(new.contains("\r\n"), text.contains("\r\n"));
            if text.contains("\r\n") {
                assert_eq!(new.matches('\n').count(), new.matches("\r\n").count());
            }
        }
    }

    #[test]
    fn follows_the_style_of_the_file() {
        let new = added("{\n    \"a\": 1,\n    \"mcpServers\": {}\n}\n");
        assert!(
            new.starts_with(
                "{\n    \"a\": 1,\n    \"mcpServers\": {\n        \"barwren\": {\n            \"type\""
            ),
            "{new}"
        );
        assert!(new.ends_with("        }\n    }\n}\n"), "{new}");
        assert!(!added(r#"{"a":1}"#).contains('\n'));
        assert!(added("{}").starts_with(r#"{"mcpServers":{"barwren":{"type""#));
    }

    #[test]
    fn updates_only_our_keys() {
        let text = r#"{
  "mcpServers": {
    "barwren": {
      "command": "C:\\old\\barwren.exe",
      "timeout": 5.0,
      "args": ["mcp"],
      "env": {"KEEP": "me"}
    },
    "other": {}
  }
}"#;
        let expected = text
            .replace(
                r"C:\\old\\barwren.exe",
                r"C:\\Program Files\\BarWren\\barwren.exe",
            )
            .replace(
                r#""env": {"KEEP": "me"}"#,
                "\"env\": {\"KEEP\": \"me\"},\n      \"type\": \"stdio\"",
            );
        assert_eq!(added(text), expected);
    }

    #[test]
    fn removes_only_our_entry() {
        assert_eq!(remove("{}").unwrap(), None);
        assert_eq!(remove(r#"{"mcpServers":{"a":{}}}"#).unwrap(), None);
        for (text, expected) in [
            (r#"{"mcpServers":{"barwren":{}}}"#, r#"{"mcpServers":{}}"#),
            (
                r#"{"mcpServers":{"barwren":{}, "b":{}}}"#,
                r#"{"mcpServers":{"b":{}}}"#,
            ),
            (
                r#"{"mcpServers":{"a":{}, "barwren":{}, "b":{}}}"#,
                r#"{"mcpServers":{"a":{}, "b":{}}}"#,
            ),
        ] {
            assert_eq!(remove(text).unwrap().as_deref(), Some(expected));
        }
    }

    #[test]
    fn refuses_what_it_does_not_understand() {
        for text in [
            "",
            "{",
            "[]",
            "null",
            "{} x",
            "{\"a\":1,}",
            r#"{"mcpServers":[]}"#,
            r#"{"mcpServers":null}"#,
            r#"{"mcpServers":{"barwren":"x"}}"#,
            r#"{"mcpServers":{},"mcpServers":{}}"#,
            r#"{"mcpServers":{"barwren":{},"barwren":{}}}"#,
        ] {
            assert!(add(Some(text), EXE).is_err(), "{text}");
            assert!(
                text.contains("\"x\"") || remove(text).is_err(),
                "remove {text}"
            );
        }
    }
}
