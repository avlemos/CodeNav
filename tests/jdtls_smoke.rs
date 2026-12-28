use codenav::lsp::jdtls::JdtLs;
use codenav::lsp::path_to_uri;
use std::path::PathBuf;
use std::time::Duration;

/// JDT LS instances use a per-repo -data workspace directory; serialize the
/// tests in this binary so they don't share a workspace concurrently.
static JDTLS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn test_jdtls_references_and_definition() {
    let _guard = JDTLS_LOCK.lock().unwrap();
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("test/fixtures/java-repo");
    let file = repo.join("src/main/java/com/example/util/StringUtils.java");
    let uri = path_to_uri(&file);
    let source = std::fs::read_to_string(&file).expect("Failed to read StringUtils.java");
    let lines: Vec<&str> = source.lines().collect();

    let mut jdtls = JdtLs::start(&repo).expect("Failed to start JDT LS");

    jdtls
        .client
        .did_open(&uri, "java", &source)
        .expect("didOpen failed");

    // Locate the isEmpty declaration (first "isEmpty(" in the file).
    let (decl_line, decl_char) = lines
        .iter()
        .enumerate()
        .find_map(|(i, l)| l.find("isEmpty(").map(|c| (i as u32, c as u32)))
        .expect("isEmpty declaration not found");
    // And the call site inside truncate().
    let call_line = lines
        .iter()
        .position(|l| l.contains("if (isEmpty(str)"))
        .expect("isEmpty call site not found") as u32;
    let call_char = lines[call_line as usize].find("isEmpty").unwrap() as u32;

    // JDT LS imports Maven projects asynchronously after initialize; poll
    // until references resolve instead of relying on a fixed sleep.
    let mut refs = Vec::new();
    for _ in 0..15 {
        refs = jdtls
            .client
            .references_with_retry(&uri, "java", &source, decl_line, decl_char + 2)
            .expect("references request failed");
        if !refs.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    println!("isEmpty references: {} locations", refs.len());
    for r in &refs {
        println!("  reference at line {}", r.range.start.line);
    }
    assert!(
        refs.iter().any(|r| r.range.start.line == call_line),
        "Expected a reference at the truncate() call site (line {})",
        call_line
    );

    let mut defs = Vec::new();
    for _ in 0..15 {
        defs = jdtls
            .client
            .definition_with_retry(&uri, "java", &source, call_line, call_char + 2)
            .expect("definition request failed");
        if !defs.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    println!("isEmpty definitions: {} locations", defs.len());
    assert!(
        defs.iter().any(|d| d.range.start.line == decl_line),
        "Expected definition at the isEmpty declaration (line {})",
        decl_line
    );

    jdtls.shutdown().expect("shutdown failed");
    println!("JDT LS smoke test passed");
}

#[test]
fn test_java_lsp_enrichment_at_index_time() {
    let _guard = JDTLS_LOCK.lock().unwrap();
    use codenav::indexer::Indexer;
    use codenav::models::Confidence;

    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("test/fixtures/java-repo");
    let repo_str = repo.to_string_lossy().to_string();
    let mut indexer = Indexer::in_memory()
        .expect("Failed to create indexer")
        .with_lsp(true);
    indexer.index_repo(&repo_str, false).expect("Failed to index");

    let db = indexer.db();
    let symbols = db
        .get_symbols_by_file("src/main/java/com/example/util/StringUtils.java")
        .expect("Failed to get symbols");
    let truncate = symbols
        .iter()
        .find(|s| s.fqn.ends_with(".truncate"))
        .expect("truncate symbol not found");
    let edges = db.get_edges_from(&truncate.id).expect("Failed to get edges");
    assert!(
        edges.iter().any(|e| e.confidence == Confidence::High
            && e.target_fqn.ends_with(".isEmpty")),
        "Expected high-confidence LSP call edge truncate -> isEmpty, got: {:?}",
        edges
            .iter()
            .map(|e| (&e.target_fqn, e.confidence.as_str()))
            .collect::<Vec<_>>()
    );
    println!("Java LSP enrichment produced high-confidence edges at index time");
}
