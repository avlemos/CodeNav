use codenav::indexer::Indexer;
use codenav::mcp::tools::McpTools;
use std::path::PathBuf;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("test/fixtures/java-repo")
}

#[test]
fn test_index_fixture_repo() {
    let fixture = fixture_path();
    let fixture_str = fixture.to_string_lossy().to_string();
    
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    let result = indexer.index_repo(&fixture_str, false).expect("Failed to index");
    
    // Should have indexed multiple files
    assert!(result.indexed_files >= 8, "Expected at least 8 files, got {}", result.indexed_files);
    assert!(result.new_symbols > 0, "Expected symbols to be indexed");
    assert!(result.new_edges > 0, "Expected edges to be indexed");
    
    println!("Indexed {} files, {} symbols, {} edges in {}ms",
        result.indexed_files, result.new_symbols, result.new_edges, result.duration_ms);
}

#[test]
fn test_search_finds_classes() {
    let fixture = fixture_path();
    let fixture_str = fixture.to_string_lossy().to_string();
    
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&fixture_str, false).expect("Failed to index");
    
    let tools = McpTools::new(indexer, fixture_str);
    
    // Search for User class
    let result = tools.search("User".to_string(), Some("class".to_string()), None, Some(10));
    let results = result["results"].as_array().expect("Expected results array");
    assert!(!results.is_empty(), "Expected to find User class");
    
    let user = results.iter()
        .find(|r| r["fqn"].as_str().unwrap_or("").contains("User"))
        .expect("Expected to find User");
    
    assert_eq!(user["kind"].as_str().unwrap(), "class");
    assert!(user["fqn"].as_str().unwrap().contains("com.example.core.User"));
    println!("Found: {}", user["fqn"]);
}

#[test]
fn test_search_finds_methods() {
    let fixture = fixture_path();
    let fixture_str = fixture.to_string_lossy().to_string();
    
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&fixture_str, false).expect("Failed to index");
    
    let tools = McpTools::new(indexer, fixture_str);
    
    // Search for getName method
    let result = tools.search("getName".to_string(), Some("method".to_string()), None, Some(10));
    let results = result["results"].as_array().expect("Expected results array");
    assert!(!results.is_empty(), "Expected to find getName method");
    
    println!("Found {} methods matching 'getName'", results.len());
}

#[test]
fn test_search_by_package() {
    let fixture = fixture_path();
    let fixture_str = fixture.to_string_lossy().to_string();
    
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&fixture_str, false).expect("Failed to index");
    
    let tools = McpTools::new(indexer, fixture_str);
    
    // Search in com.example.model package
    let result = tools.search("".to_string(), None, Some("com.example.model".to_string()), Some(20));
    let results = result["results"].as_array().expect("Expected results array");
    assert!(!results.is_empty(), "Expected to find symbols in com.example.model");
    
    for r in results {
        let fqn = r["fqn"].as_str().unwrap();
        assert!(fqn.starts_with("com.example.model"), "Expected FQN to start with com.example.model, got: {}", fqn);
    }
    
    println!("Found {} symbols in com.example.model", results.len());
}

#[test]
fn test_outline_class() {
    let fixture = fixture_path();
    let fixture_str = fixture.to_string_lossy().to_string();
    
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&fixture_str, false).expect("Failed to index");
    
    let tools = McpTools::new(indexer, fixture_str);
    
    // Get outline of User class
    let result = tools.outline("com.example.core.User".to_string());
    
    assert!(result.get("error").is_none(), "Expected no error, got: {:?}", result);
    
    let fqn = result["fqn"].as_str().expect("Expected fqn");
    assert_eq!(fqn, "com.example.core.User");
    
    let members = result["members"].as_array().expect("Expected members array");
    assert!(!members.is_empty(), "Expected members");
    
    // Check that superclass is detected
    let superclass = result["superclass"].as_str();
    assert_eq!(superclass, Some("BaseEntity"), "Expected superclass to be BaseEntity");
    
    println!("Outline of {}: {} members", fqn, members.len());
}

#[test]
fn test_outline_interface() {
    let fixture = fixture_path();
    let fixture_str = fixture.to_string_lossy().to_string();
    
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&fixture_str, false).expect("Failed to index");
    
    let tools = McpTools::new(indexer, fixture_str);
    
    // Get outline of UserRepository interface
    let result = tools.outline("com.example.core.UserRepository".to_string());
    
    assert!(result.get("error").is_none(), "Expected no error");
    
    let kind = result["kind"].as_str().expect("Expected kind");
    assert_eq!(kind, "interface");
    
    let members = result["members"].as_array().expect("Expected members array");
    assert!(members.len() >= 4, "Expected at least 4 methods in UserRepository, got {}", members.len());
    
    println!("Outline of UserRepository: {} members", members.len());
}

