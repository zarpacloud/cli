//! Env files zarpa writes (`keys create`, `env pull`, `init`): a name or a
//! value from the engine, zarpa.json or a flag can never add, end or
//! extend a line, and what is written reads back exactly.
use zarpa_cli::envfile::{ENV_LOCAL, is_env_name, merge_env_file, merge_env_local, read_env_local, read_value};

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

const BEFORE: &str = "# mine\nKEEP=1\n";

/// Writes `list` into a fresh `.env` holding [`BEFORE`]; the file after.
fn write(list: &[(&str, &str)]) -> (anyhow::Result<()>, String) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".env"), BEFORE).unwrap();
    let r = merge_env_file(dir.path(), ".env", &pairs(list));
    (r, std::fs::read_to_string(dir.path().join(".env")).unwrap())
}

#[test]
fn names_that_could_inject_lines_are_refused_and_nothing_is_written() {
    for bad in ["A\nB", "A\rB", "A=B", "A B", "#A", "1A", "", "A-B", "A'B", "A\"B", "export A", "Á"] {
        assert!(!is_env_name(bad), "{bad:?}");
        let (r, after) = write(&[("GOOD", "x"), (bad, "value")]);
        let e = format!("{:#}", r.expect_err(bad));
        assert!(e.contains("not a variable name"), "{bad:?}: {e}");
        assert!(!e.contains("=value"), "the value is never shown: {e}");
        assert_eq!(after, BEFORE, "nothing written for {bad:?}");
    }
    for ok in ["A", "_A", "SERVER_API_KEY", "a1_b2"] {
        assert!(is_env_name(ok), "{ok}");
    }
}

#[test]
fn a_name_given_twice_is_refused() {
    let (r, after) = write(&[("A", "1"), ("A", "2")]);
    assert!(format!("{:#}", r.unwrap_err()).contains("given twice"));
    assert_eq!(after, BEFORE);
}

#[test]
fn values_never_break_a_line_and_errors_never_show_them() {
    // Refused: a quote next to a line break, a control character.
    for bad in ["it's\nmultiline", "a\"b\nc", "back\\slash\nx", "$HOME\nx", "nul\0x", "esc\x1b[2J", "ls\u{2028}x"] {
        let (r, after) = write(&[("X", bad)]);
        let e = format!("{:#}", r.expect_err(bad));
        assert!(!e.contains(bad), "the error shows the value: {e}");
        assert_eq!(after, BEFORE);
    }
    // Written on exactly one line each, and read back exactly.
    let cases = [
        "plain",
        "zk_fake_0123",
        "My shop",
        "a#b # not a comment",
        "say \"hi\"",
        "C:\\path\\to",
        "$HOME and ${X}",
        "x=y=z",
        "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA0123456789abcdefABCDEF+/==\n-----END PUBLIC KEY-----\n",
        "crlf\r\nline",
    ];
    for v in cases {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(ENV_LOCAL), BEFORE).unwrap();
        merge_env_local(dir.path(), &pairs(&[("X", v)])).unwrap_or_else(|e| panic!("{v:?}: {e:#}"));
        let text = std::fs::read_to_string(dir.path().join(ENV_LOCAL)).unwrap();
        assert_eq!(text.lines().count(), 3, "one line for {v:?}: {text:?}");
        assert!(text.starts_with(BEFORE), "{text:?}");
        let back = read_env_local(dir.path()).unwrap();
        assert_eq!(back, pairs(&[("KEEP", "1"), ("X", v)]), "round trip of {v:?}");
    }
    assert_eq!(read_value("'a#b'"), "a#b");
    assert_eq!(read_value("\"l1\\nl2\""), "l1\nl2");
}

#[test]
fn a_replaced_line_keeps_every_other_line() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".env"), "# c\nexport SERVER_API_KEY=old\nOTHER='x y'\n").unwrap();
    merge_env_file(dir.path(), ".env", &pairs(&[("SERVER_API_KEY", "zk_fake_new")])).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".env")).unwrap(),
        "# c\nSERVER_API_KEY=zk_fake_new\nOTHER='x y'\n"
    );
}
