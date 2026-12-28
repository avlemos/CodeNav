//! Rename with caller fixing (v1).
//!
//! Uses the LSP `textDocument/rename` request, which returns a WorkspaceEdit
//! covering the symbol declaration and all its references (caller fixing).
//! Backends: rust-analyzer (Rust) and JDT LS (Java). By default this is a dry
//! run returning the edits; `apply = true` writes them to disk.
//!
//! Supported symbol kinds: functions/methods and types (struct/class, enum,
//! trait/interface, union, record). Constructors, fields, and params are not
//! rename targets (rename the type instead).

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;
use crate::lsp::enrich::{
    find_java_name_position, find_kw_name_position, find_python_name_position,
    find_rust_name_position,
};
use crate::lsp::jdtls::JdtLs;
use crate::lsp::pyright::Pyright;
use crate::lsp::rust_analyzer::RustAnalyzer;
use crate::lsp::{path_to_uri, uri_to_path, LspClient, Range};
use crate::models::{Symbol, SymbolKind};

const EDIT_LIST_CAP: usize = 200;

#[derive(Debug, Clone, Serialize)]
pub struct RenameEdit {
    pub file: String,         // repo-relative path
    pub line: u32,            // 1-based start line
    pub end_line: u32,        // 1-based end line
    pub start_character: u32, // 0-based UTF-16
    pub end_character: u32,   // 0-based UTF-16
    pub new_text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RenameResult {
    pub symbol_id: String,
    pub fqn: String,
    pub new_name: String,
    pub files_changed: u32,
    pub edit_count: usize,
    pub dry_run: bool,
    /// Capped list of edits; `edit_count` is the full count.
    pub edits: Vec<RenameEdit>,
    pub edits_truncated: bool,
}

// ---------- backend ----------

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

// ---------- finders ----------

type FinderFn = fn(&Symbol, &str) -> Option<(u32, u32)>;

fn rust_finder(symbol: &Symbol, source: &str) -> Option<(u32, u32)> {
    match &symbol.kind {
        SymbolKind::Method => find_rust_name_position(source, symbol),
        SymbolKind::Enum => find_kw_name_position(source, symbol, &["enum"]),
        SymbolKind::Other(s) if s == "struct" => {
            find_kw_name_position(source, symbol, &["struct"])
        }
        SymbolKind::Other(s) if s == "trait" => {
            find_kw_name_position(source, symbol, &["trait"])
        }
        SymbolKind::Other(s) if s == "union" => {
            find_kw_name_position(source, symbol, &["union"])
        }
        _ => None,
    }
}

fn java_finder(symbol: &Symbol, source: &str) -> Option<(u32, u32)> {
    match &symbol.kind {
        SymbolKind::Method => find_java_name_position(source, symbol),
        SymbolKind::Class => find_kw_name_position(source, symbol, &["class"]),
        SymbolKind::Interface => find_kw_name_position(source, symbol, &["interface"]),
        SymbolKind::Enum => find_kw_name_position(source, symbol, &["enum"]),
        SymbolKind::Record => find_kw_name_position(source, symbol, &["record"]),
        _ => None,
    }
}

fn python_finder(symbol: &Symbol, source: &str) -> Option<(u32, u32)> {
    match &symbol.kind {
        SymbolKind::Method | SymbolKind::Constructor | SymbolKind::Class | SymbolKind::Enum => {
            find_python_name_position(source, symbol)
        }
        _ => None,
    }
}

// ---------- workspace edit parsing ----------

#[derive(Debug, Deserialize)]
struct TextEdit {
    range: Range,
    #[serde(rename = "newText")]
    new_text: String,
}

#[derive(Debug, Deserialize)]
struct WorkspaceEdit {
    changes: Option<HashMap<String, Vec<TextEdit>>>,
    #[serde(rename = "documentChanges")]
    document_changes: Option<Vec<serde_json::Value>>,
}

fn to_rename_edit(repo_root: &Path, uri: &str, te: &TextEdit) -> Option<RenameEdit> {
    let path = uri_to_path(uri);
    let rel = Path::new(&path).strip_prefix(repo_root).ok()?;
    Some(RenameEdit {
        file: rel.to_string_lossy().to_string(),
        line: te.range.start.line + 1,
        end_line: te.range.end.line + 1,
        start_character: te.range.start.character,
        end_character: te.range.end.character,
        new_text: te.new_text.clone(),
    })
}

fn parse_workspace_edit(value: &serde_json::Value, repo_root: &Path) -> Result<Vec<RenameEdit>> {
    if value.is_null() {
        anyhow::bail!("LSP rename returned no edits");
    }
    let we: WorkspaceEdit =
        serde_json::from_value(value.clone()).context("Invalid WorkspaceEdit")?;
    let mut edits = Vec::new();
    if let Some(changes) = we.changes {
        for (uri, text_edits) in changes {
            for te in &text_edits {
                if let Some(e) = to_rename_edit(repo_root, &uri, te) {
                    edits.push(e);
                }
            }
        }
    }
    if let Some(dcs) = we.document_changes {
        // Lenient: skip resource operations (create/rename file) and any
        // entry without a textDocument/edit pair.
        for dc in dcs {
            let Some(uri) = dc
                .get("textDocument")
                .and_then(|t| t.get("uri"))
                .and_then(|u| u.as_str())
            else {
                continue;
            };
            // RA/JDT LS use `edits` (array of TextEdit); some servers use
            // `edit` (single TextEdit). Accept both.
            if let Some(list) = dc.get("edits").and_then(|e| e.as_array()) {
                for edit in list {
                    let te: TextEdit = serde_json::from_value(edit.clone())?;
                    if let Some(e) = to_rename_edit(repo_root, uri, &te) {
                        edits.push(e);
                    }
                }
            } else if let Some(edit) = dc.get("edit") {
                let te: TextEdit = serde_json::from_value(edit.clone())?;
                if let Some(e) = to_rename_edit(repo_root, uri, &te) {
                    edits.push(e);
                }
            }
        }
    }
    if edits.is_empty() {
        anyhow::bail!("LSP rename returned no edits");
    }
    Ok(edits)
}

// ---------- applying edits ----------

fn utf16_to_byte(s: &str, units: u32) -> Result<usize> {
    let mut u = 0u32;
    let mut b = 0usize;
    for c in s.chars() {
        if u >= units {
            break;
        }
        u += c.len_utf16() as u32;
        b += c.len_utf8();
    }
    if u != units {
        anyhow::bail!("character offset {} out of range", units);
    }
    Ok(b)
}

/// Convert a 0-based LSP position to a byte offset in content.
fn position_to_byte(content: &str, line0: u32, character: u32) -> Result<usize> {
    let mut line_start = 0usize;
    for (i, line) in content.split_inclusive('\n').enumerate() {
        if i as u32 == line0 {
            let line_text = line.strip_suffix('\n').unwrap_or(line);
            let byte_in_line = utf16_to_byte(line_text, character)?;
            return Ok(line_start + byte_in_line);
        }
        line_start += line.len();
    }
    anyhow::bail!("line {} out of range", line0)
}

fn apply_edits(repo_root: &Path, edits: &[RenameEdit]) -> Result<()> {
    let mut by_file: HashMap<String, Vec<RenameEdit>> = HashMap::new();
    for e in edits {
        by_file.entry(e.file.clone()).or_default().push(e.clone());
    }
    for (rel, mut file_edits) in by_file {
        let path = repo_root.join(&rel);
        let mut content = std::fs::read_to_string(&path)
            .context(format!("Failed to read {} for rename apply", path.display()))?;
        // Descending by position so earlier edits don't shift later offsets.
        file_edits.sort_by(|a, b| (b.line, b.start_character).cmp(&(a.line, a.start_character)));
        for e in file_edits {
            let start = position_to_byte(&content, e.line - 1, e.start_character)?;
            let end = position_to_byte(&content, e.end_line - 1, e.end_character)?;
            content.replace_range(start..end, &e.new_text);
        }
        std::fs::write(&path, content)?;
    }
    Ok(())
}

// ---------- main ----------

pub fn rename_symbol(
    repo_root: &Path,
    symbol: &Symbol,
    new_name: &str,
    apply: bool,
) -> Result<RenameResult> {
    if new_name.is_empty() {
        anyhow::bail!("new_name must not be empty");
    }
    let repo_root = repo_root.canonicalize()?;
    let abs_path = repo_root.join(&symbol.file_path);
    let ext = abs_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_string();
    let content = std::fs::read_to_string(&abs_path)
        .context(format!("Failed to read {}", abs_path.display()))?;
    let uri = path_to_uri(&abs_path);

    let (language_id, finder): (&str, FinderFn) = if ext == "rs" {
        ("rust", rust_finder)
    } else if ext == "java" {
        ("java", java_finder)
    } else if ext == "py" {
        ("python", python_finder)
    } else {
        anyhow::bail!(
            "Rename not supported for language '{}' (file {})",
            ext,
            symbol.file_path
        );
    };

    let mut backend = match ext.as_str() {
        "rs" => Backend::Rust(RustAnalyzer::start(&repo_root)?),
        "java" => Backend::Java(JdtLs::start(&repo_root)?),
        "py" => Backend::Python(Pyright::start(&repo_root)?),
        _ => unreachable!(),
    };

    let client = backend.client();
    client.did_open(&uri, language_id, &content)?;

    let (line, character) = finder(symbol, &content)
        .context("Could not locate symbol name in source (unsupported symbol kind?)")?;

    // Servers load the workspace asynchronously and return errors (or null)
    // while loading. Poll prepareRename until the server is ready instead of
    // relying on a fixed sleep — cold workspaces (e.g. temp copies) can take
    // much longer than warm ones.
    let mut ready = false;
    for _ in 0..15 {
        std::thread::sleep(Duration::from_secs(2));
        if let Ok(v) = client.prepare_rename(&uri, line, character) {
            if !v.is_null() {
                ready = true;
                break;
            }
        }
    }
    if !ready {
        backend.shutdown();
        anyhow::bail!(
            "LSP server did not become ready (prepareRename kept failing) — workspace may have failed to load"
        );
    }

    // Request the workspace edit, retrying transient load errors.
    let mut edit_value = None;
    let mut last_err = String::new();
    for _ in 0..3 {
        match client.rename(&uri, line, character, new_name) {
            Ok(v) => {
                edit_value = Some(v);
                break;
            }
            Err(e) => {
                last_err = e.to_string();
                std::thread::sleep(Duration::from_secs(2));
            }
        }
    }
    let edit_value = match edit_value {
        Some(v) => v,
        None => {
            backend.shutdown();
            anyhow::bail!("rename request failed: {}", last_err);
        }
    };

    let all_edits = parse_workspace_edit(&edit_value, &repo_root)?;
    backend.shutdown();

    let files_changed = all_edits
        .iter()
        .map(|e| e.file.clone())
        .collect::<HashSet<_>>()
        .len() as u32;
    let edit_count = all_edits.len();
    let edits_truncated = all_edits.len() > EDIT_LIST_CAP;

    if apply {
        apply_edits(&repo_root, &all_edits)?;
    }

    let edits = all_edits.into_iter().take(EDIT_LIST_CAP).collect();

    Ok(RenameResult {
        symbol_id: symbol.id.clone(),
        fqn: symbol.fqn.clone(),
        new_name: new_name.to_string(),
        files_changed,
        edit_count,
        dry_run: !apply,
        edits,
        edits_truncated,
    })
}
