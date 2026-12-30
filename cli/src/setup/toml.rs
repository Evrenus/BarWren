//! Edits of Codex's `config.toml`.

use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, TableLike, Value};

use super::SERVER_NAME;

const SERVERS: &str = "mcp_servers";

/// Returns the new text, or `None` when nothing has to change.
pub fn add(text: Option<&str>, command: &str) -> Result<Option<String>, String> {
    let text = text.unwrap_or_default();
    let mut doc = parse(text)?;
    if is_current(&doc, command) {
        return Ok(None);
    }

    let servers = doc.entry(SERVERS).or_insert_with(|| {
        let mut table = Table::new();
        table.set_implicit(true);
        // After everything else in the file.
        table.set_position(Some(isize::MAX));
        Item::Table(table)
    });
    let header = matches!(servers, Item::Table(table) if !table.is_dotted());
    let servers = servers.as_table_like_mut().ok_or_else(not_a_table)?;

    match servers.get_mut(SERVER_NAME) {
        Some(entry) => {
            let entry = entry
                .as_table_like_mut()
                .ok_or_else(|| format!("{SERVERS}.{SERVER_NAME} is not a table"))?;
            if entry.contains_key("url") {
                return Err(format!(
                    "{SERVERS}.{SERVER_NAME} points to a URL; remove that entry first"
                ));
            }
            fill(entry, command);
        }
        None if header => {
            let mut table = Table::new();
            fill(&mut table, command);
            servers.insert(SERVER_NAME, Item::Table(table));
        }
        // A `[header]` cannot extend an inline table or dotted keys.
        None => {
            let mut table = InlineTable::new();
            fill(&mut table, command);
            servers.insert(SERVER_NAME, Item::Value(table.into()));
        }
    }

    let new = keep_line_endings(text, &doc.to_string());
    if parse(&new).is_ok_and(|doc| is_current(&doc, command)) {
        Ok(Some(new))
    } else {
        Err(format!("the layout of {SERVERS} is not supported"))
    }
}

pub fn remove(text: &str) -> Result<Option<String>, String> {
    let mut doc = parse(text)?;
    let Some(servers) = doc.get_mut(SERVERS) else {
        return Ok(None);
    };
    let servers = servers.as_table_like_mut().ok_or_else(not_a_table)?;
    let Some(entry) = servers.remove(SERVER_NAME) else {
        return Ok(None);
    };
    let new = doc.to_string();
    // The parser attaches comments above a header to the table. They are the user's.
    let comments = entry
        .as_table()
        .and_then(|table| table.decor().prefix()?.as_str())
        .filter(|prefix| prefix.contains('#'));
    let new = match comments {
        Some(comments) => {
            let old = normalize(text);
            let same: usize = common_lines(old.split_inclusive('\n'), new.split_inclusive('\n'))
                .map(str::len)
                .sum();
            let (head, tail) = new.split_at(same);
            let comments = if head.ends_with("\n\n") {
                comments.trim_start_matches('\n')
            } else {
                comments
            };
            format!("{head}{comments}{tail}")
        }
        None => new,
    };
    parse(&new)?;
    Ok(Some(keep_line_endings(text, &new)))
}

fn not_a_table() -> String {
    format!("{SERVERS} in the file is not a table")
}

fn parse(text: &str) -> Result<DocumentMut, String> {
    // Only the message: the full error quotes the file, which can contain secrets.
    normalize(text)
        .parse()
        .map_err(|e: toml_edit::TomlError| format!("the file is not valid TOML: {}", e.message()))
}

fn is_current(doc: &DocumentMut, command: &str) -> bool {
    let entry = doc.get(SERVERS).and_then(|s| s.get(SERVER_NAME));
    let Some(entry) = entry.and_then(Item::as_table_like) else {
        return false;
    };
    let args = entry.get("args").and_then(Item::as_array);
    entry.get("command").and_then(Item::as_str) == Some(command)
        && args.is_some_and(|args| {
            args.len() == 1 && args.get(0).and_then(Value::as_str) == Some("mcp")
        })
}

fn fill(entry: &mut dyn TableLike, command: &str) {
    for (key, mut value) in [
        ("command", Value::from(command)),
        ("args", Value::from(Array::from_iter(["mcp"]))),
    ] {
        match entry.get_mut(key).and_then(Item::as_value_mut) {
            Some(old) => {
                // Keeps a comment behind the value.
                *value.decor_mut() = old.decor().clone();
                *old = value;
            }
            None => {
                entry.insert(key, Item::Value(value));
            }
        }
    }
}

fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n")
}

fn common_lines<'a, 'b>(
    old: impl Iterator<Item = &'a str>,
    new: impl Iterator<Item = &'b str>,
) -> impl Iterator<Item = &'a str> {
    old.zip(new)
        .take_while(|(old, new)| {
            old.strip_suffix("\r\n")
                .map_or(*old == *new, |line| new.strip_suffix('\n') == Some(line))
        })
        .map(|(old, _)| old)
}

