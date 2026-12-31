use codenav::indexer::Indexer;
use codenav::mcp::tools::McpTools;
use codenav::parser::ParserRegistry;
use std::path::PathBuf;

fn fixtures_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("test/fixtures")
}

fn python_repo() -> String {
    fixtures_root()
        .join("python-repo")
        .to_string_lossy()
        .to_string()
}

#[test]
fn test_registry_defaults() {
    let registry = ParserRegistry::with_defaults();
    assert!(registry.supports("java"), "Expected java registered");
    assert!(registry.supports("py"), "Expected py registered");
    assert!(!registry.supports("rb"), "Expected rb NOT registered");
    assert!(registry.create("java").is_ok());
    assert!(registry.create("py").is_ok());
    assert!(registry.create("rb").is_err(), "Expected unknown extension to fail");
    println!("Registered extensions: {:?}", registry.extensions());
}

#[test]
fn test_index_python_repo() {
    let repo = python_repo();
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    let result = indexer.index_repo(&repo, false).expect("Failed to index");
    
    assert!(result.indexed_files >= 3, "Expected 3 python files, got {}", result.indexed_files);
    assert!(result.new_symbols > 0, "Expected python symbols");
    println!("Python index: {} files, {} symbols, {} edges in {}ms",
        result.indexed_files, result.new_symbols, result.new_edges, result.duration_ms);
    
    let tools = McpTools::new(indexer, repo);
    
    // Class with docstring -> javadoc_summary from docstring
    let res = tools.search("BaseService".to_string(), Some("class".to_string()), None, Some(5));
    let results = res["results"].as_array().expect("Expected results");
    let base = results.iter()
        .find(|r| r["fqn"].as_str() == Some("com.example.core.BaseService"))
        .expect("Expected com.example.core.BaseService class");
    assert_eq!(base["javadoc_summary"].as_str(), Some("Base service with common behavior."));
    
    // Enum detection (Status(Enum))
    let res = tools.search("Status".to_string(), Some("enum".to_string()), None, Some(5));
    let results = res["results"].as_array().expect("Expected results");
    assert!(!results.is_empty(), "Expected Status enum");
    
    // Nested class: UserService.Address
    let res = tools.search("Address".to_string(), Some("class".to_string()), None, Some(5));
    let results = res["results"].as_array().expect("Expected results");
    let nested = results.iter()
        .find(|r| r["fqn"].as_str() == Some("com.example.core.UserService.Address"))
        .expect("Expected nested class com.example.core.UserService.Address");
    assert_eq!(nested["javadoc_summary"].as_str(), Some("Nested address class."));
    
    // __init__ maps to constructor
    let res = tools.search("__init__".to_string(), Some("constructor".to_string()), None, Some(10));
    let results = res["results"].as_array().expect("Expected results");
    assert!(!results.is_empty(), "Expected __init__ constructors");
    
    // Methods
    let res = tools.search("get_name".to_string(), Some("method".to_string()), None, Some(5));
    let results = res["results"].as_array().expect("Expected results");
    assert!(!results.is_empty(), "Expected get_name method");
    
    // Class-level field
    let res = tools.search("version".to_string(), Some("field".to_string()), None, Some(5));
    let results = res["results"].as_array().expect("Expected results");
    assert!(!results.is_empty(), "Expected version field");
}

#[test]
fn test_mixed_repo_indexing() {
    // Index the whole fixtures root: java-repo (9 files) + python-repo (3 files)
    let root = fixtures_root().to_string_lossy().to_string();
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    let result = indexer.index_repo(&root, false).expect("Failed to index");
    
    assert!(result.indexed_files >= 12,
        "Expected at least 12 mixed files (9 java + 3 python), got {}", result.indexed_files);
    
    let tools = McpTools::new(indexer, root);
    
    // Java symbols present
    let res = tools.search("User".to_string(), Some("class".to_string()), None, Some(10));
    let results = res["results"].as_array().expect("Expected results");
    assert!(results.iter().any(|r| r["fqn"].as_str() == Some("com.example.core.User")),
        "Expected Java class com.example.core.User in mixed index");
    
    // Python symbols present
    let res = tools.search("BaseService".to_string(), Some("class".to_string()), None, Some(10));
    let results = res["results"].as_array().expect("Expected results");
    assert!(results.iter().any(|r| r["fqn"].as_str() == Some("com.example.core.BaseService")),
        "Expected Python class com.example.core.BaseService in mixed index");
    
    println!("Mixed repo: {} files indexed across languages", result.indexed_files);
}

#[test]
fn test_verify_python_snippet() {
    let repo = python_repo();
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&repo, false).expect("Failed to index");
    let tools = McpTools::new(indexer, repo);
    
    let res = tools.search("get_name".to_string(), Some("method".to_string()), None, Some(1));
    let id = res["results"][0]["id"].as_str().expect("Expected id").to_string();
    
    // Valid Python
    let ok = tools.verify(vec![id.clone()], "return self.name".to_string());
    assert_eq!(ok["valid"].as_bool(), Some(true), "Expected valid Python, got: {}", ok);
    assert_eq!(ok["language"].as_str(), Some("python"));
    
    // Invalid Python (unclosed paren)
    let bad = tools.verify(vec![id], "return (".to_string());
    assert_eq!(bad["valid"].as_bool(), Some(false), "Expected invalid Python");
    let errors = bad["errors"].as_array().expect("Expected errors");
    assert!(!errors.is_empty(), "Expected syntax errors");
    println!("Python verify: valid snippet ok, invalid snippet rejected with {} errors", errors.len());
}

