use codenav::lsp::rust_analyzer::RustAnalyzer;
use codenav::lsp::path_to_uri;
use std::path::PathBuf;

fn rust_repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("test/fixtures/rust-repo")
}

#[test]
fn test_rust_analyzer_references_and_definition() {
    let repo = rust_repo();
    let geo_path = repo.join("src/geometry.rs");
    let geo_uri = path_to_uri(&geo_path);
    let source = std::fs::read_to_string(&geo_path).expect("Failed to read geometry.rs");

    let mut ra = RustAnalyzer::start(&repo).expect("Failed to start rust-analyzer");
    ra.client
        .did_open(&geo_uri, "rust", &source)
        .expect("didOpen failed");

    // rust-analyzer loads the cargo project asynchronously after initialize;
    // poll until references resolve instead of relying on a fixed sleep.
    let mut refs = Vec::new();
    for _ in 0..15 {
        refs = ra
            .client
            .references_with_retry(&geo_uri, "rust", &source, 28, 12)
            .expect("references request failed");
        if !refs.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    println!("references to new: {} locations", refs.len());
    for loc in &refs {
        println!("  {} :{}", loc.uri, loc.range.start.line);
    }
    assert!(
        !refs.is_empty(),
        "Expected references to Point::new (call in origin())"
    );
    assert!(
        refs.iter().any(|l| l.range.start.line == 40),
        "Expected a reference at line 40 (Point::new in origin())"
    );

    // Definition of `new` at the call site (0-based line 40, char 12) -> line 28.
    let mut defs = Vec::new();
    for _ in 0..15 {
        defs = ra
            .client
            .definition_with_retry(&geo_uri, "rust", &source, 40, 12)
            .expect("definition request failed");
        if !defs.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    println!("definition of new: {} locations", defs.len());
    assert!(
        defs.iter().any(|l| l.range.start.line == 28),
        "Expected definition at line 28 (fn new)"
    );

    ra.shutdown().expect("shutdown failed");
    println!("rust-analyzer LSP smoke test passed");
}
