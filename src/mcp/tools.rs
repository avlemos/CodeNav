use serde_json::json;
use crate::indexer::Indexer;
use crate::models::{SymbolCard, Outline, MemberInfo, ExpandedSpan, Dependency};

pub struct McpTools {
    indexer: Indexer,
    repo_root: String,
}

/// Type-like symbol kinds eligible as an outline root. Includes
/// language-specific kinds (Rust struct/trait/union) via Other.
fn is_type_kind(kind: &crate::models::SymbolKind) -> bool {
    use crate::models::SymbolKind;
    match kind {
        SymbolKind::Class | SymbolKind::Interface | SymbolKind::Enum | SymbolKind::Record => true,
        SymbolKind::Other(s) => matches!(s.as_str(), "struct" | "trait" | "union"),
        _ => false,
    }
}

impl McpTools {
    pub fn new(indexer: Indexer, repo_root: String) -> Self {
        McpTools { indexer, repo_root }
    }

    /// codenav_index — index a repo path
    pub fn index(&mut self, repo_path: Option<String>, incremental: Option<bool>) -> serde_json::Value {
        let path = repo_path.unwrap_or_else(|| self.repo_root.clone());
        let incr = incremental.unwrap_or(true);
        
        match self.indexer.index_repo(&path, incr) {
            Ok(result) => json!({
                "indexed_files": result.indexed_files,
                "new_symbols": result.new_symbols,
                "new_edges": result.new_edges,
                "duration_ms": result.duration_ms,
            }),
            Err(e) => json!({
                "error": e.to_string(),
            }),
        }
    }

    /// codenav_search — search symbols
    pub fn search(&self, query: String, kind: Option<String>, package: Option<String>, limit: Option<u32>) -> serde_json::Value {
        let limit = limit.unwrap_or(20);
        
        match self.indexer.db().search_symbols(&query, kind.as_deref(), package.as_deref(), limit) {
            Ok(symbols) => {
                let mut results = Vec::new();
                for symbol in symbols {
                    let call_count = self.indexer.db().count_callers(&symbol.fqn).unwrap_or(0);
                    results.push(SymbolCard {
                        id: symbol.id,
                        fqn: symbol.fqn,
                        kind: symbol.kind.as_str().to_string(),
                        file: symbol.file_path,
                        start_line: symbol.start_line,
                        end_line: symbol.end_line,
                        signature: symbol.signature,
                        javadoc_summary: symbol.javadoc_summary,
                        call_count,
                    });
                }
                json!({ "results": results })
            }
            Err(e) => json!({ "error": e.to_string() }),
        }
    }

    /// codenav_outline — get class/interface outline
    /// Normalize a user-supplied path for DB lookups: absolute paths under
    /// the repo root are stripped to repo-relative form (the DB stores
    /// relative file_path values). Canonicalization handles macOS /tmp
    /// symlinks (/tmp -> /private/tmp). Other inputs pass through unchanged.
    fn normalize_path(&self, path: &str) -> String {
        let p = std::path::Path::new(path);
        if p.is_absolute() {
            let repo = std::path::Path::new(&self.repo_root);
            if let Ok(rel) = p.strip_prefix(repo) {
                return rel.to_string_lossy().to_string();
            }
            if let Ok(repo_canon) = repo.canonicalize() {
                if let Ok(rel) = p.strip_prefix(repo_canon) {
                    return rel.to_string_lossy().to_string();
                }
            }
        }
        path.to_string()
    }

