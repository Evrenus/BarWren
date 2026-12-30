//! Plain-text sanitizing for everything that is shown on a card.

/// Characters that can hide, reorder or disguise text.
fn is_deceptive(c: char) -> bool {
    matches!(c,
        '\u{00AD}'                  // soft hyphen
        | '\u{034F}'                // combining grapheme joiner
        | '\u{061C}'                // Arabic letter mark
        | '\u{115F}' | '\u{1160}'   // Hangul fillers
        | '\u{17B4}' | '\u{17B5}'   // Khmer inherent vowels
        | '\u{180B}'..='\u{180F}'   // Mongolian selectors and vowel separator
        | '\u{200B}'                // zero width space
        | '\u{200E}' | '\u{200F}'   // LRM, RLM
        | '\u{202A}'..='\u{202E}'   // bidi embeddings and overrides
        | '\u{2060}'..='\u{206F}'   // word joiner, bidi isolates, deprecated controls
        | '\u{2800}'                // blank Braille pattern
        | '\u{3164}' | '\u{FFA0}'
        | '\u{FEFF}'
        | '\u{FFF0}'..='\u{FFFB}'
        | '\u{1D173}'..='\u{1D17A}' // musical format controls
        | '\u{E0000}'..='\u{E0FFF}' // tags and supplementary variation selectors
    )
}

/// Removes control and bidirectional characters and collapses whitespace to single spaces.
///
/// ZWJ and ZWNJ stay because emoji and several scripts need them.
pub fn sanitize(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut pending_space = false;
    for c in input.chars() {
        if c.is_whitespace() {
            pending_space = true;
        } else if c.is_control() || is_deceptive(c) {
            continue;
        } else {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(c);
        }
    }
    out
}

/// Sanitizes and shortens to at most `max_chars` characters, with an ellipsis when cut.
pub fn shorten(input: &str, max_chars: usize) -> String {
    let clean = sanitize(input);
    if clean.chars().count() <= max_chars {
        return clean;
    }
    let mut out: String = clean.chars().take(max_chars.saturating_sub(1)).collect();
    out.truncate(out.trim_end().len());
    out.push('…');
    out
}

/// True when the text has at least one character a person can see.
pub fn is_visible(text: &str) -> bool {
    text.chars().any(|c| {
        !c.is_whitespace() && !matches!(c, '\u{200C}' | '\u{200D}' | '\u{FE00}'..='\u{FE0F}')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_control_and_bidi_characters() {
        assert_eq!(sanitize("a\u{0}b\u{1b}[31mc\u{7f}"), "ab[31mc");
        assert_eq!(sanitize("safe\u{202E}gpj.exe\u{202C}"), "safegpj.exe");
        assert_eq!(sanitize("\u{2066}x\u{2069}\u{200F}\u{061C}"), "x");
        assert_eq!(sanitize("a\u{E0041}b"), "ab");
        assert_eq!(sanitize("\u{2800}\u{034F}\u{17B4}\u{180F}\u{1D173}"), "");
    }

    #[test]
    fn collapses_whitespace() {
        assert_eq!(sanitize("  a\r\n\t b\u{2028}c  "), "a b c");
    }

    #[test]
    fn keeps_html_and_unicode_as_plain_text() {
        assert_eq!(sanitize("<b>Çeviri 日本 👩‍💻</b>"), "<b>Çeviri 日本 👩‍💻</b>");
    }

    #[test]
    fn shortens_by_characters() {
        assert_eq!(shorten("abcdef", 4), "abc…");
        assert_eq!(shorten("ğğğğ", 4), "ğğğğ");
    }

    #[test]
    fn detects_invisible_text() {
        assert!(!is_visible("\u{200D}\u{FE0F}"));
        assert!(is_visible("x"));
    }
}
