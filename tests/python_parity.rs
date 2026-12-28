use codenav::indexer::Indexer;
use codenav::mcp::tools::McpTools;
use codenav::models::Confidence;
use std::collections::HashSet;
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

fn find_id(tools: &McpTools, query: &str, kind: Option<&str>, fqn: &str) -> String {
    let res = tools.search(query.to_string(), kind.map(|k| k.to_string()), None, Some(20));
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

const BASE_SVC: &str = "src/main/python/com/example/core/BaseService.py";
const USER_SVC: &str = "src/main/python/com/example/core/UserService.py";
const GET_NAME_FQN: &str = "com.example.core.BaseService.get_name";

#[test]
fn test_python_lsp_enrichment_cross_file() {
    let repo = fixture("python-repo");
    let repo_str = repo.to_string_lossy().to_string();
    let mut indexer = Indexer::in_memory()
        .expect("Failed to create indexer")
        .with_lsp(true);
    indexer.index_repo(&repo_str, false).expect("Failed to index");
    let db = indexer.db();

    // pyright resolves self.get_name() in UserService.create_user to
    // BaseService.get_name across files (inheritance-aware).
    let symbols = db.search_symbols("get_name", None, None, 10).unwrap();
    let target = symbols
        .iter()
        .find(|s| s.fqn == GET_NAME_FQN)
        .expect("Expected get_name symbol");
    let edges = db.get_call_edges_to(&target.id, &target.fqn).unwrap();
    let create_user = db
        .search_symbols("create_user", None, None, 10)
        .unwrap()
        .into_iter()
        .find(|s| s.fqn == "com.example.core.UserService.create_user")
        .expect("Expected create_user symbol");
    assert!(
        edges
            .iter()
            .any(|e| e.source_id == create_user.id && e.confidence == Confidence::High),
        "Expected high-confidence cross-file edge create_user -> get_name, got {:?}",
        edges
    );
    println!("Python LSP enrichment cross-file OK");
}

#[test]
fn test_python_rename_dry_run_and_apply() {
    // Dry run on the fixture: edits span both files, nothing written.
    let repo = fixture("python-repo");
    let tools = indexed_tools(&repo);
    let id = find_id(&tools, "get_name", Some("method"), GET_NAME_FQN);
    let result = tools.rename(id.clone(), "fetch_name".to_string(), false);
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert_eq!(result["dry_run"].as_bool(), Some(true));
    let edits = result["edits"].as_array().expect("edits");
    assert!(edits.len() >= 2, "Expected declaration + call edits: {:?}", edits);
    let files: HashSet<&str> = edits.iter().map(|e| e["file"].as_str().unwrap()).collect();
    assert!(files.contains(BASE_SVC), "Expected BaseService.py edit: {:?}", files);
    assert!(files.contains(USER_SVC), "Expected UserService.py edit: {:?}", files);
    let content = std::fs::read_to_string(repo.join(BASE_SVC)).unwrap();
    assert!(content.contains("def get_name(self):"), "Dry run modified the file!");

    // Apply on a temp copy: declaration and call site both updated.
    let (_tmp, dst) = temp_copy("python-repo");
    let tools = indexed_tools(&dst);
    let id = find_id(&tools, "get_name", Some("method"), GET_NAME_FQN);
    let result = tools.rename(id, "fetch_name".to_string(), true);
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert_eq!(result["dry_run"].as_bool(), Some(false));

    let base = std::fs::read_to_string(dst.join(BASE_SVC)).unwrap();
    assert!(base.contains("def fetch_name(self):"), "BaseService.py:\n{}", base);
    assert!(!base.contains("def get_name("), "Old declaration remains:\n{}", base);
    let user = std::fs::read_to_string(dst.join(USER_SVC)).unwrap();
    assert!(user.contains("self.fetch_name()"), "UserService.py:\n{}", user);
    assert!(!user.contains("self.get_name()"), "Old call remains:\n{}", user);
    println!("Python rename dry run + apply OK");
}

#[test]
fn test_python_edit_replace_body() {
    let (_tmp, dst) = temp_copy("python-repo");
    let mut tools = indexed_tools(&dst);
    let id = find_id(&tools, "get_name", Some("method"), GET_NAME_FQN);
    let result = tools.edit(
        id,
        "replace_body".to_string(),
        Some("return self.name.upper()".to_string()),
        None,
        None,
        true,
    );
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert_eq!(result["valid"].as_bool(), Some(true), "Result: {}", result);
    assert_eq!(result["applied"].as_bool(), Some(true), "Result: {}", result);
    let content = std::fs::read_to_string(dst.join(BASE_SVC)).unwrap();
    assert!(content.contains("return self.name.upper()"), "Content:\n{}", content);
    assert!(!content.contains("return self.name\n"), "Old body remains:\n{}", content);
    println!("Python replace_body OK");
}

#[test]
fn test_python_edit_insert_method() {
    let (_tmp, dst) = temp_copy("python-repo");
    let mut tools = indexed_tools(&dst);
    let id = find_id(&tools, "BaseService", Some("class"), "com.example.core.BaseService");
    let source = "    def describe(self):\n        return self.name";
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
    let content = std::fs::read_to_string(dst.join(BASE_SVC)).unwrap();
    assert!(content.contains("def describe(self):"), "Content:\n{}", content);
    println!("Python insert_method OK");
}

#[test]
fn test_python_edit_delete_method_with_decorator() {
    let (_tmp, dst) = temp_copy("python-repo");
    // Add a decorated method (dedent to UserService level after the nested
    // Address class) so delete can be checked to remove the decorator too.
    let user_path = dst.join(USER_SVC);
    let mut content = std::fs::read_to_string(&user_path).unwrap();
    content.push_str("\n    @staticmethod\n    def helper():\n        return 42\n");
    std::fs::write(&user_path, content).unwrap();

    let mut tools = indexed_tools(&dst);
    let id = find_id(&tools, "helper", Some("method"), "com.example.core.UserService.helper");
    let result = tools.edit(id, "delete_method".to_string(), None, None, None, true);
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert_eq!(result["valid"].as_bool(), Some(true), "Result: {}", result);
    assert_eq!(result["applied"].as_bool(), Some(true), "Result: {}", result);
    assert!(result["callers"]["direct_callers"].is_u64(), "Expected callers impact: {}", result);
    let content = std::fs::read_to_string(&user_path).unwrap();
    assert!(!content.contains("def helper()"), "Method not deleted:\n{}", content);
    assert!(!content.contains("@staticmethod"), "Decorator not deleted:\n{}", content);
    println!("Python delete_method with decorator OK");
}

#[test]
fn test_python_typecheck_clean_then_error() {
    let (_tmp, dst) = temp_copy("python-repo");
    let mut tools = indexed_tools(&dst);

    // Clean file: pyright reports no errors on the fixture.
    let result = tools.typecheck(None, Some(BASE_SVC.to_string()));
    assert!(result.get("error").is_none(), "Unexpected error: {}", result);
    assert_eq!(
        result["error_count"].as_u64(),
        Some(0),
        "Clean file should have no errors: {}",
        result
    );
    println!("Python clean typecheck OK");

    // Inject a return-type error at module level (dedent after the class).
    let path = dst.join(BASE_SVC);
    let mut content = std::fs::read_to_string(&path).unwrap();
    content.push_str("\ndef broken() -> int:\n    return \"not an int\"\n");
    std::fs::write(&path, content).unwrap();
    tools.index(None, Some(true));

    let result = tools.typecheck(None, Some(BASE_SVC.to_string()));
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
        messages.contains("not assignable") || messages.contains("return type"),
        "Expected a return-type diagnostic: {}",
        messages
    );
    println!("Python error typecheck OK: {}", messages);
}
