use anyhow::{Context, Result};
use walkdir::WalkDir;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use rayon::prelude::*;
use crate::db::Database;
use crate::parser::{ParserRegistry, hash_content};
use crate::models::{FileHash, Symbol, Edge};

/// Directories to skip during indexing (build artifacts, VCS, dependencies, etc.)
const SKIP_DIRS: &[&str] = &[
    ".git", ".svn", ".hg",
    "target", "build", "out", "dist",
    "node_modules",
    ".idea", ".vscode", ".settings",
    "__pycache__",
    ".gradle",
];

pub struct Indexer {
    db: Database,
    registry: ParserRegistry,
    lsp_enabled: bool,
    quiet: bool,
}

pub struct IndexResult {
    pub indexed_files: u32,
    pub new_symbols: u32,
    pub new_edges: u32,
    /// Files removed from disk since the last index (incremental only).
    pub deleted_files: u32,
    pub duration_ms: u128,
}

/// A file that may need (re)indexing, determined by a fast mtime pre-check.
struct PendingFile {
    file_path: PathBuf,
    rel_path: String,
    mtime: i64,
    existing_hash: Option<String>,
}

/// Outcome of the parallel parse phase.
enum ParseOutcome {
    /// Content changed: symbols/edges must be re-inserted.
    Changed {
        rel_path: String,
        symbols: Vec<Symbol>,
        edges: Vec<Edge>,
        file_hash: FileHash,
    },
    /// mtime changed but content identical: only update the stored mtime.
    Unchanged {
        rel_path: String,
        mtime: i64,
        content_hash: String,
    },
}

impl Indexer {
    pub fn new(db_path: &str) -> Result<Self> {
        Self::with_registry(db_path, ParserRegistry::with_defaults())
    }

    pub fn in_memory() -> Result<Self> {
        let db = Database::in_memory()?;
        Ok(Indexer {
            db,
            registry: ParserRegistry::with_defaults(),
            lsp_enabled: false,
            quiet: false,
        })
    }

    /// Create an indexer with a custom parser registry (e.g. for tests
    /// registering additional languages).
    pub fn with_registry(db_path: &str, registry: ParserRegistry) -> Result<Self> {
        let db = Database::new(db_path)?;
        Ok(Indexer {
            db,
            registry,
            lsp_enabled: false,
            quiet: false,
        })
    }

    pub fn registry(&self) -> &ParserRegistry {
        &self.registry
    }

    /// Enable LSP-based edge enrichment at index time (rust-analyzer for Rust).
    pub fn with_lsp(mut self, enabled: bool) -> Self {
        self.lsp_enabled = enabled;
        self
    }

    /// Suppress per-phase progress logs (used by the watch daemon, which
    /// logs its own concise per-reindex summary instead).
    pub fn quiet(mut self, enabled: bool) -> Self {
        self.quiet = enabled;
        self
    }

    pub fn index_repo(&mut self, repo_path: &str, incremental: bool) -> Result<IndexResult> {
        self.index_repo_with_progress(repo_path, incremental, None)
    }

    /// Index a repo with optional progress callback.
    /// Callback receives (files_done, files_total, current_file_name).
    ///
    /// Pipeline:
    ///   1. Walk + fast mtime pre-check (sequential, cheap); files are
    ///      grouped by language via the parser registry
    ///   2. Read + hash + parse in parallel per language (rayon, one
    ///      parser instance per thread per language)
    ///   3. Batch inserts, one transaction per file (sequential)
    pub fn index_repo_with_progress(
        &mut self,
        repo_path: &str,
        incremental: bool,
        progress: Option<&(dyn Fn(u32, u32, &str) + Sync)>,
    ) -> Result<IndexResult> {
        let start = Instant::now();
        // Canonicalize so LSP rootUri/file URIs are absolute even when the
        // CLI is given a relative repo path.
        let repo = Path::new(repo_path)
            .canonicalize()
            .context(format!("Repo path does not exist: {}", repo_path))?;

        // ---- Phase 1: collect files with registered extensions, skip
        // non-source directories, fast mtime pre-check ----
        let mut current_files: Vec<PathBuf> = Vec::new();
        let mut pending: HashMap<String, Vec<PendingFile>> = HashMap::new();

        for entry in WalkDir::new(&repo)
            .into_iter()
            .filter_entry(|e| {
                if e.file_type().is_dir() {
                    if let Some(name) = e.file_name().to_str() {
                        return !SKIP_DIRS.contains(&name);
                    }
                }
                true
            })
            .filter_map(|e| e.ok())
        {
            let file_path = entry.path();
            if !entry.file_type().is_file() {
                continue;
            }
            let Some(ext) = file_path.extension().and_then(|s| s.to_str()) else {
                continue;
            };
            if !self.registry.supports(ext) {
                continue;
            }
            current_files.push(file_path.to_path_buf());

            let rel_path = file_path
                .strip_prefix(&repo)
                .context("Failed to get relative path")?
                .to_string_lossy()
                .to_string();

            let metadata = std::fs::metadata(file_path)?;
            // Millisecond precision: a watch daemon may index twice within
            // one second, and same-second edits must still be detected.
            // (Existing DBs store seconds; the content-hash confirmation
            // makes the one-time refresh a read-only pass, no reparse.)
            let mtime = metadata
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)?
                .as_millis() as i64;

            let existing = if incremental {
                self.db.get_file_hash(&rel_path)?
            } else {
                None
            };

            // Schedule for parse if new or mtime changed. Content hash is
            // confirmed in phase 2 (avoids re-reading unchanged files).
            let needs_parse = match &existing {
                Some(e) => e.mtime != mtime,
                None => true,
            };

            if needs_parse {
                pending.entry(ext.to_string()).or_default().push(PendingFile {
                    file_path: file_path.to_path_buf(),
                    rel_path,
                    mtime,
                    existing_hash: existing.map(|e| e.content_hash),
                });
            }
        }