    pub fn outline(&self, path: String) -> serde_json::Value {
        let path = self.normalize_path(&path);
        // Exact FQN match takes priority over fuzzy search, which can return
        // a different symbol sharing the prefix (e.g. User vs UserRepository)
        // depending on row order.
        let exact = self.indexer.db().get_symbol_by_fqn(&path).ok().flatten();
        // Try to find symbol by FQN or file path
        let symbols = match exact {
            Some(s) => vec![s],
            None => match self.indexer.db().search_symbols(&path, None, None, 1) {
                Ok(s) => s,
                Err(e) => return json!({ "error": e.to_string() }),
            },
        };
        
        if symbols.is_empty() {
            // Try by file path
            let file_symbols = match self.indexer.db().get_symbols_by_file(&path) {
                Ok(s) => s,
                Err(e) => return json!({ "error": e.to_string() }),
            };
            if file_symbols.is_empty() {
                // Three-way distinction so agents know the correct remedy:
                // file missing on disk vs. not indexed vs. no symbols.
                let indexed = self
                    .indexer
                    .db()
                    .get_file_hash(&path)
                    .ok()
                    .flatten()
                    .is_some();
                let exists = std::path::Path::new(&self.repo_root).join(&path).exists();
                let msg = if !exists {
                    format!("File does not exist on disk: {}", path)
                } else if !indexed {
                    format!("File not indexed: {} — run `codenav index` to refresh the index", path)
                } else {
                    format!("File indexed but contains no symbols: {}", path)
                };
                return json!({ "error": msg });
            }
            // Find the top-level type in this file (Java class/interface,
            // Rust struct/enum/trait/union, Python class, ...).
            let top_level = file_symbols.iter()
                .find(|s| s.parent_id.is_none() && is_type_kind(&s.kind))
                .or_else(|| file_symbols.first());
            return self.build_outline(top_level.unwrap());
        }
        
        self.build_outline(&symbols[0])
    }

    fn build_outline(&self, symbol: &crate::models::Symbol) -> serde_json::Value {
        let mut children = match self.indexer.db().get_children(&symbol.id) {
            Ok(c) => c,
            Err(e) => return json!({ "error": e.to_string() }),
        };
        // Include members whose FQN is nested under this type but whose
        // parent_id is not set — e.g. Rust impl-block methods (impl items
        // create no symbol of their own).
        let prefix_colon = format!("{}::", symbol.fqn);
        let prefix_dot = format!("{}.", symbol.fqn);
        if let Ok(file_symbols) = self.indexer.db().get_symbols_by_file(&symbol.file_path) {
            for s in file_symbols {
                if s.parent_id.is_none()
                    && s.id != symbol.id
                    && (s.fqn.starts_with(&prefix_colon) || s.fqn.starts_with(&prefix_dot))
                    && !children.iter().any(|c| c.id == s.id)
                {
                    children.push(s);
                }
            }
        }
        
        let imports = self.indexer.db().get_imports(&symbol.file_path).unwrap_or_default();
        let superclass = self.indexer.db().get_extends(&symbol.id).ok().flatten();
        let interfaces = self.indexer.db().get_implements(&symbol.id).unwrap_or_default();
        
        let members: Vec<MemberInfo> = children
            .iter()
            .map(|c| MemberInfo {
                id: c.id.clone(),
                kind: c.kind.as_str().to_string(),
                name: c.fqn.rsplit(['.', ':']).next().unwrap_or(&c.fqn).to_string(),
                signature: c.signature.clone(),
                line_count: c.end_line - c.start_line + 1,
            })
            .collect();
        
        let outline = Outline {
            fqn: symbol.fqn.clone(),
            kind: symbol.kind.as_str().to_string(),
            file: symbol.file_path.clone(),
            imports,
            superclass,
            interfaces,
            members,
        };
        
        json!(outline)
    }