#[test]
fn test_verify_requires_symbol_id() {
    let repo = python_repo();
    let indexer = Indexer::in_memory().expect("Failed to create indexer");
    let tools = McpTools::new(indexer, repo);
    
    let result = tools.verify(vec![], "return x".to_string());
    assert!(result.get("error").is_some(), "Expected error when no symbol id given");
}

#[test]
fn test_unknown_extension_skipped() {
    let dir = tempfile::tempdir().expect("Failed to create temp dir");
    std::fs::write(dir.path().join("script.rb"), "puts 'hi'").expect("Failed to write");
    std::fs::write(dir.path().join("notes.txt"), "hello").expect("Failed to write");
    
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    let result = indexer
        .index_repo(dir.path().to_str().unwrap(), false)
        .expect("Failed to index");
    assert_eq!(result.indexed_files, 0, "Expected no files indexed for unknown extensions");
}

#[test]
fn test_incremental_python_reindex() {
    let repo = python_repo();
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    
    let first = indexer.index_repo(&repo, false).expect("Failed to index");
    assert!(first.indexed_files >= 3);
    
    // Second run: no changes -> nothing to do
    let second = indexer.index_repo(&repo, true).expect("Failed to reindex");
    assert_eq!(second.indexed_files, 0, "Expected 0 files on no-change incremental reindex");
    println!("Python incremental reindex OK");
}

#[test]
fn test_search_language_specific_kinds() {
    let repo = fixtures_root()
        .join("rust-repo")
        .to_string_lossy()
        .to_string();
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&repo, false).expect("Failed to index");
    let tools = McpTools::new(indexer, repo);

    // Rust-specific kinds must be accepted (no whitelist rejection).
    let res = tools.search("Point".to_string(), Some("struct".to_string()), None, Some(5));
    let results = res["results"].as_array().expect("Expected results");
    assert!(
        results
            .iter()
            .any(|r| r["fqn"].as_str() == Some("crate::geometry::Point")),
        "Expected crate::geometry::Point struct, got {:?}",
        results
    );

    let res = tools.search("Shape".to_string(), Some("trait".to_string()), None, Some(5));
    let results = res["results"].as_array().expect("Expected results");
    assert!(
        results
            .iter()
            .any(|r| r["fqn"].as_str() == Some("crate::geometry::Shape")),
        "Expected crate::geometry::Shape trait, got {:?}",
        results
    );

    // Unknown kind returns empty results, not an error.
    let res = tools.search(
        "Point".to_string(),
        Some("nonexistent-kind".to_string()),
        None,
        Some(5),
    );
    assert!(res.get("error").is_none(), "Unknown kind should not error: {}", res);
    println!("Language-specific kind search OK");
}

#[test]
fn test_outline_accepts_absolute_and_relative_paths() {
    let repo = fixtures_root()
        .join("java-repo")
        .to_string_lossy()
        .to_string();
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&repo, false).expect("Failed to index");
    let tools = McpTools::new(indexer, repo.clone());

    let rel = "src/main/java/com/example/util/StringUtils.java";
    // Relative path works.
    let res = tools.outline(rel.to_string());
    assert!(res.get("error").is_none(), "Relative path failed: {}", res);
    assert_eq!(res["fqn"].as_str(), Some("com.example.util.StringUtils"));

    // Absolute path under the repo root is normalized and works too.
    let abs = std::path::Path::new(&repo).join(rel);
    let res = tools.outline(abs.to_string_lossy().to_string());
    assert!(res.get("error").is_none(), "Absolute path failed: {}", res);
    assert_eq!(res["fqn"].as_str(), Some("com.example.util.StringUtils"));
    println!("Outline absolute/relative path handling OK");
}

#[test]
fn test_outline_rust_struct_with_impl_methods() {
    let repo = fixtures_root()
        .join("rust-repo")
        .to_string_lossy()
        .to_string();
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&repo, false).expect("Failed to index");
    let tools = McpTools::new(indexer, repo);

    let res = tools.outline("src/geometry.rs".to_string());
    assert!(res.get("error").is_none(), "Outline failed: {}", res);
    assert_eq!(res["fqn"].as_str(), Some("crate::geometry::Point"));
    let members = res["members"].as_array().expect("members");
    let names: Vec<&str> = members
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    for expected in ["x", "y", "new", "distance"] {
        assert!(names.contains(&expected), "Expected member {} in {:?}", expected, names);
    }
    assert!(!names.contains(&"origin"), "Free function must not be a member: {:?}", names);
    println!("Rust struct outline OK: {:?}", names);
}

