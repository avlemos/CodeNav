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
use super::pyright::Pyright;
use super::rust_analyzer::RustAnalyzer;
use super::{path_to_uri, uri_to_path, LspClient, Location};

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

/// Find the 0-based (line, character) of a Python function/class name
/// within its span, by locating `def <name>` or `class <name>` in the
/// symbol's source lines.
pub(crate) fn find_python_name_position(source: &str, symbol: &Symbol) -> Option<(u32, u32)> {
    let name = symbol.fqn.rsplit('.').next()?;
    let start = symbol.start_line.saturating_sub(1) as usize;
    let end = symbol.end_line.saturating_sub(1) as usize;
    for (i, line) in source.lines().enumerate().skip(start).take(end - start + 1) {
        for kw in ["def ", "class "] {
            let Some(kp) = line.find(kw) else {
                continue;
            };
            let after = &line[kp + kw.len()..];
            let Some(name_off) = after.find(name) else {
                continue;
            };
            let after_name = &after[name_off + name.len()..];
            let boundary_ok = after_name
                .chars()
                .next()
                .map(|c| !c.is_alphanumeric() && c != '_')
                .unwrap_or(true);
            if boundary_ok {
                let character = line[..kp + kw.len() + name_off].chars().count() as u32;
                return Some((i as u32, character));
            }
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

/// Universal Java method names for which JDT LS references are prone to
/// name-based fuzzy matches (every class declares them, and unresolved
/// classpaths make JDT LS fall back to name matching — observed ~3% false
/// positive edges on a real multi-module repo). References for these are
/// verified with a definition request; see `definition_matches`.
/// Rust (rust-analyzer) references are declaration-accurate and skip this.
const UNIVERSAL_JAVA_NAMES: &[&str] = &["toString", "equals", "hashCode", "compareTo", "clone"];

/// Pure check: does any definition location point inside the target
/// symbol's own declaration span in its file?
fn definition_hits_symbol(defs: &[Location], target_uri: &str, symbol: &Symbol) -> bool {
    defs.iter().any(|d| {
        d.uri == target_uri
            && d.range.start.line + 1 >= symbol.start_line
            && d.range.start.line + 1 <= symbol.end_line
    })
}

/// Verify that a reference location really resolves to `symbol`: ask for
/// the definition at the reference location and check it lands inside the
/// symbol's own declaration span. Drops fuzzy/name-based false matches.
fn definition_matches(
    client: &mut LspClient,
    language_id: &str,
    loc: &Location,
    symbol: &Symbol,
    repo_root: &Path,
) -> bool {
    let ref_path = uri_to_path(&loc.uri);
    let Ok(content) = std::fs::read_to_string(&ref_path) else {
        return false;
    };
    // The reference file may not be open; open it so the server can
    // compute definitions there.
    let _ = client.did_open(&loc.uri, language_id, &content);
    let defs = match client.definition_with_retry(
        &loc.uri,
        language_id,
        &content,
        loc.range.start.line,
        loc.range.start.character,
    ) {
        Ok(d) => d,
        Err(_) => return false,
    };
    definition_hits_symbol(&defs, &path_to_uri(&repo_root.join(&symbol.file_path)), symbol)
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

fn python_plan(symbol: &Symbol, source: &str) -> Option<(EdgeType, u32, u32)> {
    if !matches!(symbol.kind, SymbolKind::Method | SymbolKind::Constructor) {
        return None;
    }
    let (line, character) = find_python_name_position(source, symbol)?;
    Some((EdgeType::Call, line, character))
}

/// Format a duration in seconds as a compact human-readable string.
fn format_duration(secs: f64) -> String {
    let secs = secs.max(0.0) as u64;
    if secs >= 3600 {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    } else if secs >= 60 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else {
        format!("{}s", secs)
    }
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
    // Poll candidate symbols with includeDeclaration=true: a loaded server
    // always returns at least the declaration location. A single symbol may
    // be unresolvable even when loaded, so try up to 3 candidates (within
    // the same ~30s budget) before warning.
    let mut probe_candidates = 0;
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
            let mut ready = false;
            for _ in 0..5 {
                match client.references_with_declaration(&uri, line, character) {
                    Ok(locs) if !locs.is_empty() => {
                        ready = true;
                        break;
                    }
                    Ok(_) => {}
                    Err(_) => {
                        // "content modified" while loading: re-open with a
                        // bumped version, like references_with_retry does.
                        let _ = client.did_open(&uri, language_id, &content);
                    }
                }
                std::thread::sleep(Duration::from_secs(2));
            }
            if ready {
                break 'probe;
            }
            probe_candidates += 1;
            if probe_candidates >= 3 {
                eprintln!("  [LSP] warning: server did not become ready; enrichment may be incomplete");
                break 'probe;
            }
        }
    }

    let total_files = files.len();
    let loop_start = std::time::Instant::now();
    for (file_idx, (abs_path, rel_path)) in files.iter().enumerate() {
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
                let elapsed = loop_start.elapsed().as_secs_f64();
                let pct = if total_files > 0 {
                    file_idx * 100 / total_files
                } else {
                    0
                };
                // ETA from average time per completed file.
                let eta = if file_idx > 0 {
                    elapsed / file_idx as f64 * total_files as f64 - elapsed
                } else {
                    0.0
                };
                eprintln!(
                    "  [LSP] file {}/{} ({}%) — {} symbols, +{} edges, elapsed {}, ETA {}",
                    file_idx,
                    total_files,
                    pct,
                    processed,
                    new_edges.len(),
                    format_duration(elapsed),
                    format_duration(eta)
                );
            }
            let refs = match client.references_with_retry(&uri, language_id, &content, line, character)
            {
                Ok(r) => r,
                Err(_) => continue, // skip symbols the server can't resolve
            };
            // Universal Java names get definition-verified references to
            // drop JDT LS fuzzy name-matches (see UNIVERSAL_JAVA_NAMES).
            let verify_definition = language_id == "java"
                && UNIVERSAL_JAVA_NAMES.contains(&last_segment(&symbol.fqn));
            for loc in refs {
                if verify_definition
                    && !definition_matches(client, language_id, &loc, symbol, repo_root)
                {
                    continue;
                }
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

/// Enrich Python edges using pyright. Methods and constructors (`__init__`)
/// become call edges; pyright resolves cross-file and inherited references.
pub fn enrich_python_edges(
    db: &Database,
    repo_root: &Path,
    files: &[(PathBuf, String)],
) -> Result<u32> {
    if files.is_empty() {
        return Ok(0);
    }
    let mut pyright = Pyright::start(repo_root)?;
    // Workspace-load waiting is handled by the readiness poll in
    // enrich_with_client (no fixed sleep — cold starts vary).
    let result = enrich_with_client(db, repo_root, files, &mut pyright.client, "python", python_plan);
    let _ = pyright.shutdown();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::{Position, Range};

    fn sym() -> Symbol {
        Symbol {
            id: "com.example.Foo.bar#12345678".to_string(),
            fqn: "com.example.Foo.bar".to_string(),
            kind: SymbolKind::Method,
            file_path: "src/Foo.java".to_string(),
            start_line: 10,
            end_line: 12,
            signature: None,
            javadoc: None,
            javadoc_summary: None,
            parent_id: None,
            package_name: None,
            content_hash: "12345678".to_string(),
        }
    }

    fn loc(uri: &str, line0: u32) -> Location {
        Location {
            uri: uri.to_string(),
            range: Range {
                start: Position {
                    line: line0,
                    character: 0,
                },
                end: Position {
                    line: line0,
                    character: 1,
                },
            },
        }
    }

    #[test]
    fn definition_hits_symbol_accepts_declaration_span() {
        let s = sym();
        let uri = "file:///repo/src/Foo.java";
        // 0-based line 9 = 1-based line 10 = symbol start; line 11 = end.
        assert!(definition_hits_symbol(&vec![loc(uri, 9)], uri, &s));
        assert!(definition_hits_symbol(&vec![loc(uri, 11)], uri, &s));
    }

    #[test]
    fn definition_hits_symbol_rejects_mismatches() {
        let s = sym();
        let uri = "file:///repo/src/Foo.java";
        // Same file but outside the symbol span.
        assert!(!definition_hits_symbol(&vec![loc(uri, 20)], uri, &s));
        // Different file even with an in-range line.
        assert!(!definition_hits_symbol(
            &vec![loc("file:///repo/src/Bar.java", 10)],
            uri,
            &s
        ));
        // No definitions at all.
        assert!(!definition_hits_symbol(&vec![], uri, &s));
    }
}
