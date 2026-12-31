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

    // Locate relevant lines dynamically so fixture edits don't break the test.
    let lines: Vec<&str> = source.lines().collect();
    let decl_line = lines
        .iter()
        .position(|l| l.contains("pub fn new("))
        .expect("fn new declaration not found") as u32;
    let decl_char = lines[decl_line as usize].find("new").unwrap() as u32 + 1;
    let call_line = lines
        .iter()
        .position(|l| l.contains("Point::new(0.0, 0.0)"))
        .expect("Point::new call not found") as u32;
    let call_char = lines[call_line as usize].find("new").unwrap() as u32 + 1;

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
            .references_with_retry(&geo_uri, "rust", &source, decl_line, decl_char)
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
        refs.iter().any(|l| l.range.start.line == call_line),
        "Expected a reference at line {} (Point::new in origin())",
        call_line
    );

    // Definition of `new` at the call site -> the fn new declaration line.
    let mut defs = Vec::new();
    for _ in 0..15 {
        defs = ra
            .client
            .definition_with_retry(&geo_uri, "rust", &source, call_line, call_char)
            .expect("definition request failed");
        if !defs.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    println!("definition of new: {} locations", defs.len());
    assert!(
        defs.iter().any(|l| l.range.start.line == decl_line),
        "Expected definition at line {} (fn new)",
        decl_line
    );

    ra.shutdown().expect("shutdown failed");
    println!("rust-analyzer LSP smoke test passed");
}
