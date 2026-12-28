//! Typecheck via LSP diagnostics (v2).
//!
//! Complements codenav_verify (syntax only): after an edit, typecheck
//! reports semantic errors for a whole file (type mismatches, unresolved
//! names, ...). Backends: rust-analyzer (Rust) and JDT LS (Java), using the
//! PUSH diagnostics model (publishDiagnostics notifications), so no pull
//! diagnostics support is required from the server.
//!
//! Flow: start backend → didOpen → readiness gate (references probe, same
//! as enrichment) → collect latest publishDiagnostics snapshot while
//! pumping the message loop.

use anyhow::{Context, Result};
use serde::Serialize;
use std::path::Path;
use std::time::Duration;
use crate::db::Database;
use crate::lsp::enrich::{
    find_java_name_position, find_python_name_position, find_rust_name_position,
};
use crate::lsp::jdtls::JdtLs;
use crate::lsp::pyright::Pyright;
use crate::lsp::rust_analyzer::RustAnalyzer;
use crate::lsp::{path_to_uri, LspClient};
use crate::models::{SymbolKind};

const DIAGNOSTIC_LIST_CAP: usize = 100;

#[derive(Debug, Clone, Serialize)]
pub struct DiagnosticItem {
    pub line: u32,        // 1-based
    pub column: u32,      // 1-based
    pub severity: String, // error | warning | info | hint
    pub message: String,
    pub code: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TypecheckResult {
    pub file: String,
    pub language: String,
    pub error_count: u32,
    pub warning_count: u32,
    pub diagnostic_count: u32,
    /// Capped list; `diagnostic_count` is the full count.
    pub diagnostics: Vec<DiagnosticItem>,
    pub diagnostics_truncated: bool,
}

enum Backend {
    Rust(RustAnalyzer),
    Java(JdtLs),
    Python(Pyright),
}

impl Backend {
    fn client(&mut self) -> &mut LspClient {
        match self {
            Backend::Rust(r) => &mut r.client,
            Backend::Java(j) => &mut j.client,
            Backend::Python(p) => &mut p.client,
        }
    }

    fn shutdown(&mut self) {
        match self {
            Backend::Rust(r) => {
                let _ = r.shutdown();
            }
            Backend::Java(j) => {
                let _ = j.shutdown();
            }
            Backend::Python(p) => {
                let _ = p.shutdown();
            }
        }
    }
}

/// Typecheck one repo-relative file. Starts the matching LSP backend,
/// waits for workspace load, and returns the file's diagnostics.
pub fn typecheck_file(
    repo_root: &Path,
    db: &Database,
    file_rel_path: &str,
) -> Result<TypecheckResult> {
    let repo_root = repo_root.canonicalize()?;
    let abs_path = repo_root.join(file_rel_path);
    let ext = abs_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_string();
    let language_id = match ext.as_str() {
        "rs" => "rust",
        "java" => "java",
        "py" => "python",
        _ => anyhow::bail!(
            "Typecheck not supported for language '{}' (file {}) — supported: rs, java, py",
            ext,
            file_rel_path
        ),
    };
    let content = std::fs::read_to_string(&abs_path)
        .context(format!("Failed to read {}", abs_path.display()))?;
    let uri = path_to_uri(&abs_path);

    let mut backend = match language_id {
        "rust" => Backend::Rust(RustAnalyzer::start(&repo_root)?),
        "java" => Backend::Java(JdtLs::start(&repo_root)?),
        "python" => Backend::Python(Pyright::start(&repo_root)?),
        _ => unreachable!(),
    };

    // didOpen, then readiness gate: while the workspace loads, servers
    // return null for references. Poll with includeDeclaration=true; a
    // loaded server always returns at least the declaration location.
    {
        let client = backend.client();
        client.did_open(&uri, language_id, &content)?;

        let symbols = db.get_symbols_by_file(file_rel_path)?;
        let mut probes: Vec<(u32, u32)> = Vec::new();
        for symbol in &symbols {
            let pos = match language_id {
                "rust" => {
                    if symbol.kind == SymbolKind::Method {
                        find_rust_name_position(&content, symbol)
                    } else {
                        None
                    }
                }
                "java" => {
                    if matches!(symbol.kind, SymbolKind::Method | SymbolKind::Constructor) {
                        find_java_name_position(&content, symbol)
                    } else {
                        None
                    }
                }
                "python" => {
                    if matches!(
                        symbol.kind,
                        SymbolKind::Method
                            | SymbolKind::Constructor
                            | SymbolKind::Class
                            | SymbolKind::Enum
                    ) {
                        find_python_name_position(&content, symbol)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(p) = pos {
                probes.push(p);
                if probes.len() >= 3 {
                    break;
                }
            }
        }

        // Try up to 3 candidate symbols (a single symbol may be
        // unresolvable even when the server is loaded).
        let mut ready = probes.is_empty();
        for (line, character) in &probes {
            if ready {
                break;
            }
            for _ in 0..5 {
                match client.references_with_declaration(&uri, *line, *character) {
                    Ok(locs) if !locs.is_empty() => {
                        ready = true;
                        break;
                    }
                    Ok(_) => {}
                    Err(_) => {
                        let _ = client.did_open(&uri, language_id, &content);
                    }
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        }
        if !ready {
            // Still try collecting diagnostics — the server may be loaded
            // and just unable to resolve the probe symbols.
            eprintln!("  [LSP] warning: readiness probe failed; collecting diagnostics anyway");
        }
    }

    // Collect the latest push diagnostics snapshot (~3s of pumping lets
    // late snapshots arrive after didOpen).
    let items = backend.client().collect_diagnostics(&uri, 6)?;
    backend.shutdown();

    let mut diagnostics = Vec::new();
    let mut error_count = 0u32;
    let mut warning_count = 0u32;
    for item in &items {
        let severity_num = item.get("severity").and_then(|s| s.as_u64()).unwrap_or(1);
        let severity = match severity_num {
            1 => "error",
            2 => "warning",
            3 => "info",
            _ => "hint",
        };
        if severity_num == 1 {
            error_count += 1;
        }
        if severity_num == 2 {
            warning_count += 1;
        }
        let start = item.get("range").and_then(|r| r.get("start"));
        let line = start
            .and_then(|s| s.get("line"))
            .and_then(|l| l.as_u64())
            .unwrap_or(0) as u32
            + 1;
        let column = start
            .and_then(|s| s.get("character"))
            .and_then(|c| c.as_u64())
            .unwrap_or(0) as u32
            + 1;
        let message = item
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("")
            .to_string();
        let code = item.get("code").map(|c| match c.as_str() {
            Some(s) => s.to_string(),
            None => c.to_string(),
        });
        diagnostics.push(DiagnosticItem {
            line,
            column,
            severity: severity.to_string(),
            message,
            code,
        });
    }

    let diagnostic_count = diagnostics.len() as u32;
    let diagnostics_truncated = diagnostics.len() > DIAGNOSTIC_LIST_CAP;
    diagnostics.truncate(DIAGNOSTIC_LIST_CAP);

    Ok(TypecheckResult {
        file: file_rel_path.to_string(),
        language: language_id.to_string(),
        error_count,
        warning_count,
        diagnostic_count,
        diagnostics,
        diagnostics_truncated,
    })
}
