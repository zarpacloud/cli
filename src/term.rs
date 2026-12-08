//! Safe terminal output for strings that come from outside the CLI: a
//! repo's `zarpa.json` or `.zarpa/project.json`, or an engine answer.
//! Control characters (ANSI escapes, carriage returns) and bidirectional
//! overrides are shown escaped, so such a string cannot rewrite, hide or
//! reorder what the terminal shows (a fake "trusted" line, say).

/// Bidirectional controls that reorder how text displays.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

fn escape(s: &str, keep_newlines: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if keep_newlines && c == '\n' {
            out.push(c);
        } else if c.is_control() || is_bidi_control(c) {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

/// One line: every control character escaped, newlines included.
pub fn line(s: &str) -> String {
    escape(s, false)
}

/// A multi-line message: newlines kept, every other control escaped.
pub fn text(s: &str) -> String {
    escape(s, true)
}

/// A path or word as a POSIX shell reads it back: bare when it only holds
/// `[A-Za-z0-9._/:@+,=-]`, else single-quoted
/// with `'` written as `'\''`; a leading `-` gets `./` so `cd` never reads
/// it as an option. Control characters are then escaped, so a pasted command
/// never runs something else.
pub fn shell_quote(s: &str) -> String {
    // `cd -x` reads `-x` as an option even when quoted: make it a path.
    let owned;
    let s = if s.starts_with('-') {
        owned = format!("./{s}");
        owned.as_str()
    } else {
        s
    };
    let bare = !s.is_empty()
        && !s.starts_with('-')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-' | ':' | '@' | '+' | ',' | '='));
    let quoted = if bare { s.to_string() } else { format!("'{}'", s.replace('\'', r"'\''")) };
    line(&quoted)
}