#[test]
fn test_outline_not_indexed_file_error() {
    let repo = fixtures_root()
        .join("java-repo")
        .to_string_lossy()
        .to_string();
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&repo, false).expect("Failed to index");
    let tools = McpTools::new(indexer, repo);
    // pom.xml exists on disk but is not a indexed source file.
    let res = tools.outline("pom.xml".to_string());
    assert!(
        res["error"]
            .as_str()
            .map(|e| e.contains("not indexed"))
            .unwrap_or(false),
        "Expected not-indexed error: {}",
        res
    );
    println!("Not-indexed error OK");
}

#[test]
fn test_outline_nonexistent_file_error() {
    let repo = fixtures_root()
        .join("java-repo")
        .to_string_lossy()
        .to_string();
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&repo, false).expect("Failed to index");
    let tools = McpTools::new(indexer, repo);
    let res = tools.outline("src/does/not/exist.java".to_string());
    assert!(
        res["error"]
            .as_str()
            .map(|e| e.contains("does not exist on disk"))
            .unwrap_or(false),
        "Expected nonexistent-file error: {}",
        res
    );
    println!("Nonexistent-file error OK");
}

#[test]
fn test_expand_fqn_fallback_and_stale_hash() {
    let repo = fixtures_root()
        .join("java-repo")
        .to_string_lossy()
        .to_string();
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&repo, false).expect("Failed to index");
    let tools = McpTools::new(indexer, repo);

    // FQN without hash works.
    let res = tools.expand(vec!["com.example.core.BaseEntity".to_string()]);
    assert!(res.get("error").is_none(), "FQN expand failed: {}", res);
    let results = res["results"].as_array().unwrap();
    assert_eq!(results[0]["fqn"].as_str(), Some("com.example.core.BaseEntity"));

    // Stale hash (valid FQN, wrong hash) falls back to the exact FQN match,
    // not a substring match like a member method.
    let res = tools.expand(vec!["com.example.core.BaseEntity#deadbeef".to_string()]);
    assert!(res.get("error").is_none(), "Stale-hash expand failed: {}", res);
    let results = res["results"].as_array().unwrap();
    assert_eq!(results[0]["fqn"].as_str(), Some("com.example.core.BaseEntity"));
    assert!(results[0]["source"]
        .as_str()
        .unwrap()
        .contains("abstract class BaseEntity"));

    // Nonexistent symbol gives an actionable error.
    let res = tools.expand(vec!["com.example.Nope#12345678".to_string()]);
    assert!(
        res["error"]
            .as_str()
            .map(|e| e.contains("codenav_search"))
            .unwrap_or(false),
        "Expected actionable error: {}",
        res
    );
    println!("Expand FQN fallback OK");
}

#[test]
fn test_rust_module_constants_indexed() {
    let repo = fixtures_root()
        .join("rust-repo")
        .to_string_lossy()
        .to_string();
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&repo, false).expect("Failed to index");
    let tools = McpTools::new(indexer, repo);

    // Module-level pub const.
    let res = tools.search("MODULE_PI".to_string(), Some("constant".to_string()), None, Some(5));
    let results = res["results"].as_array().expect("Expected results");
    assert!(
        results
            .iter()
            .any(|r| r["fqn"].as_str() == Some("crate::geometry::MODULE_PI")),
        "Expected crate::geometry::MODULE_PI constant, got {:?}",
        results
    );

    // Module-level private const.
    let res = tools.search("MAX_POINTS".to_string(), Some("constant".to_string()), None, Some(5));
    let results = res["results"].as_array().expect("Expected results");
    assert!(
        results
            .iter()
            .any(|r| r["fqn"].as_str() == Some("crate::geometry::MAX_POINTS")),
        "Expected crate::geometry::MAX_POINTS constant, got {:?}",
        results
    );

    // Module-level static.
    let res = tools.search("GLOBAL_OFFSET".to_string(), Some("static".to_string()), None, Some(5));
    let results = res["results"].as_array().expect("Expected results");
    assert!(
        results
            .iter()
            .any(|r| r["fqn"].as_str() == Some("crate::geometry::GLOBAL_OFFSET")),
        "Expected crate::geometry::GLOBAL_OFFSET static, got {:?}",
        results
    );

    // Associated const in impl block is scoped under the type.
    let res = tools.search("DEFAULT_R".to_string(), Some("constant".to_string()), None, Some(5));
    let results = res["results"].as_array().expect("Expected results");
    assert!(
        results
            .iter()
            .any(|r| r["fqn"].as_str() == Some("crate::geometry::Point::DEFAULT_R")),
        "Expected crate::geometry::Point::DEFAULT_R constant, got {:?}",
        results
    );

    // Expand by FQN returns the source span.
    let res = tools.expand(vec!["crate::geometry::MODULE_PI".to_string()]);
    assert!(res.get("error").is_none(), "Expand by FQN failed: {}", res);
    let results = res["results"].as_array().unwrap();
    assert!(results[0]["source"]
        .as_str()
        .unwrap()
        .contains("MODULE_PI"));
    println!("Rust module constants indexing OK");
}