    /// codenav_expand — get full source spans
    pub fn expand(&self, ids: Vec<String>) -> serde_json::Value {
        let mut results = Vec::new();
        
        for id in ids {
            // resolve_symbol handles both exact IDs and FQN fallback (for
            // stale content-hash IDs whose symbol still exists).
            let symbol = match self.resolve_symbol(&id) {
                Ok(s) => s,
                Err(e) => return e,
            };
            // Read the source file
            let full_path = std::path::Path::new(&self.repo_root).join(&symbol.file_path);
            match std::fs::read_to_string(&full_path) {
                Ok(content) => {
                    let lines: Vec<&str> = content.lines().collect();
                    let start_idx = (symbol.start_line - 1) as usize;
                    let end_idx = (symbol.end_line - 1) as usize;
                    let source_text = lines
                        .get(start_idx..=end_idx)
                        .map(|l| l.join("\n"))
                        .unwrap_or_default();

                    results.push(ExpandedSpan {
                        id: symbol.id,
                        fqn: symbol.fqn,
                        file: symbol.file_path,
                        start_line: symbol.start_line,
                        end_line: symbol.end_line,
                        source: source_text,
                    });
                }
                Err(e) => {
                    return json!({ "error": format!("Failed to read file: {}", e) });
                }
            }
        }
        
        json!({ "results": results })
    }

    /// codenav_deps — transitive dependency closure
    pub fn deps(&self, id: String, direction: String, max_depth: Option<u32>) -> serde_json::Value {
        let max_depth = max_depth.unwrap_or(3);
        
        // First, find the symbol
        let symbol = match self.indexer.db().get_symbol_by_id(&id) {
            Ok(Some(s)) => s,
            Ok(None) => {
                // Try by FQN
                let symbols = self.indexer.db().search_symbols(id.split('#').next().unwrap_or(&id), None, None, 1).unwrap_or_default();
                if symbols.is_empty() {
                    return json!({ "error": format!("Symbol not found: {}", id) });
                }
                symbols[0].clone()
            }
            Err(e) => return json!({ "error": e.to_string() }),
        };
        
        let mut results = Vec::new();
        let mut visited = std::collections::HashSet::new();
        
        match direction.as_str() {
            "callers" => {
                self.collect_callers(&symbol.fqn, 0, max_depth, &mut visited, &mut results);
            }
            "callees" => {
                self.collect_callees(&symbol.id, 0, max_depth, &mut visited, &mut results);
            }
            "imports" => {
                let imports = self.indexer.db().get_imports(&symbol.file_path).unwrap_or_default();
                for imp in imports.iter() {
                    if let Ok(symbols) = self.indexer.db().search_symbols(imp, None, None, 1) {
                        if let Some(s) = symbols.first() {
                            results.push(Dependency {
                                id: s.id.clone(),
                                fqn: s.fqn.clone(),
                                kind: s.kind.as_str().to_string(),
                                depth: 1,
                                edge_type: "import".to_string(),
                            });
                        }
                    }
                }
            }
            "imported_by" => {
                // Find all files that import this symbol's package
                let package = symbol.package_name.clone().unwrap_or_default();
                // This is complex; for v0, return empty
                let _ = package;
            }
            _ => {
                return json!({ "error": format!("Unknown direction: {}", direction) });
            }
        }
        
        json!({ "results": results })
    }

    fn collect_callers(&self, target_fqn: &str, depth: u32, max_depth: u32, visited: &mut std::collections::HashSet<String>, results: &mut Vec<Dependency>) {
        if depth >= max_depth {
            return;
        }
        
        if let Ok(edges) = self.indexer.db().get_edges_to(target_fqn) {
            for edge in edges {
                if edge.edge_type != crate::models::EdgeType::Call {
                    continue;
                }
                if visited.contains(&edge.source_id) {
                    continue;
                }
                visited.insert(edge.source_id.clone());
                
                if let Ok(Some(symbol)) = self.indexer.db().get_symbol_by_id(&edge.source_id) {
                    results.push(Dependency {
                        id: symbol.id.clone(),
                        fqn: symbol.fqn.clone(),
                        kind: symbol.kind.as_str().to_string(),
                        depth: depth + 1,
                        edge_type: "call".to_string(),
                    });
                    self.collect_callers(&symbol.fqn, depth + 1, max_depth, visited, results);
                }
            }
        }
    }