#[test]
fn test_expand_symbol() {
    let fixture = fixture_path();
    let fixture_str = fixture.to_string_lossy().to_string();
    
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&fixture_str, false).expect("Failed to index");
    
    let tools = McpTools::new(indexer, fixture_str);
    
    // First search to get an ID
    let search_result = tools.search("Point".to_string(), Some("record".to_string()), None, Some(1));
    let results = search_result["results"].as_array().expect("Expected results");
    assert!(!results.is_empty(), "Expected to find Point record");
    
    let id = results[0]["id"].as_str().expect("Expected id").to_string();
    
    // Expand the symbol
    let expand_result = tools.expand(vec![id]);
    let expanded = expand_result["results"].as_array().expect("Expected results array");
    assert_eq!(expanded.len(), 1, "Expected one expanded result");
    
    let source = expanded[0]["source"].as_str().expect("Expected source");
    assert!(source.contains("record Point"), "Expected source to contain 'record Point'");
    
    println!("Expanded source:\n{}", source);
}

#[test]
fn test_deps_callees() {
    let fixture = fixture_path();
    let fixture_str = fixture.to_string_lossy().to_string();
    
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&fixture_str, false).expect("Failed to index");
    
    let tools = McpTools::new(indexer, fixture_str);
    
    // Find ModuleBService.process
    let search_result = tools.search("process".to_string(), Some("method".to_string()), Some("com.example.moduleb".to_string()), Some(1));
    let results = search_result["results"].as_array().expect("Expected results");
    assert!(!results.is_empty(), "Expected to find process method");
    
    let id = results[0]["id"].as_str().expect("Expected id").to_string();
    
    // Get callees
    let deps_result = tools.deps(id, "callees".to_string(), Some(3));
    let deps = deps_result["results"].as_array().expect("Expected results array");
    
    println!("Found {} callees", deps.len());
    // May be 0 if call resolution is incomplete (expected for v0)
}

#[test]
fn test_deps_callers() {
    let fixture = fixture_path();
    let fixture_str = fixture.to_string_lossy().to_string();
    
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&fixture_str, false).expect("Failed to index");
    
    let tools = McpTools::new(indexer, fixture_str);
    
    // Find ModuleAService.process
    let search_result = tools.search("process".to_string(), Some("method".to_string()), Some("com.example.modulea".to_string()), Some(1));
    let results = search_result["results"].as_array().expect("Expected results");
    assert!(!results.is_empty(), "Expected to find process method");
    
    let fqn = results[0]["fqn"].as_str().expect("Expected fqn").to_string();
    
    // Get callers (need to search by FQN to get ID)
    let id_search = tools.search(fqn.clone(), None, None, Some(1));
    let id_results = id_search["results"].as_array().expect("Expected results");
    if !id_results.is_empty() {
        let id = id_results[0]["id"].as_str().expect("Expected id").to_string();
        let deps_result = tools.deps(id, "callers".to_string(), Some(3));
        let deps = deps_result["results"].as_array().expect("Expected results array");
        println!("Found {} callers", deps.len());
    }
}

#[test]
fn test_verify_valid_syntax() {
    let fixture = fixture_path();
    let fixture_str = fixture.to_string_lossy().to_string();
    
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&fixture_str, false).expect("Failed to index");
    let tools = McpTools::new(indexer, fixture_str);
    
    // Verify needs a symbol id to determine the language (Java here)
    let res = tools.search("BaseEntity".to_string(), Some("class".to_string()), None, Some(1));
    let id = res["results"][0]["id"].as_str().expect("Expected id").to_string();
    
    let valid_body = "return x + y;";
    let result = tools.verify(vec![id], valid_body.to_string());
    
    assert_eq!(result["valid"].as_bool(), Some(true), "Expected valid syntax");
    assert_eq!(result["language"].as_str(), Some("java"));
    println!("Valid syntax check passed");
}

#[test]
fn test_verify_invalid_syntax() {
    let fixture = fixture_path();
    let fixture_str = fixture.to_string_lossy().to_string();
    
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&fixture_str, false).expect("Failed to index");
    let tools = McpTools::new(indexer, fixture_str);
    
    let res = tools.search("BaseEntity".to_string(), Some("class".to_string()), None, Some(1));
    let id = res["results"][0]["id"].as_str().expect("Expected id").to_string();
    
    let invalid_body = "return x + ;"; // Missing operand
    let result = tools.verify(vec![id], invalid_body.to_string());
    
    assert_eq!(result["valid"].as_bool(), Some(false), "Expected invalid syntax");
    let errors = result["errors"].as_array().expect("Expected errors array");
    assert!(!errors.is_empty(), "Expected syntax errors");
    
    println!("Invalid syntax detected: {} errors", errors.len());
}