        let total = current_files.len() as u32;
        if let Some(cb) = progress {
            cb(0, total, "scanning...");
        }

        let total_pending: u32 = pending.values().map(|v| v.len() as u32).sum();
        let mut indexed_files = 0u32;
        let mut total_symbols = 0u32;
        let mut total_edges = 0u32;

        let phase1_ms = start.elapsed().as_millis();
        if !self.quiet {
            eprintln!(
                "  [phase 1: scan+precheck] {} files ({} pending), {}ms",
                total, total_pending, phase1_ms
            );
        }

        // Files to enrich via LSP, captured before the pending map is
        // consumed by phase 2.
        let lsp_files: Vec<(PathBuf, String)> = if self.lsp_enabled {
            pending
                .get("rs")
                .map(|files| {
                    files
                        .iter()
                        .map(|p| (p.file_path.clone(), p.rel_path.clone()))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let lsp_java_files: Vec<(PathBuf, String)> = if self.lsp_enabled {
            pending
                .get("java")
                .map(|files| {
                    files
                        .iter()
                        .map(|p| (p.file_path.clone(), p.rel_path.clone()))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let lsp_python_files: Vec<(PathBuf, String)> = if self.lsp_enabled {
            pending
                .get("py")
                .map(|files| {
                    files
                        .iter()
                        .map(|p| (p.file_path.clone(), p.rel_path.clone()))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        if total_pending > 0 {
            // ---- Phase 2: parallel read + hash + parse, per language ----
            let phase2_start = Instant::now();
            let counter = AtomicU32::new(0);
            let cb_lock = Mutex::new(());
            let registry = &self.registry;

            let mut outcomes: Vec<ParseOutcome> = Vec::new();
            for (ext, files) in pending {
                let lang_outcomes: Vec<ParseOutcome> = files
                    .par_iter()
                    .map_init(
                        || registry.create(&ext).expect("registered parser"),
                        |parser, p| -> Result<ParseOutcome> {
                            let content = std::fs::read_to_string(&p.file_path)
                                .context(format!("Failed to read file: {}", p.file_path.display()))?;
                            let content_hash = hash_content(&content);

                            let content_changed = match &p.existing_hash {
                                Some(h) => *h != content_hash,
                                None => true,
                            };

                            let outcome = if !content_changed {
                                // Content identical despite mtime change: skip reindex.
                                ParseOutcome::Unchanged {
                                    rel_path: p.rel_path.clone(),
                                    mtime: p.mtime,
                                    content_hash,
                                }
                            } else {
                                let (symbols, edges) = parser.parse_file(&p.rel_path, &content)?;
                                ParseOutcome::Changed {
                                    rel_path: p.rel_path.clone(),
                                    symbols,
                                    edges,
                                    file_hash: FileHash {
                                        file_path: p.rel_path.clone(),
                                        mtime: p.mtime,
                                        content_hash,
                                    },
                                }
                            };

                            // Throttled progress reporting (serialized via mutex).
                            let done = counter.fetch_add(1, Ordering::Relaxed) + 1;
                            if done % 50 == 0 || done == total_pending {
                                let _guard = cb_lock.lock().unwrap();
                                if let Some(cb) = progress {
                                    let name = p
                                        .file_path
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or("?");
                                    cb(done, total_pending, name);
                                }
                            }

                            Ok(outcome)
                        },
                    )
                    .collect::<Result<Vec<ParseOutcome>>>()?;
                outcomes.extend(lang_outcomes);
            }

            if !self.quiet {
                eprintln!("  [phase 2: parallel parse] {}ms", phase2_start.elapsed().as_millis());
            }
            let phase3_start = Instant::now();

            // ---- Phase 3: sequential batched inserts ----
            for outcome in outcomes {
                match outcome {
                    ParseOutcome::Changed {
                        rel_path,
                        symbols,
                        edges,
                        file_hash,
                    } => {
                        total_symbols += symbols.len() as u32;
                        total_edges += edges.len() as u32;
                        self.db
                            .insert_file_data(&rel_path, &symbols, &edges, &file_hash)?;
                        indexed_files += 1;
                    }
                    ParseOutcome::Unchanged {
                        rel_path,
                        mtime,
                        content_hash,
                    } => {
                        // Content unchanged: just refresh the stored mtime so
                        // future incremental runs don't re-detect this file.
                        self.db.insert_file_hash(&FileHash {
                            file_path: rel_path,
                            mtime,
                            content_hash,
                        })?;
                    }
                }
            }
            if !self.quiet {
                eprintln!("  [phase 3: inserts] {}ms", phase3_start.elapsed().as_millis());
            }
        }

        // ---- Phase 4: LSP edge enrichment (rust-analyzer, JDT LS) ----
        if self.lsp_enabled && !lsp_files.is_empty() {
            let lsp_start = Instant::now();
            if !self.quiet {
                eprintln!(
                    "  [phase 4: LSP enrichment] {} rust files via rust-analyzer...",
                    lsp_files.len()
                );
            }
            match crate::lsp::enrich::enrich_rust_edges(&self.db, &repo, &lsp_files) {
                Ok(n) => {
                    total_edges += n;
                    if !self.quiet {
                        eprintln!(
                            "  [phase 4: LSP enrichment] +{} high-confidence edges in {}ms",
                            n,
                            lsp_start.elapsed().as_millis()
                        );
                    }
                }
                Err(e) => eprintln!("  [phase 4: Rust LSP enrichment failed: {:#}", e),
            }
        }
        if self.lsp_enabled && !lsp_java_files.is_empty() {
            let lsp_start = Instant::now();
            if !self.quiet {
                eprintln!(
                    "  [phase 4: LSP enrichment] {} java files via JDT LS...",
                    lsp_java_files.len()
                );
            }
            match crate::lsp::enrich::enrich_java_edges(&self.db, &repo, &lsp_java_files) {
                Ok(n) => {
                    total_edges += n;
                    if !self.quiet {
                        eprintln!(
                            "  [phase 4: LSP enrichment] +{} high-confidence edges in {}ms",
                            n,
                            lsp_start.elapsed().as_millis()
                        );
                    }
                }
                Err(e) => eprintln!("  [phase 4: Java LSP enrichment failed: {:#}", e),
            }
        }
        if self.lsp_enabled && !lsp_python_files.is_empty() {
            let lsp_start = Instant::now();
            if !self.quiet {
                eprintln!(
                    "  [phase 4: LSP enrichment] {} python files via pyright...",
                    lsp_python_files.len()
                );
            }
            match crate::lsp::enrich::enrich_python_edges(&self.db, &repo, &lsp_python_files) {
                Ok(n) => {
                    total_edges += n;
                    if !self.quiet {
                        eprintln!(
                            "  [phase 4: LSP enrichment] +{} high-confidence edges in {}ms",
                            n,
                            lsp_start.elapsed().as_millis()
                        );
                    }
                }
                Err(e) => eprintln!("  [phase 4: Python LSP enrichment failed: {:#}", e),
            }
        }

        // Remove deleted files
        let mut deleted_files = 0u32;
        if incremental {
            deleted_files = self.cleanup_deleted_files(&repo, &current_files)?;
        }

        let duration_ms = start.elapsed().as_millis();

        Ok(IndexResult {
            indexed_files,
            new_symbols: total_symbols,
            new_edges: total_edges,
            deleted_files,
            duration_ms,
        })
    }

    fn cleanup_deleted_files(&self, repo: &Path, current_files: &[PathBuf]) -> Result<u32> {
        let db_files = self.db.get_all_file_paths()?;

        let current_rel_paths: Vec<String> = current_files
            .iter()
            .filter_map(|f| f.strip_prefix(repo).ok())
            .map(|p| p.to_string_lossy().to_string())
            .collect();

        let mut deleted = 0u32;
        for db_file in db_files {
            if !current_rel_paths.contains(&db_file) {
                self.db.delete_symbols_by_file(&db_file)?;
                self.db.delete_file_hash(&db_file)?;
                deleted += 1;
            }
        }

        Ok(deleted)
    }

    pub fn db(&self) -> &Database {
        &self.db
    }
}
