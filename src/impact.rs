//! Impact analysis: "if I change symbol X, what else is affected?"
//!
//! Combines a reverse call/new closure (BFS over resolved edges), inheritance
//! awareness (subclasses and overriding methods), and test mapping. Reverse
//! lookups match LSP-resolved edges by target ID or FQN; without LSP
//! enrichment most tree-sitter call edges are unresolved and won't match, so
//! impact is most meaningful on indexes built with `--lsp`.

use anyhow::Result;
use serde::Serialize;
use std::collections::{HashSet, VecDeque};
use crate::db::Database;
use crate::models::{Symbol, SymbolKind};

const SYMBOL_LIST_CAP: usize = 100;
const DEFAULT_MAX_DEPTH: u32 = 5;

#[derive(Debug, Clone, Serialize)]
pub struct ImpactSymbol {
    pub id: String,
    pub fqn: String,
    pub kind: String,
    pub file: String,
    pub depth: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImpactResult {
    pub changed_id: String,
    pub changed_fqn: String,
    pub direct_callers: u32,
    pub total_affected: u32,
    pub affected_files: u32,
    pub files: Vec<String>,
    pub inheritance_affected: Vec<String>,
    pub tests_affected: u32,
    /// Capped list of affected symbols; `total_affected` is the full count.
    pub symbols: Vec<ImpactSymbol>,
    pub symbols_truncated: bool,
}

fn last_segment(fqn: &str) -> &str {
    fqn.rsplit(['.', ':']).next().unwrap_or(fqn)
}

fn is_type_kind(kind: &SymbolKind) -> bool {
    match kind {
        SymbolKind::Class | SymbolKind::Interface | SymbolKind::Enum | SymbolKind::Record => true,
        SymbolKind::Other(s) => matches!(s.as_str(), "struct" | "trait" | "union"),
        _ => false,
    }
}

/// Heuristic test-file detection (path-based; Rust inline `#[cfg(test)]`
/// modules in non-test files are not detected).
fn is_test_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    path.contains("/test/")
        || path.contains("/tests/")
        || name.ends_with("test.java")
        || name.ends_with("tests.java")
        || name.ends_with("_test.rs")
        || name.ends_with("tests.rs")
        || name.starts_with("test")
}

pub fn compute_impact(
    db: &Database,
    symbol: &Symbol,
    max_depth: Option<u32>,
) -> Result<ImpactResult> {
    let max_depth = max_depth.unwrap_or(DEFAULT_MAX_DEPTH);

    // ---- Reverse call/new closure (BFS) ----
    let mut affected: Vec<ImpactSymbol> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<(String, String, u32)> = VecDeque::new();
    seen.insert(symbol.id.clone());
    queue.push_back((symbol.id.clone(), symbol.fqn.clone(), 0u32));
    let mut direct_callers = 0u32;

    while let Some((id, fqn, depth)) = queue.pop_front() {
        if depth >= max_depth {
            continue;
        }
        for edge in db.get_call_edges_to(&id, &fqn)? {
            if edge.source_id.is_empty() || seen.contains(&edge.source_id) {
                continue;
            }
            let Some(caller) = db.get_symbol_by_id(&edge.source_id)? else {
                continue;
            };
            seen.insert(caller.id.clone());
            if depth == 0 {
                direct_callers += 1;
            }
            let next_depth = depth + 1;
            affected.push(ImpactSymbol {
                id: caller.id.clone(),
                fqn: caller.fqn.clone(),
                kind: caller.kind.as_str().to_string(),
                file: caller.file_path.clone(),
                depth: next_depth,
            });
            queue.push_back((caller.id.clone(), caller.fqn.clone(), next_depth));
        }
    }

    // ---- Inheritance awareness ----
    // If the changed symbol is a type, its subclasses are affected. If it's a
    // method, the parent type's subclasses and their same-named overrides are
    // affected. Tree-sitter inheritance edges use simple names, so match both
    // full FQN and simple name (best effort).
    let mut inheritance_affected: Vec<String> = Vec::new();
    let type_context = if is_type_kind(&symbol.kind) {
        Some(symbol.clone())
    } else if matches!(symbol.kind, SymbolKind::Method | SymbolKind::Constructor) {
        symbol
            .parent_id
            .as_ref()
            .and_then(|pid| db.get_symbol_by_id(pid).ok().flatten())
            .filter(|p| is_type_kind(&p.kind))
    } else {
        None
    };

    if let Some(ty) = type_context {
        let simple_name = last_segment(&ty.fqn).to_string();
        for edge in db.get_inheritance_edges_to(&ty.fqn, &simple_name)? {
            let Some(sub) = db.get_symbol_by_id(&edge.source_id)? else {
                continue;
            };
            inheritance_affected.push(sub.fqn.clone());
            if !is_type_kind(&symbol.kind) {
                // Changed method: include same-named overrides in subclass.
                let method_name = last_segment(&symbol.fqn);
                for child in db.get_children(&sub.id)? {
                    if child.kind == SymbolKind::Method
                        && last_segment(&child.fqn) == method_name
                    {
                        inheritance_affected.push(child.fqn.clone());
                    }
                }
            }
        }
    }
    inheritance_affected.sort();
    inheritance_affected.dedup();

    // ---- Aggregation ----
    let tests_affected = affected.iter().filter(|s| is_test_file(&s.file)).count() as u32;
    let files: HashSet<String> = affected.iter().map(|s| s.file.clone()).collect();
    let mut files: Vec<String> = files.into_iter().collect();
    files.sort();
    let total_affected = affected.len() as u32 + inheritance_affected.len() as u32;
    let symbols_truncated = affected.len() > SYMBOL_LIST_CAP;
    let symbols: Vec<ImpactSymbol> = affected.into_iter().take(SYMBOL_LIST_CAP).collect();

    Ok(ImpactResult {
        changed_id: symbol.id.clone(),
        changed_fqn: symbol.fqn.clone(),
        direct_callers,
        total_affected,
        affected_files: files.len() as u32,
        files,
        inheritance_affected,
        tests_affected,
        symbols,
        symbols_truncated,
    })
}
