//! LSP-based edge enrichment.
//!
//! Runs at index time behind the `--lsp` flag: for each changed source file,
//! asks the language server for the references of callable symbols and stores
//! high-confidence edges, resolving both endpoints to symbol IDs where
//! possible. Backends: rust-analyzer (Rust) and JDT LS (Java).

use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;
use crate::db::Database;
use crate::models::{Confidence, Edge, EdgeType, Symbol, SymbolKind};
use super::jdtls::JdtLs;
use super::rust_analyzer::RustAnalyzer;
use super::{path_to_uri, uri_to_path, LspClient};

/// Last `.`/`::`-separated segment of an FQN (the bare symbol name).
pub(crate) fn last_segment(fqn: &str) -> &str {
    fqn.rsplit(['.', ':']).next().unwrap_or(fqn)
}

/// Find the 0-based (line, character) of a Rust function's name within its
/// span, by locating `fn <name>` in the symbol's source lines.
pub(crate) fn find_rust_name_position(source: &str, symbol: &Symbol) -> Option<(u32, u32)> {
    let name = symbol.fqn.rsplit("::").next()?;
    let start = symbol.start_line.saturating_sub(1) as usize;
    let end = symbol.end_line.saturating_sub(1) as usize;
    for (i, line) in source.lines().enumerate().skip(start).take(end - start + 1) {
        if let Some(fn_pos) = line.find("fn ") {
            let after = &line[fn_pos + 3..];
            if let Some(name_off) = after.find(name) {
                let after_name = &after[name_off + name.len()..];
                let boundary_ok = after_name
                    .chars()
                    .next()
                    .map(|c| !c.is_alphanumeric() && c != '_')
                    .unwrap_or(true);
                if boundary_ok {
                    let character = line[..fn_pos + 3 + name_off].chars().count() as u32;
                    return Some((i as u32, character));
                }
            }
        }
    }
    None
}

/// Find the 0-based (line, character) of a Java method/constructor name
/// within its span: the first `<name>(` occurrence with identifier
/// boundaries.
pub(crate) fn find_java_name_position(source: &str, symbol: &Symbol) -> Option<(u32, u32)> {
    let name = symbol.fqn.rsplit('.').next()?;
    let start = symbol.start_line.saturating_sub(1) as usize;
    let end = symbol.end_line.saturating_sub(1) as usize;
    for (i, line) in source.lines().enumerate().skip(start).take(end - start + 1) {
        let mut search_start = 0;
        while search_start < line.len() {
            let Some(off) = line[search_start..].find(name) else {
                break;
            };
            let abs = search_start + off;
            let before_ok = line[..abs]
                .chars()
                .last()
                .map(|c| !c.is_alphanumeric() && c != '_' && c != '$')
                .unwrap_or(true);
            let after_ok = line[abs + name.len()..].trim_start().starts_with('(');
            if before_ok && after_ok {
                let character = line[..abs].chars().count() as u32;
                return Some((i as u32, character));
            }
            search_start = abs + name.len();
        }
    }
    None
}

/// Find the 0-based (line, character) of a type's name within its span by
/// locating `<keyword> <name>` (e.g. `struct Point`, `class User`) in the
/// symbol's source lines. Used by rename for type declarations.
pub(crate) fn find_kw_name_position(
    source: &str,
    symbol: &Symbol,
    keywords: &[&str],
) -> Option<(u32, u32)> {
    let name = last_segment(&symbol.fqn);
    let start = symbol.start_line.saturating_sub(1) as usize;
    let end = symbol.end_line.saturating_sub(1) as usize;
    for (i, line) in source.lines().enumerate().skip(start).take(end - start + 1) {
        for kw in keywords {
            let pat = format!("{} ", kw);
            let Some(kp) = line.find(&pat) else {
                continue;
            };
            let before_ok = line[..kp]
                .chars()
                .last()
                .map(|c| !c.is_alphanumeric() && c != '_' && c != '$')
                .unwrap_or(true);
            if !before_ok {
                continue;
            }
            let after = &line[kp + pat.len()..];
            if !after.starts_with(name) {
                continue;
            }
            let after_name = &after[name.len()..];
            let boundary_ok = after_name
                .chars()
                .next()
                .map(|c| !c.is_alphanumeric() && c != '_' && c != '$')
                .unwrap_or(true);
            if boundary_ok {
                let character = line[..kp + pat.len()].chars().count() as u32;
                return Some((i as u32, character));
            }
        }
    }
    None
}

/// Per-symbol plan: edge type + 0-based name position, or None to skip.
type PlanFn = fn(&Symbol, &str) -> Option<(EdgeType, u32, u32)>;

fn rust_plan(symbol: &Symbol, source: &str) -> Option<(EdgeType, u32, u32)> {
    if symbol.kind != SymbolKind::Method {
        return None;
    }
    let (line, character) = find_rust_name_position(source, symbol)?;
    Some((EdgeType::Call, line, character))
}

fn java_plan(symbol: &Symbol, source: &str) -> Option<(EdgeType, u32, u32)> {
    let edge_type = match symbol.kind {
        SymbolKind::Method => EdgeType::Call,
        SymbolKind::Constructor => EdgeType::New,
        _ => return None,
    };
    let (line, character) = find_java_name_position(source, symbol)?;
    Some((edge_type, line, character))
}

