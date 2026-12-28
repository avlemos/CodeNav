//! Incremental watch indexing daemon (v2).
//!
//! The watcher repeatedly runs incremental indexing (`index_repo` with
//! incremental=true) on an interval. The indexer already detects new,
//! modified (mtime + content hash), and deleted files, so the daemon is a
//! thin loop around it. Designed for millisecond-mtime detection so
//! same-second edits are never missed.
//!
//! Usage patterns:
//! - CLI: `codenav watch <repo>` runs it in the foreground.
//! - MCP: `codenav serve --watch` runs it on a background thread with a
//!   second SQLite connection (WAL + busy_timeout allow concurrency).
//! - Tests: spawn with a short interval and a temp DB, query through a
//!   second connection.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;
use crate::indexer::Indexer;

/// Handle to a running watcher. Stopping (or dropping) the handle signals
/// the watcher thread and joins it.
pub struct WatchHandle {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WatchHandle {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Spawn a background watcher. Takes ownership of the indexer (the thread
/// owns the SQLite connection). The initial index runs immediately on
/// start; afterwards the repo is re-scanned every `interval`.
///
/// The indexer should be created with `.quiet(true)` so idle polls don't
/// spam logs; this function logs one line per effective reindex.
pub fn spawn_watch(mut indexer: Indexer, repo_root: String, interval: Duration) -> WatchHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();

    let thread = std::thread::spawn(move || {
        eprintln!("[watch] initial index of {} ...", repo_root);
        if let Err(e) = indexer.index_repo(&repo_root, true) {
            eprintln!("[watch] initial index failed: {:#}", e);
        }

        while !stop_flag.load(Ordering::SeqCst) {
            std::thread::sleep(interval);
            if stop_flag.load(Ordering::SeqCst) {
                break;
            }
            match indexer.index_repo(&repo_root, true) {
                Ok(r) if r.indexed_files > 0 || r.deleted_files > 0 => {
                    eprintln!(
                        "[watch] reindexed: {} file(s) updated, {} deleted (+{} symbols, +{} edges, {}ms)",
                        r.indexed_files, r.deleted_files, r.new_symbols, r.new_edges, r.duration_ms
                    );
                }
                Ok(_) => {}
                Err(e) => eprintln!("[watch] reindex failed: {:#}", e),
            }
        }
        eprintln!("[watch] stopped");
    });

    WatchHandle {
        stop,
        thread: Some(thread),
    }
}
