//! Runs only if a real manifest was saved by the install example.
#[test]
fn real_manifest_sections_parse() {
    let Ok(dir) = std::env::var("TMPDIR") else {
        return;
    };
    let path = std::path::Path::new(&dir).join("steamac-manifest-481.bin");
    let Ok(raw) = std::fs::read(path) else {
        return;
    };
    // Names are encrypted and we have no key here, so "need depot key" proves the sections parsed.
    let err = depot::manifest::parse(&raw, None)
        .map(|_| String::new())
        .unwrap_or_else(|e| e.to_string());
    assert!(
        err.contains("need depot key") || err.is_empty(),
        "got: {err}"
    );
}