    fn collect_callees(&self, source_id: &str, depth: u32, max_depth: u32, visited: &mut std::collections::HashSet<String>, results: &mut Vec<Dependency>) {
        if depth >= max_depth {
            return;
        }
        
        if let Ok(edges) = self.indexer.db().get_edges_from(source_id) {
            for edge in edges {
                if edge.edge_type != crate::models::EdgeType::Call {
                    continue;
                }
                if visited.contains(&edge.target_fqn) {
                    continue;
                }
                visited.insert(edge.target_fqn.clone());
                
                // Try to resolve target
                if let Ok(symbols) = self.indexer.db().search_symbols(&edge.target_fqn, None, None, 1) {
                    if let Some(symbol) = symbols.first() {
                        results.push(Dependency {
                            id: symbol.id.clone(),
                            fqn: symbol.fqn.clone(),
                            kind: symbol.kind.as_str().to_string(),
                            depth: depth + 1,
                            edge_type: "call".to_string(),
                        });
                        self.collect_callees(&symbol.id, depth + 1, max_depth, visited, results);
                    }
                }
            }
        }
    }

    /// Resolve a symbol by ID or FQN for tools that need a Symbol.
    fn resolve_symbol(&self, id_or_fqn: &str) -> Result<crate::models::Symbol, serde_json::Value> {
        if let Ok(Some(s)) = self.indexer.db().get_symbol_by_id(id_or_fqn) {
            return Ok(s);
        }
        let fqn = id_or_fqn.split('#').next().unwrap_or(id_or_fqn);
        // Exact FQN lookup: substring search can miss the exact match when
        // limited (e.g. a type's many members crowd out the type itself),
        // and returning an arbitrary substring match resolves to the wrong
        // symbol. Exact ID -> exact FQN -> actionable error.
        if let Ok(Some(s)) = self.indexer.db().get_symbol_by_fqn(fqn) {
            return Ok(s);
        }
        Err(if id_or_fqn.contains('/') {
            json!({ "error": format!("Symbol not found: {}. Expected a symbol ID or FQN; for files, use codenav_outline (absolute paths under the repo root are accepted).", id_or_fqn) })
        } else {
            json!({ "error": format!("Symbol not found: {}. Symbol IDs are FQN#content-hash and change when content changes — re-run codenav_search to get the current ID.", id_or_fqn) })
        })
    }

    /// codenav_impact — what breaks if this symbol changes?
    pub fn impact(&self, id: String, max_depth: Option<u32>) -> serde_json::Value {
        let symbol = match self.resolve_symbol(&id) {
            Ok(s) => s,
            Err(e) => return e,
        };
        match crate::impact::compute_impact(self.indexer.db(), &symbol, max_depth) {
            Ok(result) => json!(result),
            Err(e) => json!({ "error": e.to_string() }),
        }
    }

    /// codenav_rename — rename a symbol and update all references via LSP.
    /// Dry run by default (returns edits); apply=true writes them to disk.
    pub fn rename(&self, id: String, new_name: String, apply: bool) -> serde_json::Value {
        let symbol = match self.resolve_symbol(&id) {
            Ok(s) => s,
            Err(e) => return e,
        };
        match crate::rename::rename_symbol(
            std::path::Path::new(&self.repo_root),
            &symbol,
            &new_name,
            apply,
        ) {
            Ok(result) => json!(result),
            Err(e) => json!({ "error": e.to_string() }),
        }
    }

