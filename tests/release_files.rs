//! The release's signing key is pinned outside the release itself: the
//! README verifies with the repository's `minisign.pub`, and release.sh
//! checks every signature it makes against that same file.
fn read(p: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(p)).unwrap()
}

#[test]
fn minisign_key_is_pinned_in_the_repository_not_the_release() {
    let readme = read("README.md");
    let install = &readme[readme.find("## Install").unwrap()..readme.find("## Authentication").unwrap()];
    assert!(install.contains("minisign -Vm SHA256SUMS -p minisign.pub"), "{install}");
    assert!(!install.contains("from the release notes"), "the key must not come from the release channel");
    let release = read("scripts/release.sh");
    assert!(release.contains("-p minisign.pub"), "release.sh verifies its signature with the pinned key");
}
