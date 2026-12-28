use codenav::indexer::Indexer;
use codenav::mcp::tools::McpTools;
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("test/fixtures")
        .join(name)
}

fn indexed_tools(repo: &Path) -> McpTools {
    let repo_str = repo.to_string_lossy().to_string();
    let mut indexer = Indexer::in_memory()
        .expect("Failed to create indexer")
        .with_lsp(true);
    indexer.index_repo(&repo_str, false).expect("Failed to index");
    McpTools::new(indexer, repo_str)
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

fn copy_dir(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let target = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

#[test]
fn test_rename_dry_run_rust() {
    let repo = fixture("rust-repo");
    let tools = indexed_tools(&repo);
    let id = find_id(&tools, "new", "method", "crate::geometry::Point::new");
    let result = tools.rename(id, "create".to_string(), false);
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert_eq!(result["dry_run"].as_bool(), Some(true));
    let edits = result["edits"].as_array().expect("edits");
    assert!(edits.len() >= 2, "Expected declaration + call edits, got {:?}", edits);
    assert!(
        edits.iter().any(|e| e["new_text"].as_str() == Some("create")),
        "Expected new_text 'create' in edits: {:?}",
        edits
    );
    // Dry run must not modify the file.
    let content = std::fs::read_to_string(repo.join("src/geometry.rs")).unwrap();
    assert!(content.contains("fn new("), "Dry run modified the file!");
    println!("Rust rename dry run: {} edits", edits.len());
}

#[test]
fn test_rename_apply_rust_on_temp_copy() {
    let src = fixture("rust-repo");
    let tmp = tempfile::tempdir().expect("Failed to create tempdir");
    let dst = tmp.path().join("rust-repo");
    copy_dir(&src, &dst);

    let tools = indexed_tools(&dst);
    let id = find_id(&tools, "new", "method", "crate::geometry::Point::new");
    let result = tools.rename(id, "create".to_string(), true);
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert_eq!(result["dry_run"].as_bool(), Some(false));

    let content = std::fs::read_to_string(dst.join("src/geometry.rs")).expect("read geometry.rs");
    assert!(content.contains("fn create("), "Expected renamed declaration:\n{}", content);
    assert!(
        content.contains("Point::create(0.0, 0.0)"),
        "Expected updated call site:\n{}",
        content
    );
    assert!(!content.contains("fn new("), "Old declaration still present");
    println!("Rust rename apply on temp copy succeeded");
}

#[test]
fn test_rename_apply_java_on_temp_copy() {
    let src = fixture("java-repo");
    let tmp = tempfile::tempdir().expect("Failed to create tempdir");
    let dst = tmp.path().join("java-repo");
    copy_dir(&src, &dst);

    let tools = indexed_tools(&dst);
    let id = find_id(
        &tools,
        "isEmpty",
        "method",
        "com.example.util.StringUtils.isEmpty",
    );
    let result = tools.rename(id, "isBlank".to_string(), true);
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert_eq!(result["dry_run"].as_bool(), Some(false));
    assert!(
        result["edit_count"].as_u64().unwrap_or(0) >= 1,
        "Expected at least one edit: {}",
        result
    );

    // JDT LS may return one large edit covering several occurrences; what
    // matters is the resulting file content.
    let path = dst.join("src/main/java/com/example/util/StringUtils.java");
    let content = std::fs::read_to_string(&path).expect("read StringUtils.java");
    assert!(
        content.contains("public static boolean isBlank(String str)"),
        "Expected renamed declaration:\n{}",
        content
    );
    assert!(
        content.contains("if (isBlank(str) || str.length() <= maxLength)"),
        "Expected renamed internal call:\n{}",
        content
    );
    assert!(
        content.contains("str.isEmpty()"),
        "String.isEmpty() must NOT be renamed:\n{}",
        content
    );
    assert!(
        !content.contains("public static boolean isEmpty("),
        "Old declaration still present:\n{}",
        content
    );
    println!("Java rename apply on temp copy succeeded");
}
