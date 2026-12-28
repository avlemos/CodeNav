use codenav::db::Database;
use codenav::indexer::Indexer;
use codenav::watch::spawn_watch;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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

fn wait_for<F: Fn() -> bool>(timeout: Duration, what: &str, f: F) {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    panic!("Timed out waiting for {}", what);
}

#[test]
fn test_watch_detects_changes_and_deletions() {
    let tmp = tempfile::tempdir().expect("Failed to create tempdir");
    let repo = tmp.path().join("rust-repo");
    copy_dir(&fixture("rust-repo"), &repo);
    let db_path = tmp.path().join("index.db");
    let db_path_str = db_path.to_string_lossy().to_string();

    let indexer = Indexer::new(&db_path_str)
        .expect("Failed to create indexer")
        .quiet(true);
    let mut handle = spawn_watch(
        indexer,
        repo.to_string_lossy().to_string(),
        Duration::from_millis(300),
    );

    // Second connection to query the index while the watcher writes
    // (SQLite WAL + busy_timeout allow this).
    let db = Database::new(&db_path_str).expect("Failed to open query connection");

    // 1. Initial index completes.
    wait_for(Duration::from_secs(15), "initial index", || {
        db.search_symbols("Point", None, None, 10)
            .map(|s| !s.is_empty())
            .unwrap_or(false)
    });

    // 2. Modify a file: a newly added function must appear in the index.
    let geometry = repo.join("src/geometry.rs");
    let mut content = std::fs::read_to_string(&geometry).unwrap();
    content.push_str("\n/// Added by watch test.\npub fn added_later() -> i32 {\n    42\n}\n");
    std::fs::write(&geometry, content).unwrap();

    wait_for(Duration::from_secs(15), "new symbol after edit", || {
        db.search_symbols("added_later", None, None, 10)
            .map(|s| s.iter().any(|s| s.fqn == "crate::geometry::added_later"))
            .unwrap_or(false)
    });

    // 3. Delete a file: its symbols and file hash must be removed.
    std::fs::remove_file(&geometry).unwrap();

    wait_for(Duration::from_secs(15), "symbols removed after delete", || {
        db.search_symbols("Point", None, None, 10)
            .map(|s| s.is_empty())
            .unwrap_or(false)
    });
    assert!(
        db.get_file_hash("src/geometry.rs").unwrap().is_none(),
        "File hash should be removed after delete"
    );

    handle.stop();
    println!("watch daemon change + deletion detection OK");
}

#[test]
fn test_watch_handle_drop_stops_thread() {
    let tmp = tempfile::tempdir().expect("Failed to create tempdir");
    let repo = tmp.path().join("rust-repo");
    copy_dir(&fixture("rust-repo"), &repo);
    let db_path = tmp.path().join("index.db");
    let db_path_str = db_path.to_string_lossy().to_string();

    let indexer = Indexer::new(&db_path_str)
        .expect("Failed to create indexer")
        .quiet(true);
    let handle = spawn_watch(
        indexer,
        repo.to_string_lossy().to_string(),
        Duration::from_millis(100),
    );
    // Dropping the handle must stop and join the watcher thread.
    drop(handle);
    println!("watch handle drop stops thread OK");
}