/// `toml_edit` writes `\n` only. Lines before and after the edit get their own ending back, new
/// lines get the usual ending of the file.
fn keep_line_endings(original: &str, new: &str) -> String {
    let crlf = original.matches("\r\n").count();
    if crlf == 0 {
        return new.to_owned();
    }
    let ending = if crlf * 2 >= original.matches('\n').count() {
        "\r\n"
    } else {
        "\n"
    };
    let old: Vec<&str> = original.split_inclusive('\n').collect();
    let new: Vec<&str> = new.split_inclusive('\n').collect();
    let head = common_lines(old.iter().copied(), new.iter().copied()).count();
    let tail = common_lines(
        old[head..].iter().rev().copied(),
        new[head..].iter().rev().copied(),
    )
    .count();
    let middle = new[head..new.len() - tail].concat().replace('\n', ending);
    [
        old[..head].concat(),
        middle,
        old[old.len() - tail..].concat(),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"C:\Program Files\BarWren\barwren.exe";
    const ENTRY: &str = "[mcp_servers.barwren]\ncommand = 'C:\\Program Files\\BarWren\\barwren.exe'\nargs = [\"mcp\"]\n";

    fn added(text: &str) -> String {
        let new = add(Some(text), EXE).unwrap().unwrap();
        assert_eq!(add(Some(&new), EXE).unwrap(), None, "second run");
        new
    }

    #[test]
    fn creates_a_new_document() {
        assert_eq!(add(None, EXE).unwrap().unwrap(), ENTRY);
    }

    #[test]
    fn appends_and_removes_without_other_changes() {
        for text in [
            "# top\nmodel = \"o\" # why\n\n[a.b]\nx   =  1.50\n\n[mcp_servers.other]\ncommand = 'x'\n",
            "[mcp_servers.other]\ncommand = 'x'\n\n\n[z]\nq = [\n  1, # one\n  2,\n]\n# end\n",
            "model = 'x'\r\n\r\n[a]\r\nb = 1\r\n",
            "a = 1\r\nb = 2\n[c]\r\nd = 1\r\n",
            "s = \"\"\"\r\nx\r\n\"\"\"\r\n[t]\r\n",
        ] {
            let new = added(text);
            assert!(new.contains("[mcp_servers.barwren]"), "{new}");
            assert_eq!(remove(&new).unwrap().as_deref(), Some(text));
        }
        let text = "[z]\r\nq = 1\r\n";
        let entry = ENTRY.replace('\n', "\r\n");
        assert_eq!(added(text), format!("{text}\r\n{entry}"));
        assert_eq!(added("a = 1"), format!("a = 1\n\n{ENTRY}"));
    }

    #[test]
    fn supports_inline_and_dotted_servers() {
        for text in [
            "mcp_servers = { a = { command = 'x' } }\n",
            "mcp_servers.a.command = 'x'\n[b]\nc = 1\n",
            "mcp_servers = {}\n",
        ] {
            assert_eq!(remove(&added(text)).unwrap().as_deref(), Some(text));
        }
    }

    #[test]
    fn updates_only_our_keys() {
        let text = "[mcp_servers.barwren]\r\n# mine\r\ncommand = 'C:\\old.exe' # path\r\nargs = [\"mcp\"]\r\ntool_timeout_sec = 9\r\ndefault_tools_approval_mode = \"approve\"\r\n\r\n[mcp_servers.barwren.env]\r\nA = \"b\"\r\n";
        assert_eq!(added(text), text.replace(r"C:\old.exe", EXE));
    }

    #[test]
    fn removes_the_whole_entry_but_keeps_comments_above_it() {
        assert_eq!(remove("a = 1\n").unwrap(), None);
        assert_eq!(remove("[mcp_servers.x]\n").unwrap(), None);
        let text = "a = 1\n\n# note\n[mcp_servers.barwren]\ncommand = 'x'\n[mcp_servers.barwren.env]\nA = 'b'\n\n[z]\nb = 1\n";
        assert_eq!(
            remove(text).unwrap().as_deref(),
            Some("a = 1\n\n# note\n[z]\nb = 1\n")
        );
    }

    #[test]
    fn refuses_what_it_does_not_understand() {
        for text in [
            "a = ",
            "mcp_servers = 1\n",
            "[[mcp_servers]]\n",
            "[mcp_servers]\nbarwren = 1\n",
            "[mcp_servers.barwren]\nurl = 'http://localhost'\n",
        ] {
            assert!(add(Some(text), EXE).is_err(), "{text}");
        }
        let error = add(Some("token = secret-value\n"), EXE).unwrap_err();
        assert!(!error.contains("secret-value"), "{error}");
    }
}
