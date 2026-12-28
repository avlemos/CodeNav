use codenav::indexer::Indexer;
use codenav::mcp::tools::McpTools;
use codenav::parser::ParserRegistry;
use std::path::PathBuf;

fn rust_repo() -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("test/fixtures/rust-repo")
        .to_string_lossy()
        .to_string()
}

#[test]
fn test_registry_supports_rust() {
    let registry = ParserRegistry::with_defaults();
    assert!(registry.supports("rs"), "Expected rs registered");
    assert!(registry.create("rs").is_ok());
    println!("Registered extensions: {:?}", registry.extensions());
}

#[test]
fn test_index_rust_repo() {
    let repo = rust_repo();
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    let result = indexer.index_repo(&repo, false).expect("Failed to index");
    assert!(result.indexed_files >= 3, "Expected 3 rust files, got {}", result.indexed_files);
    assert!(result.new_symbols > 0);
    println!("Rust index: {} files, {} symbols, {} edges in {}ms",
        result.indexed_files, result.new_symbols, result.new_edges, result.duration_ms);

    let tools = McpTools::new(indexer, repo);

    // Struct with doc comment -> FQN + javadoc summary
    let res = tools.search("Point".to_string(), Some("struct".to_string()), None, Some(5));
    let results = res["results"].as_array().expect("Expected results");
    let point = results.iter()
        .find(|r| r["fqn"].as_str() == Some("crate::geometry::Point"))
        .expect("Expected crate::geometry::Point struct");
    assert_eq!(point["javadoc_summary"].as_str(), Some("A point in 2D space."));

    // Enum
    let res = tools.search("Status".to_string(), Some("enum".to_string()), None, Some(5));
    assert!(!res["results"].as_array().expect("Expected results").is_empty(),
        "Expected Status enum");

    // Trait (language-specific kind)
    let res = tools.search("Shape".to_string(), Some("trait".to_string()), None, Some(5));
    assert!(!res["results"].as_array().expect("Expected results").is_empty(),
        "Expected Shape trait");

    // Impl method scoped under the type FQN, with doc comment
    let res = tools.search("new".to_string(), Some("method".to_string()), None, Some(10));
    let results = res["results"].as_array().expect("Expected results");
    let new_fn = results.iter()
        .find(|r| r["fqn"].as_str() == Some("crate::geometry::Point::new"))
        .expect("Expected crate::geometry::Point::new");
    assert_eq!(new_fn["javadoc_summary"].as_str(), Some("Create a new point."));

    // Free function
    let res = tools.search("origin".to_string(), Some("method".to_string()), None, Some(5));
    let results = res["results"].as_array().expect("Expected results");
    assert!(results.iter().any(|r| r["fqn"].as_str() == Some("crate::geometry::origin")),
        "Expected crate::geometry::origin free function");

    // Struct field
    let res = tools.search("x".to_string(), Some("field".to_string()), None, Some(20));
    let results = res["results"].as_array().expect("Expected results");
    assert!(results.iter().any(|r| r["fqn"].as_str() == Some("crate::geometry::Point::x")),
        "Expected crate::geometry::Point::x field");

    // Workspace crate layout: crates/demo/src/lib.rs -> demo::Thing
    let res = tools.search("Thing".to_string(), Some("struct".to_string()), None, Some(5));
    let results = res["results"].as_array().expect("Expected results");
    assert!(results.iter().any(|r| r["fqn"].as_str() == Some("demo::Thing")),
        "Expected demo::Thing from workspace crate layout");
}

#[test]
fn test_verify_rust_snippet() {
    let repo = rust_repo();
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&repo, false).expect("Failed to index");
    let tools = McpTools::new(indexer, repo);

    let res = tools.search("Point".to_string(), Some("struct".to_string()), None, Some(1));
    let id = res["results"][0]["id"].as_str().expect("Expected id").to_string();

    // Valid Rust statement
    let ok = tools.verify(vec![id.clone()], "let x = 1 + 2;".to_string());
    assert_eq!(ok["valid"].as_bool(), Some(true), "Expected valid Rust, got: {}", ok);
    assert_eq!(ok["language"].as_str(), Some("rust"));

    // Invalid Rust (missing expression)
    let bad = tools.verify(vec![id], "let x = ;".to_string());
    assert_eq!(bad["valid"].as_bool(), Some(false), "Expected invalid Rust");
    let errors = bad["errors"].as_array().expect("Expected errors");
    assert!(!errors.is_empty(), "Expected syntax errors");
    println!("Rust verify: valid snippet ok, invalid snippet rejected with {} errors", errors.len());
}

#[test]
fn test_rust_incremental_reindex() {
    let repo = rust_repo();
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    let first = indexer.index_repo(&repo, false).expect("Failed to index");
    assert!(first.indexed_files >= 3);

    let second = indexer.index_repo(&repo, true).expect("Failed to reindex");
    assert_eq!(second.indexed_files, 0, "Expected 0 files on no-change incremental reindex");
    println!("Rust incremental reindex OK");
}
