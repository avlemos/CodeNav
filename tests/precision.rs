use codenav::indexer::Indexer;
use codenav::models::Confidence;
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("test/fixtures")
        .join(name)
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

/// Universal Java names (toString etc.) get definition-verified references:
/// a TRUE reference must survive verification as a high-confidence edge,
/// while normal (non-universal) edges are unaffected.
#[test]
fn test_java_universal_name_references_are_verified() {
    let tmp = tempfile::tempdir().expect("Failed to create tempdir");
    let repo = tmp.path().join("java-repo");
    copy_dir(&fixture("java-repo"), &repo);

    // Add a class with a toString override and two callers: one calling
    // this.toString() (universal name, definition-verified) and one calling
    // StringUtils.isEmpty (normal name).
    let demo = repo.join("src/main/java/com/example/util/ToStringDemo.java");
    std::fs::write(
        &demo,
        "package com.example.util;\n\
         \n\
         public class ToStringDemo {\n\
         \x20   private final String value;\n\
         \n\
         \x20   public ToStringDemo(String value) {\n\
         \x20       this.value = value;\n\
         \x20   }\n\
         \n\
         \x20   @Override\n\
         \x20   public String toString() {\n\
         \x20       return \"demo:\" + value;\n\
         \x20   }\n\
         \n\
         \x20   public String describe() {\n\
         \x20       return this.toString();\n\
         \x20   }\n\
         \n\
         \x20   public boolean empty() {\n\
         \x20       return StringUtils.isEmpty(value);\n\
         \x20   }\n\
         }\n",
    )
    .unwrap();

    let db_path = tmp.path().join("index.db");
    let db_path_str = db_path.to_string_lossy().to_string();
    let repo_str = repo.to_string_lossy().to_string();
    let mut indexer = Indexer::new(&db_path_str)
        .expect("Failed to create indexer")
        .with_lsp(true);
    indexer.index_repo(&repo_str, false).expect("Failed to index");
    let db = indexer.db();

    // The verified toString reference from describe() must be a high-
    // confidence edge targeting ToStringDemo.toString.
    let symbols = db.search_symbols("toString", None, None, 10).unwrap();
    let ts = symbols
        .iter()
        .find(|s| s.fqn == "com.example.util.ToStringDemo.toString")
        .expect("Expected ToStringDemo.toString symbol");
    let edges = db.get_call_edges_to(&ts.id, &ts.fqn).unwrap();
    let describe = db
        .search_symbols("describe", None, None, 10)
        .unwrap()
        .into_iter()
        .find(|s| s.fqn == "com.example.util.ToStringDemo.describe")
        .expect("Expected describe symbol");
    assert!(
        edges.iter().any(|e| e.source_id == describe.id
            && e.confidence == Confidence::High),
        "Expected verified high-confidence toString edge from describe(), got {:?}",
        edges
    );

    // Sanity: a normal (non-universal) edge is unaffected.
    let symbols = db.search_symbols("isEmpty", None, None, 10).unwrap();
    let is_empty = symbols
        .iter()
        .find(|s| s.fqn == "com.example.util.StringUtils.isEmpty")
        .expect("Expected StringUtils.isEmpty symbol");
    let edges = db.get_call_edges_to(&is_empty.id, &is_empty.fqn).unwrap();
    let empty = db
        .search_symbols("empty", None, None, 10)
        .unwrap()
        .into_iter()
        .find(|s| s.fqn == "com.example.util.ToStringDemo.empty")
        .expect("Expected empty symbol");
    assert!(
        edges.iter().any(|e| e.source_id == empty.id
            && e.confidence == Confidence::High),
        "Expected high-confidence isEmpty edge from empty(), got {:?}",
        edges
    );

    println!("Universal-name definition verification OK");
}
