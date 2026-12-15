//! The flags of `zarpa env generate`, `zarpa keys create` and `zarpa env
//! pull --with-project` are a contract (agents and docs call them): their
//! help must keep naming each one.
use std::process::Command;

fn help(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_zarpa")).args(args).arg("--help").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

fn has_all(text: &str, flags: &[&str]) {
    for f in flags {
        assert!(text.contains(f), "{f} missing from:\n{text}");
    }
}

#[test]
fn env_generate_flags() {
    let h = help(&["env", "generate"]);
    assert!(h.contains("Usage: zarpa env generate [OPTIONS] <NAME>"), "{h}");
    has_all(
        &h,
        &[
            "--kind <KIND>",
            "--scopes <SCOPES>",
            "--public-name <PUBLIC_NAME>",
            "--overwrite",
            "--yes",
            "--site <SITE>",
            "--function <FUNCTION>",
            "--dir <DIR>",
            "--project <PROJECT>",
            "--endpoint <ENDPOINT>",
            "--json",
        ],
    );
    assert!(help(&["env"]).contains("generate  Make a secret value on the server"));
}

#[test]
fn keys_create_flags() {
    let h = help(&["keys", "create"]);
    assert!(h.contains("Usage: zarpa keys create [OPTIONS] --name <NAME> --scopes <SCOPES>"), "{h}");
    has_all(
        &h,
        &[
            "--env-file <ENV_FILE>",
            "--var <VAR>",
            "[default: SERVER_API_KEY]",
            "--expires <EXPIRES>",
            "--dir <DIR>",
            "--project <PROJECT>",
            "--endpoint <ENDPOINT>",
            "--json",
        ],
    );
}

#[test]
fn env_pull_keeps_its_flags_and_adds_with_project() {
    let h = help(&["env", "pull"]);
    has_all(&h, &["--with-project", "--site <SITE>", "--function <FUNCTION>", "--dir <DIR>", "--json"]);
}
