//! codenav_edit operations (v2): AST-level edits at the symbol level.
//!
//! Ops: `replace_body`, `insert_method`, `delete_method`. `rename` is handled
//! by the MCP layer via codenav_rename (LSP caller fixing).
//!
//! Every op computes the resulting file content in memory and validates it
//! with a whole-file parse (`verify_file`); the file is only written when the
//! result is syntactically valid. Dry run by default (`apply = false`).
//!
//! `delete_method` additionally reports affected callers via impact analysis;
//! call sites are NEVER modified automatically — the agent decides.

use anyhow::{Context, Result};
use serde::Serialize;
use std::path::Path;
use crate::db::Database;
use crate::impact::{compute_impact, ImpactResult};
use crate::models::{Symbol, SymbolKind, VerificationError};
use crate::parser::ParserRegistry;

#[derive(Debug, Clone, Serialize)]
pub struct EditResult {
    pub op: String,
    pub symbol_id: String,
    pub fqn: String,
    pub file: String,
    pub dry_run: bool,
    pub applied: bool,
    /// Whole-file parse check of the proposed result.
    pub valid: bool,
    pub errors: Vec<VerificationError>,
    /// Affected callers for delete_method (impact of the symbol before
    /// deletion). Call sites are not modified.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callers: Option<ImpactResult>,
}

fn is_type_kind(kind: &SymbolKind) -> bool {
    match kind {
        SymbolKind::Class | SymbolKind::Interface | SymbolKind::Enum | SymbolKind::Record => true,
        SymbolKind::Other(s) => matches!(s.as_str(), "struct" | "trait" | "union"),
        _ => false,
    }
}

/// Remove the byte range [start, end) expanded to whole lines. Refuses when
/// code shares either boundary line (unsafe to delete blindly).
fn delete_span(content: &str, start: usize, end: usize) -> Result<String> {
    let line_start = content[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    if !content[line_start..start].trim().is_empty() {
        anyhow::bail!("Unsafe delete: declaration starts mid-line");
    }
    let after = &content[end..];
    let delete_end = match after.find('\n') {
        Some(idx) => {
            if !after[..idx].trim().is_empty() {
                anyhow::bail!("Unsafe delete: code shares the declaration's last line");
            }
            end + idx + 1
        }
        None => {
            if !after.trim().is_empty() {
                anyhow::bail!("Unsafe delete: code shares the declaration's last line");
            }
            content.len()
        }
    };
    Ok(format!("{}{}", &content[..line_start], &content[delete_end..]))
}

/// Apply one edit op to the symbol's file. Returns the parse-check result;
/// writes to disk only when `apply` is true AND the result is valid.
pub fn edit_symbol(
    repo_root: &Path,
    registry: &ParserRegistry,
    db: &Database,
    symbol: &Symbol,
    op: &str,
    new_body: Option<&str>,
    source: Option<&str>,
    apply: bool,
) -> Result<EditResult> {
    let ext = Path::new(&symbol.file_path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    let parser = registry.create(ext)?;

    let path = repo_root.join(&symbol.file_path);
    let content = std::fs::read_to_string(&path)
        .context(format!("Failed to read {}", path.display()))?;

    let spans = parser
        .edit_spans(&content, symbol)?
        .context("Edit not supported for this symbol kind or language")?;

    let mut callers = None;
    let new_content = match op {
        "replace_body" => {
            if !matches!(symbol.kind, SymbolKind::Method | SymbolKind::Constructor) {
                anyhow::bail!("replace_body requires a method/constructor symbol");
            }
            let body = spans
                .body
                .context("Symbol has no body (abstract or interface method?)")?;
            let new_body = new_body.context("replace_body requires new_body")?;
            // new_body replaces the whole body node, braces included.
            let mut s = String::with_capacity(content.len() + new_body.len());
            s.push_str(&content[..body.start]);
            s.push_str(new_body);
            s.push_str(&content[body.end..]);
            s
        }
        "insert_method" => {
            if !is_type_kind(&symbol.kind) {
                anyhow::bail!(
                    "insert_method requires a type symbol (class/interface/struct/trait/...)"
                );
            }
            let offset = spans
                .type_insert
                .context("Type has no insertable body (e.g. unit/tuple struct)")?;
            let source = source.context("insert_method requires source")?;
            // Python insertion points can sit mid-line (end of the class
            // body block), so prefix a newline when the offset doesn't
            // follow one. Java/Rust offsets are line starts (no-op guard).
            let mut insertion = String::new();
            if offset > 0 && !content[..offset].ends_with('\n') {
                insertion.push('\n');
            }
            insertion.push_str(source.trim_end());
            insertion.push('\n');
            let mut s = String::with_capacity(content.len() + insertion.len());
            s.push_str(&content[..offset]);
            s.push_str(&insertion);
            s.push_str(&content[offset..]);
            s
        }
        "delete_method" => {
            if !matches!(symbol.kind, SymbolKind::Method | SymbolKind::Constructor) {
                anyhow::bail!("delete_method requires a method/constructor symbol");
            }
            // Report callers BEFORE deletion; call sites stay untouched.
            callers = Some(compute_impact(db, symbol, None)?);
            delete_span(&content, spans.full.start, spans.full.end)?
        }
        _ => anyhow::bail!(
            "Unknown op '{}' (expected replace_body, insert_method, delete_method, or rename)",
            op
        ),
    };

    let errors = parser.verify_file(&new_content)?;
    let valid = errors.is_empty();

    let mut applied = false;
    if valid && apply {
        std::fs::write(&path, &new_content)
            .context(format!("Failed to write {}", path.display()))?;
        applied = true;
    }

    Ok(EditResult {
        op: op.to_string(),
        symbol_id: symbol.id.clone(),
        fqn: symbol.fqn.clone(),
        file: symbol.file_path.clone(),
        dry_run: !apply,
        applied,
        valid,
        errors,
        callers,
    })
}