    /// codenav_edit — AST-level edit ops with whole-file parse check (v2).
    /// Ops: replace_body, insert_method, delete_method, rename (LSP caller
    /// fixing). Dry run by default; apply=true writes only when valid.
    /// delete_method reports affected callers; call sites are never
    /// auto-modified. The index is incrementally reindexed after a write.
    pub fn edit(&mut self, id: String, op: String, new_body: Option<String>, source: Option<String>, new_name: Option<String>, apply: bool) -> serde_json::Value {
        let symbol = match self.resolve_symbol(&id) {
            Ok(s) => s,
            Err(e) => return e,
        };
        let repo_root = std::path::Path::new(&self.repo_root).to_path_buf();
        let result: Result<serde_json::Value, String> = if op == "rename" {
            let Some(new_name) = new_name else {
                return json!({ "error": "rename op requires new_name" });
            };
            crate::rename::rename_symbol(&repo_root, &symbol, &new_name, apply)
                .map(|r| serde_json::to_value(r).unwrap_or_else(|_| json!({})))
                .map_err(|e| e.to_string())
        } else {
            crate::edit::edit_symbol(
                &repo_root,
                self.indexer.registry(),
                self.indexer.db(),
                &symbol,
                &op,
                new_body.as_deref(),
                source.as_deref(),
                apply,
            )
            .map(|r| serde_json::to_value(r).unwrap_or_else(|_| json!({})))
            .map_err(|e| e.to_string())
        };
        match result {
            Ok(mut value) => {
                value["op"] = json!(op);
                // Keep the index fresh after a successful write.
                let wrote = if op == "rename" {
                    apply && value.get("dry_run").and_then(|v| v.as_bool()) == Some(false)
                } else {
                    value.get("applied").and_then(|v| v.as_bool()) == Some(true)
                };
                if wrote {
                    let repo = self.repo_root.clone();
                    value["index_updated"] = json!(self.indexer.index_repo(&repo, true).is_ok());
                }
                value
            }
            Err(e) => json!({ "error": e }),
        }
    }

    /// codenav_typecheck — semantic errors for a whole file via LSP
    /// diagnostics (Rust: rust-analyzer, Java: JDT LS). Provide `path`
    /// (repo-relative) or `id` (symbol; its file is checked).
    pub fn typecheck(&self, id: Option<String>, path: Option<String>) -> serde_json::Value {
        let file = if let Some(p) = path {
            p
        } else if let Some(id) = id {
            match self.resolve_symbol(&id) {
                Ok(s) => s.file_path,
                Err(e) => return e,
            }
        } else {
            return json!({ "error": "typecheck requires id or path" });
        };
        match crate::typecheck::typecheck_file(
            std::path::Path::new(&self.repo_root),
            self.indexer.db(),
            &file,
        ) {
            Ok(r) => json!(r),
            Err(e) => json!({ "error": e.to_string() }),
        }
    }

    /// codenav_verify — check if proposed edit parses.
    /// The language is determined from the first symbol id's file extension,
    /// so the same tool works for every registered language.
    pub fn verify(&self, ids: Vec<String>, proposed_body: String) -> serde_json::Value {
        let Some(first_id) = ids.first() else {
            return json!({ "error": "verify requires at least one symbol id to determine the language" });
        };

        // Resolve the symbol (by ID, or by FQN if no hash suffix was given)
        let symbol = match self.indexer.db().get_symbol_by_id(first_id) {
            Ok(Some(s)) => s,
            Ok(None) => {
                let fqn = first_id.split('#').next().unwrap_or(first_id);
                let found = self
                    .indexer
                    .db()
                    .search_symbols(fqn, None, None, 1)
                    .unwrap_or_default();
                if found.is_empty() {
                    return json!({ "error": format!("Symbol not found: {}", first_id) });
                }
                found[0].clone()
            }
            Err(e) => return json!({ "error": e.to_string() }),
        };

        let ext = std::path::Path::new(&symbol.file_path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");

        let parser = match self.indexer.registry().create(ext) {
            Ok(p) => p,
            Err(e) => return json!({ "error": e.to_string() }),
        };

        match parser.verify_snippet(&proposed_body) {
            Ok(errors) => {
                if errors.is_empty() {
                    json!({ "valid": true, "errors": [], "language": parser.language() })
                } else {
                    json!({ "valid": false, "errors": errors, "language": parser.language() })
                }
            }
            Err(e) => json!({ "error": e.to_string() }),
        }
    }
}
