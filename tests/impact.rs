use codenav::indexer::Indexer;
use codenav::mcp::tools::McpTools;
use std::path::PathBuf;

fn fixture(name: &str) -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("test/fixtures")
        .join(name)
        .to_string_lossy()
        .to_string()
}

/// Index a fixture repo with LSP enrichment so call edges resolve to symbol
/// IDs/FQNs (impact reverse lookups depend on resolved edges).
fn indexed_tools(name: &str) -> McpTools {
    let repo = fixture(name);
    let mut indexer = Indexer::in_memory()
        .expect("Failed to create indexer")
        .with_lsp(true);
    indexer.index_repo(&repo, false).expect("Failed to index");
    McpTools::new(indexer, repo)
}

fn find_id(tools: &McpTools, query: &str, kind: &str, fqn: &str) -> String {
    let res = tools.search(query.to_string(), Some(kind.to_string()), None, Some(20));
    let results = res["results"].as_array().expect("Expected results");
    let found = results
        .iter()
        .find(|r| r["fqn"].as_str() == Some(fqn))
        .unwrap_or_else(|| panic!("Expected symbol {} in {:?}", fqn, results));
    found["id"].as_str().expect("Expected id").to_string()
}

#[test]
fn test_impact_java_callers_and_inheritance() {
    let tools = indexed_tools("java-repo");

    // Impact of User.getName: UserRepository.save calls it (LSP-resolved edge).
    let id = find_id(&tools, "getName", "method", "com.example.core.User.getName");
    let impact = tools.impact(id, None);
    assert!(impact.get("error").is_none(), "Unexpected error: {}", impact);
    let direct = impact["direct_callers"].as_u64().expect("direct_callers");
    assert!(direct >= 1, "Expected at least one direct caller, got {}", direct);
    let symbols = impact["symbols"].as_array().expect("symbols");
    assert!(
        symbols
            .iter()
            .any(|s| s["fqn"].as_str() == Some("com.example.core.UserRepository.save")),
        "Expected UserRepository.save among affected symbols: {:?}",
        symbols
    );
    println!("Impact of User.getName: {} direct callers", direct);

    // Impact of the BaseEntity type: User extends it (inheritance).
    let base_id = find_id(&tools, "BaseEntity", "class", "com.example.core.BaseEntity");
    let impact = tools.impact(base_id, None);
    let inheritance = impact["inheritance_affected"]
        .as_array()
        .expect("inheritance_affected");
    assert!(
        inheritance
            .iter()
            .any(|f| f.as_str() == Some("com.example.core.User")),
        "Expected com.example.core.User in inheritance_affected: {:?}",
        inheritance
    );
    println!("Impact of BaseEntity: inheritance affected {:?}", inheritance);
}

#[test]
fn test_impact_rust_callers() {
    let tools = indexed_tools("rust-repo");

    // Impact of Point::new: origin() calls it (LSP-resolved edge).
    let id = find_id(&tools, "new", "method", "crate::geometry::Point::new");
    let impact = tools.impact(id, None);
    assert!(impact.get("error").is_none(), "Unexpected error: {}", impact);
    let direct = impact["direct_callers"].as_u64().expect("direct_callers");
    assert!(direct >= 1, "Expected at least one direct caller, got {}", direct);
    let symbols = impact["symbols"].as_array().expect("symbols");
    assert!(
        symbols
            .iter()
            .any(|s| s["fqn"].as_str() == Some("crate::geometry::origin")),
        "Expected crate::geometry::origin among affected symbols: {:?}",
        symbols
    );
    println!("Impact of Point::new: {} direct callers", direct);
}
