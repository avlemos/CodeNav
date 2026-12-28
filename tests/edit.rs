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
    let indexer = Indexer::in_memory().expect("Failed to create indexer");
    let mut indexer = indexer;
    indexer.index_repo(&repo_str, false).expect("Failed to index");
    McpTools::new(indexer, repo_str)
}

fn find_id(tools: &McpTools, query: &str, kind: Option<&str>, fqn: &str) -> String {
    let res = tools.search(
        query.to_string(),
        kind.map(|k| k.to_string()),
        None,
        Some(20),
    );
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

fn temp_copy(fixture_name: &str) -> (tempfile::TempDir, PathBuf) {
    let src = fixture(fixture_name);
    let tmp = tempfile::tempdir().expect("Failed to create tempdir");
    let dst = tmp.path().join(fixture_name);
    copy_dir(&src, &dst);
    (tmp, dst)
}

const JAVA_UTILS: &str = "src/main/java/com/example/util/StringUtils.java";
const RUST_GEOMETRY: &str = "src/geometry.rs";

#[test]
fn test_edit_replace_body_java_dry_run() {
    let repo = fixture("java-repo");
    let mut tools = indexed_tools(&repo);
    let id = find_id(
        &tools,
        "truncate",
        Some("method"),
        "com.example.util.StringUtils.truncate",
    );
    let result = tools.edit(
        id,
        "replace_body".to_string(),
        Some("{\n        return str;\n    }".to_string()),
        None,
        None,
        false,
    );
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert_eq!(result["valid"].as_bool(), Some(true), "Result: {}", result);
    assert_eq!(result["applied"].as_bool(), Some(false));
    assert_eq!(result["dry_run"].as_bool(), Some(true));
    // Dry run must not modify the file.
    let content = std::fs::read_to_string(repo.join(JAVA_UTILS)).unwrap();
    assert!(content.contains("str.substring(0, maxLength)"));
    println!("Java replace_body dry run OK");
}

#[test]
fn test_edit_replace_body_java_apply_and_invalid() {
    let (_tmp, dst) = temp_copy("java-repo");
    let mut tools = indexed_tools(&dst);

    // Valid apply.
    let id = find_id(
        &tools,
        "isEmpty",
        Some("method"),
        "com.example.util.StringUtils.isEmpty",
    );
    let result = tools.edit(
        id,
        "replace_body".to_string(),
        Some("{\n        return str == null;\n    }".to_string()),
        None,
        None,
        true,
    );
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert_eq!(result["valid"].as_bool(), Some(true), "Result: {}", result);
    assert_eq!(result["applied"].as_bool(), Some(true), "Result: {}", result);
    assert_eq!(result["index_updated"].as_bool(), Some(true));
    let content = std::fs::read_to_string(dst.join(JAVA_UTILS)).unwrap();
    assert!(content.contains("return str == null;"), "Content:\n{}", content);
    assert!(!content.contains("str == null || str.isEmpty()"));

    // Invalid body must be rejected and NOT written (even with apply=true).
    let id = find_id(
        &tools,
        "truncate",
        Some("method"),
        "com.example.util.StringUtils.truncate",
    );
    let result = tools.edit(
        id,
        "replace_body".to_string(),
        Some("{ this is not valid java".to_string()),
        None,
        None,
        true,
    );
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert_eq!(result["valid"].as_bool(), Some(false), "Result: {}", result);
    assert_eq!(result["applied"].as_bool(), Some(false));
    assert!(
        result["errors"].as_array().map(|e| !e.is_empty()).unwrap_or(false),
        "Expected syntax errors: {}",
        result
    );
    let content = std::fs::read_to_string(dst.join(JAVA_UTILS)).unwrap();
    assert!(content.contains("str.substring(0, maxLength)"), "Invalid edit was written!\n{}", content);
    println!("Java replace_body apply + invalid rejection OK");
}

#[test]
fn test_edit_insert_method_java() {
    let (_tmp, dst) = temp_copy("java-repo");
    let mut tools = indexed_tools(&dst);
    let id = find_id(&tools, "StringUtils", Some("class"), "com.example.util.StringUtils");
    let source = "    public static boolean isBlankString(String str) {\n        return str == null || str.trim().isEmpty();\n    }";
    let result = tools.edit(
        id,
        "insert_method".to_string(),
        None,
        Some(source.to_string()),
        None,
        true,
    );
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert_eq!(result["valid"].as_bool(), Some(true), "Result: {}", result);
    assert_eq!(result["applied"].as_bool(), Some(true), "Result: {}", result);
    let content = std::fs::read_to_string(dst.join(JAVA_UTILS)).unwrap();
    assert!(content.contains("public static boolean isBlankString(String str)"), "Content:\n{}", content);
    println!("Java insert_method OK");
}

#[test]
fn test_edit_delete_method_java() {
    let (_tmp, dst) = temp_copy("java-repo");
    let mut tools = indexed_tools(&dst);
    let id = find_id(
        &tools,
        "isEmpty",
        Some("method"),
        "com.example.util.StringUtils.isEmpty",
    );
    let result = tools.edit(id, "delete_method".to_string(), None, None, None, true);
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert_eq!(result["valid"].as_bool(), Some(true), "Result: {}", result);
    assert_eq!(result["applied"].as_bool(), Some(true), "Result: {}", result);
    // Callers are reported, call sites are NOT modified.
    assert!(
        result["callers"]["direct_callers"].is_u64(),
        "Expected callers impact in result: {}",
        result
    );
    let content = std::fs::read_to_string(dst.join(JAVA_UTILS)).unwrap();
    assert!(!content.contains("public static boolean isEmpty("), "Method not deleted:\n{}", content);
    assert!(!content.contains("Checks if a string is null or empty"), "Javadoc not deleted:\n{}", content);
    assert!(
        content.contains("if (isEmpty(str) ||"),
        "Call site must be left untouched:\n{}",
        content
    );
    assert!(content.contains("public static String truncate("));
    println!("Java delete_method OK (callers reported: {})", result["callers"]["direct_callers"]);
}

#[test]
fn test_edit_replace_body_rust() {
    let (_tmp, dst) = temp_copy("rust-repo");
    let mut tools = indexed_tools(&dst);
    let id = find_id(&tools, "new", Some("method"), "crate::geometry::Point::new");
    let result = tools.edit(
        id,
        "replace_body".to_string(),
        Some("{\n        Point { x: x + 1.0, y: y + 1.0 }\n    }".to_string()),
        None,
        None,
        true,
    );
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert_eq!(result["valid"].as_bool(), Some(true), "Result: {}", result);
    assert_eq!(result["applied"].as_bool(), Some(true), "Result: {}", result);
    let content = std::fs::read_to_string(dst.join(RUST_GEOMETRY)).unwrap();
    assert!(content.contains("Point { x: x + 1.0, y: y + 1.0 }"), "Content:\n{}", content);
    println!("Rust replace_body OK");
}

#[test]
fn test_edit_delete_method_rust() {
    let (_tmp, dst) = temp_copy("rust-repo");
    let mut tools = indexed_tools(&dst);
    let id = find_id(&tools, "origin", Some("method"), "crate::geometry::origin");
    let result = tools.edit(id, "delete_method".to_string(), None, None, None, true);
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert_eq!(result["valid"].as_bool(), Some(true), "Result: {}", result);
    assert_eq!(result["applied"].as_bool(), Some(true), "Result: {}", result);
    let content = std::fs::read_to_string(dst.join(RUST_GEOMETRY)).unwrap();
    assert!(!content.contains("pub fn origin()"), "Function not deleted:\n{}", content);
    assert!(!content.contains("Free function: origin point"), "Doc comment not deleted:\n{}", content);
    // The call site in Point::new's sibling origin() is gone with the function;
    // other call sites elsewhere must remain untouched.
    println!("Rust delete_method OK");
}

#[test]
fn test_edit_insert_method_rust_trait() {
    let (_tmp, dst) = temp_copy("rust-repo");
    let mut tools = indexed_tools(&dst);
    let id = find_id(&tools, "Shape", Some("trait"), "crate::geometry::Shape");
    let source = "    /// Double the area.\n    fn double_area(&self) -> f64 {\n        self.area() * 2.0\n    }";
    let result = tools.edit(
        id,
        "insert_method".to_string(),
        None,
        Some(source.to_string()),
        None,
        true,
    );
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert_eq!(result["valid"].as_bool(), Some(true), "Result: {}", result);
    assert_eq!(result["applied"].as_bool(), Some(true), "Result: {}", result);
    let content = std::fs::read_to_string(dst.join(RUST_GEOMETRY)).unwrap();
    assert!(content.contains("fn double_area(&self) -> f64"), "Content:\n{}", content);
    println!("Rust insert_method into trait OK");
}

#[test]
fn test_edit_rejects_wrong_kind() {
    let repo = fixture("java-repo");
    let mut tools = indexed_tools(&repo);
    let id = find_id(&tools, "StringUtils", Some("class"), "com.example.util.StringUtils");

    let result = tools.edit(
        id.clone(),
        "replace_body".to_string(),
        Some("{}".to_string()),
        None,
        None,
        false,
    );
    assert!(
        result["error"].as_str().map(|e| e.contains("method/constructor")).unwrap_or(false),
        "Expected kind error: {}",
        result
    );

    let result = tools.edit(id, "delete_method".to_string(), None, None, None, false);
    assert!(
        result["error"].as_str().map(|e| e.contains("method/constructor")).unwrap_or(false),
        "Expected kind error: {}",
        result
    );
    println!("Wrong-kind rejection OK");
}