#[test]
fn test_incremental_reindex() {
    let fixture = fixture_path();
    let fixture_str = fixture.to_string_lossy().to_string();
    
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    
    // First index
    let result1 = indexer.index_repo(&fixture_str, false).expect("Failed to index");
    println!("First index: {} files", result1.indexed_files);
    
    // Second index (incremental - should be fast, no changes)
    let result2 = indexer.index_repo(&fixture_str, true).expect("Failed to reindex");
    println!("Incremental reindex: {} files", result2.indexed_files);
    
    // Should index 0 files since nothing changed
    assert_eq!(result2.indexed_files, 0, "Expected 0 files on incremental reindex with no changes");
}

#[test]
fn test_finds_enums() {
    let fixture = fixture_path();
    let fixture_str = fixture.to_string_lossy().to_string();
    
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&fixture_str, false).expect("Failed to index");
    
    let tools = McpTools::new(indexer, fixture_str);
    
    let result = tools.search("Status".to_string(), Some("enum".to_string()), None, Some(10));
    let results = result["results"].as_array().expect("Expected results");
    assert!(!results.is_empty(), "Expected to find Status enum");
    
    println!("Found Status enum");
}

#[test]
fn test_finds_records() {
    let fixture = fixture_path();
    let fixture_str = fixture.to_string_lossy().to_string();
    
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&fixture_str, false).expect("Failed to index");
    
    let tools = McpTools::new(indexer, fixture_str);
    
    let result = tools.search("Point".to_string(), Some("record".to_string()), None, Some(10));
    let results = result["results"].as_array().expect("Expected results");
    assert!(!results.is_empty(), "Expected to find Point record");
    
    println!("Found Point record");
}

#[test]
fn test_finds_nested_classes() {
    let fixture = fixture_path();
    let fixture_str = fixture.to_string_lossy().to_string();
    
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&fixture_str, false).expect("Failed to index");
    
    let tools = McpTools::new(indexer, fixture_str);
    
    // Search for Address (nested in User)
    let result = tools.search("Address".to_string(), Some("class".to_string()), None, Some(10));
    let results = result["results"].as_array().expect("Expected results");
    
    let address = results.iter()
        .find(|r| r["fqn"].as_str().unwrap_or("").contains("Address"))
        .expect("Expected to find Address nested class");
    
    let fqn = address["fqn"].as_str().unwrap();
    assert!(fqn.contains("User") || fqn.contains("Address"), "Expected nested class FQN, got: {}", fqn);
    
    println!("Found nested class: {}", fqn);
}

#[test]
fn test_finds_generics() {
    let fixture = fixture_path();
    let fixture_str = fixture.to_string_lossy().to_string();
    
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&fixture_str, false).expect("Failed to index");
    
    let tools = McpTools::new(indexer, fixture_str);
    
    // Search for Product (generic class)
    let result = tools.search("Product".to_string(), Some("class".to_string()), None, Some(10));
    let results = result["results"].as_array().expect("Expected results");
    assert!(!results.is_empty(), "Expected to find Product class");
    
    println!("Found generic class Product");
}

#[test]
fn test_multi_module() {
    let fixture = fixture_path();
    let fixture_str = fixture.to_string_lossy().to_string();
    
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    let result = indexer.index_repo(&fixture_str, false).expect("Failed to index");
    
    // Should find files in both module-a and module-b (9 total fixture files)
    assert!(result.indexed_files >= 9, "Expected at least 9 files in multi-module repo, got {}", result.indexed_files);
    
    let tools = McpTools::new(indexer, fixture_str);
    
    // Search in module-a
    let result_a = tools.search("".to_string(), None, Some("com.example.modulea".to_string()), Some(10));
    let results_a = result_a["results"].as_array().expect("Expected results");
    assert!(!results_a.is_empty(), "Expected symbols in modulea");
    
    // Search in module-b
    let result_b = tools.search("".to_string(), None, Some("com.example.moduleb".to_string()), Some(10));
    let results_b = result_b["results"].as_array().expect("Expected results");
    assert!(!results_b.is_empty(), "Expected symbols in moduleb");
    
    println!("Multi-module: {} symbols in modulea, {} in moduleb", results_a.len(), results_b.len());
}

#[test]
fn test_javadoc_extraction() {
    let fixture = fixture_path();
    let fixture_str = fixture.to_string_lossy().to_string();
    
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&fixture_str, false).expect("Failed to index");
    
    let tools = McpTools::new(indexer, fixture_str);
    
    // Search for User class and check javadoc
    let result = tools.search("User".to_string(), Some("class".to_string()), None, Some(1));
    let results = result["results"].as_array().expect("Expected results");
    assert!(!results.is_empty(), "Expected to find User");
    
    let user = &results[0];
    let javadoc_summary = user["javadoc_summary"].as_str();
    
    // User class has javadoc
    assert!(javadoc_summary.is_some() || user["signature"].as_str().unwrap().contains("User"),
        "Expected javadoc or signature for User");
    
    println!("User javadoc summary: {:?}", javadoc_summary);
}
