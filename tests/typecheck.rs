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
    let mut indexer = Indexer::in_memory().expect("Failed to create indexer");
    indexer.index_repo(&repo_str, false).expect("Failed to index");
    McpTools::new(indexer, repo_str)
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

#[test]
fn test_typecheck_rust_clean_then_error() {
    let (_tmp, dst) = temp_copy("rust-repo");
    let mut tools = indexed_tools(&dst);

    // Clean file: no errors (an unused-import warning is expected).
    let result = tools.typecheck(None, Some("src/geometry.rs".to_string()));
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert_eq!(
        result["error_count"].as_u64(),
        Some(0),
        "Clean file should have no errors: {}",
        result
    );
    println!(
        "Rust clean typecheck OK (warnings: {})",
        result["warning_count"]
    );

    // Inject a type error and reindex so the db reflects the new content.
    let geometry = dst.join("src/geometry.rs");
    let mut content = std::fs::read_to_string(&geometry).unwrap();
    content.push_str("\npub fn broken() -> i32 {\n    \"not an i32\"\n}\n");
    std::fs::write(&geometry, content).unwrap();
    tools.index(None, Some(true));

    let result = tools.typecheck(None, Some("src/geometry.rs".to_string()));
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert!(
        result["error_count"].as_u64().unwrap_or(0) >= 1,
        "Expected type error: {}",
        result
    );
    let messages = result["diagnostics"]
        .as_array()
        .map(|d| {
            d.iter()
                .map(|i| i["message"].as_str().unwrap_or(""))
                .collect::<Vec<_>>()
                .join(" | ")
        })
        .unwrap_or_default();
    assert!(
        messages.to_lowercase().contains("mismatch"),
        "Expected a mismatched-types diagnostic: {}",
        messages
    );
    println!("Rust error typecheck OK: {}", messages);
}

#[test]
fn test_typecheck_java_clean_then_error() {
    let (_tmp, dst) = temp_copy("java-repo");
    let mut tools = indexed_tools(&dst);
    let rel = "src/main/java/com/example/util/StringUtils.java";

    // Clean file: no errors.
    let result = tools.typecheck(None, Some(rel.to_string()));
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert_eq!(
        result["error_count"].as_u64(),
        Some(0),
        "Clean file should have no errors: {}",
        result
    );
    println!(
        "Java clean typecheck OK (warnings: {})",
        result["warning_count"]
    );

    // Inject a type error just before the class's closing brace.
    let path = dst.join(rel);
    let mut content = std::fs::read_to_string(&path).unwrap();
    let pos = content.rfind('}').expect("closing brace");
    content.insert_str(
        pos,
        "\n    public static int broken() {\n        return \"not an int\";\n    }\n",
    );
    std::fs::write(&path, content).unwrap();
    tools.index(None, Some(true));

    let result = tools.typecheck(None, Some(rel.to_string()));
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert!(
        result["error_count"].as_u64().unwrap_or(0) >= 1,
        "Expected type error: {}",
        result
    );
    let messages = result["diagnostics"]
        .as_array()
        .map(|d| {
            d.iter()
                .map(|i| i["message"].as_str().unwrap_or(""))
                .collect::<Vec<_>>()
                .join(" | ")
        })
        .unwrap_or_default();
    assert!(
        messages.contains("Type mismatch") || messages.contains("cannot convert"),
        "Expected a type-mismatch diagnostic: {}",
        messages
    );
    println!("Java error typecheck OK: {}", messages);
}

#[test]
fn test_typecheck_unsupported_language() {
    let repo = fixture("java-repo");
    let tools = indexed_tools(&repo);
    // Extension check happens before any file read, so a nonexistent
    // unsupported-extension path is enough to exercise the error.
    // (Python is supported now; Go is not.)
    let result = tools.typecheck(None, Some("whatever.go".to_string()));
    assert!(
        result["error"]
            .as_str()
            .map(|e| e.contains("not supported"))
            .unwrap_or(false),
        "Expected unsupported-language error: {}",
        result
    );
    println!("Unsupported-language rejection OK");
}