/// Shared enrichment loop: for each file, didOpen once, then for every
/// planned symbol ask the language server for references and turn them into
/// high-confidence edges.
fn enrich_with_client(
    db: &Database,
    repo_root: &Path,
    files: &[(PathBuf, String)],
    client: &mut LspClient,
    language_id: &str,
    plan: PlanFn,
) -> Result<u32> {
    let mut new_edges: Vec<Edge> = Vec::new();
    let mut seen: HashSet<(String, String, String, u32)> = HashSet::new();
    let mut symbol_cache: HashMap<String, Vec<Symbol>> = HashMap::new();
    let mut processed = 0u32;
    let mut opened: HashSet<String> = HashSet::new();

    // Readiness gate: servers load the workspace asynchronously and return
    // null for references while loading — which silently yields zero edges.
    // Poll the first planned symbol with includeDeclaration=true: a loaded
    // server always returns at least the declaration location.
    'probe: for (abs_path, rel_path) in files {
        let Ok(content) = std::fs::read_to_string(abs_path) else {
            continue;
        };
        let uri = path_to_uri(abs_path);
        let symbols = db.get_symbols_by_file(rel_path)?;
        for symbol in &symbols {
            let Some((_, line, character)) = plan(symbol, &content) else {
                continue;
            };
            client.did_open(&uri, language_id, &content)?;
            opened.insert(uri.clone());
            for _ in 0..15 {
                match client.references_with_declaration(&uri, line, character) {
                    Ok(locs) if !locs.is_empty() => break 'probe,
                    Ok(_) => {}
                    Err(_) => {
                        // "content modified" while loading: re-open with a
                        // bumped version, like references_with_retry does.
                        let _ = client.did_open(&uri, language_id, &content);
                    }
                }
                std::thread::sleep(Duration::from_secs(2));
            }
            eprintln!("  [LSP] warning: server did not become ready; enrichment may be incomplete");
            break 'probe;
        }
    }

    for (abs_path, rel_path) in files {
        let content = match std::fs::read_to_string(abs_path) {
            Ok(c) => c,
            Err(_) => continue,
        };
        let uri = path_to_uri(abs_path);
        let symbols = db.get_symbols_by_file(rel_path)?;
        if !opened.contains(&uri) {
            client.did_open(&uri, language_id, &content)?;
        }

        for symbol in &symbols {
            let Some((edge_type, line, character)) = plan(symbol, &content) else {
                continue;
            };
            processed += 1;
            if processed % 200 == 0 {
                eprintln!(
                    "  [LSP] {} symbols processed, +{} edges so far",
                    processed,
                    new_edges.len()
                );
            }
            let refs = match client.references_with_retry(&uri, language_id, &content, line, character)
            {
                Ok(r) => r,
                Err(_) => continue, // skip symbols the server can't resolve
            };
            for loc in refs {
                let ref_path = uri_to_path(&loc.uri);
                let Ok(ref_rel_path) = Path::new(&ref_path).strip_prefix(repo_root) else {
                    continue;
                };
                let ref_rel = ref_rel_path.to_string_lossy().to_string();
                let ref_line1 = loc.range.start.line + 1; // 1-based
                let file_symbols = symbol_cache
                    .entry(ref_rel.clone())
                    .or_insert_with(|| db.get_symbols_by_file(&ref_rel).unwrap_or_default());
                // Innermost symbol spanning the reference line is the caller.
                let container = file_symbols
                    .iter()
                    .filter(|s| s.start_line <= ref_line1 && ref_line1 <= s.end_line)
                    .min_by_key(|s| s.end_line - s.start_line);
                let source_id = container.map(|s| s.id.clone()).unwrap_or_default();
                let key = (
                    source_id.clone(),
                    symbol.fqn.clone(),
                    ref_rel.clone(),
                    loc.range.start.line,
                );
                if !seen.insert(key) {
                    continue;
                }
                new_edges.push(Edge {
                    source_id,
                    target_id: Some(symbol.id.clone()),
                    target_fqn: symbol.fqn.clone(),
                    edge_type: edge_type.clone(),
                    confidence: Confidence::High,
                    file_path: ref_rel,
                    line_number: ref_line1,
                });
            }
        }
    }
    let count = new_edges.len() as u32;
    db.insert_edges_batch(&new_edges)?;
    Ok(count)
}

/// Enrich Rust edges using rust-analyzer. `files` are (absolute path,
/// repo-relative path) pairs that were (re)indexed.
pub fn enrich_rust_edges(
    db: &Database,
    repo_root: &Path,
    files: &[(PathBuf, String)],
) -> Result<u32> {
    if files.is_empty() {
        return Ok(0);
    }
    let mut ra = RustAnalyzer::start(repo_root)?;
    // Workspace-load waiting is handled by the readiness poll in
    // enrich_with_client (no fixed sleep — cold starts vary).
    let result = enrich_with_client(db, repo_root, files, &mut ra.client, "rust", rust_plan);
    let _ = ra.shutdown();
    result
}

/// Enrich Java edges using JDT LS. Methods become `call` edges,
/// constructors become `new` edges. `files` are (absolute path,
/// repo-relative path) pairs that were (re)indexed.
pub fn enrich_java_edges(
    db: &Database,
    repo_root: &Path,
    files: &[(PathBuf, String)],
) -> Result<u32> {
    if files.is_empty() {
        return Ok(0);
    }
    let mut jdtls = JdtLs::start(repo_root)?;
    // Workspace-load waiting is handled by the readiness poll in
    // enrich_with_client (no fixed sleep — cold starts vary).
    let result = enrich_with_client(db, repo_root, files, &mut jdtls.client, "java", java_plan);
    let _ = jdtls.shutdown();
    result
}
