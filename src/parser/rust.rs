use anyhow::{Context, Result};
use tree_sitter::{Parser, Node};
use crate::models::{Symbol, Edge, SymbolKind, EdgeType, Confidence, VerificationError};
use super::{SourceParser, EditSpans, TextSpan, doc_comment_adjacent, hash_content, collect_errors};

pub struct RustParser {
    parser: Parser,
}

pub fn create_parser() -> Result<Box<dyn SourceParser>> {
    Ok(Box::new(RustParser::new()?))
}

impl RustParser {
    pub fn new() -> Result<Self> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .context("Failed to set Rust language")?;
        Ok(RustParser { parser })
    }

    fn make_symbol(
        &self,
        fqn: String,
        kind: SymbolKind,
        source: &str,
        node: Node,
        file_path: &str,
        package: &str,
        parent_id: Option<&str>,
        signature: Option<String>,
        doc: (Option<String>, Option<String>),
    ) -> Result<Symbol> {
        let content = node.utf8_text(source.as_bytes())?;
        let content_hash = hash_content(content);
        let id = format!("{}#{}", fqn, &content_hash[..8]);
        Ok(Symbol {
            id,
            fqn,
            kind,
            file_path: file_path.to_string(),
            start_line: node.start_position().row as u32 + 1,
            end_line: node.end_position().row as u32 + 1,
            signature,
            javadoc: doc.0,
            javadoc_summary: doc.1,
            parent_id: parent_id.map(|s| s.to_string()),
            package_name: Some(package.to_string()),
            content_hash,
        })
    }

    fn walk_tree(
        &self,
        node: Node,
        source: &str,
        file_path: &str,
        scope: &str,
        package: &str,
        parent_id: Option<&str>,
        symbols: &mut Vec<Symbol>,
        edges: &mut Vec<Edge>,
    ) -> Result<()> {
        match node.kind() {
            "struct_item" | "union_item" => {
                let kind = if node.kind() == "struct_item" {
                    SymbolKind::Other("struct".to_string())
                } else {
                    SymbolKind::Other("union".to_string())
                };
                let symbol = self.extract_named_type(node, source, file_path, scope, package, parent_id, kind)?;
                let fqn = symbol.fqn.clone();
                let id = symbol.id.clone();
                self.extract_fields(node, source, file_path, &fqn, &id, package, symbols)?;
                symbols.push(symbol);
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    self.walk_tree(child, source, file_path, &fqn, package, Some(&id), symbols, edges)?;
                }
            }
            "enum_item" => {
                let symbol = self.extract_named_type(
                    node, source, file_path, scope, package, parent_id, SymbolKind::Enum,
                )?;
                let fqn = symbol.fqn.clone();
                let id = symbol.id.clone();
                self.extract_variants(node, source, file_path, &fqn, &id, package, symbols)?;
                symbols.push(symbol);
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    self.walk_tree(child, source, file_path, &fqn, package, Some(&id), symbols, edges)?;
                }
            }
            "trait_item" => {
                let symbol = self.extract_named_type(
                    node, source, file_path, scope, package, parent_id,
                    SymbolKind::Other("trait".to_string()),
                )?;
                let fqn = symbol.fqn.clone();
                let id = symbol.id.clone();
                symbols.push(symbol);
                // Trait methods are function_item nodes in the declaration list
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    self.walk_tree(child, source, file_path, &fqn, package, Some(&id), symbols, edges)?;
                }
            }
            "impl_item" => {
                // Scope impl methods under the implemented type's FQN.
                // parent_id stays None: the type may live in another file.
                let type_name = node
                    .child_by_field_name("type")
                    .and_then(|t| t.utf8_text(source.as_bytes()).ok())
                    .map(|t| {
                        let t = t.split('<').next().unwrap_or(t);
                        t.rsplit("::").next().unwrap_or(t).to_string()
                    })
                    .unwrap_or_else(|| "Self".to_string());
                let new_scope = format!("{}::{}", scope, type_name);
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    self.walk_tree(child, source, file_path, &new_scope, package, None, symbols, edges)?;
                }
            }
            "mod_item" => {
                // Inline module: extend scope, no symbol of its own.
                if let Some(name_node) = node.child_by_field_name("name") {
                    if let Ok(name) = name_node.utf8_text(source.as_bytes()) {
                        let new_scope = format!("{}::{}", scope, name);
                        let mut cursor = node.walk();
                        for child in node.named_children(&mut cursor) {
                            self.walk_tree(child, source, file_path, &new_scope, package, None, symbols, edges)?;
                        }
                        return Ok(());
                    }
                }
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    self.walk_tree(child, source, file_path, scope, package, parent_id, symbols, edges)?;
                }
            }
            "function_item" => {
                let symbol = self.extract_function(node, source, file_path, scope, package, parent_id)?;
                let id = symbol.id.clone();
                symbols.push(symbol);
                self.extract_parameters(node, source, file_path, &id, package, symbols, edges)?;
                if let Some(body) = node.child_by_field_name("body") {
                    self.extract_call_edges(body, source, file_path, &id, edges)?;
                }
            }
            "const_item" | "static_item" => {
                let kind = if node.kind() == "const_item" {
                    "constant"
                } else {
                    "static"
                };
                let symbol =
                    self.extract_constant(node, source, file_path, scope, package, parent_id, kind)?;
                symbols.push(symbol);
            }
            "use_declaration" => {
                if let Ok(text) = node.utf8_text(source.as_bytes()) {
                    let mut target = text.trim();
                    if let Some(rest) = target.strip_prefix("pub") {
                        target = rest.trim();
                    }
                    if let Some(rest) = target.strip_prefix("use") {
                        target = rest.trim();
                    }
                    target = target.trim_end_matches(';').trim();
                    if !target.is_empty() {
                        edges.push(Edge {
                            source_id: parent_id.unwrap_or("").to_string(),
                            target_id: None,
                            target_fqn: target.to_string(),
                            edge_type: EdgeType::Import,
                            confidence: Confidence::High,
                            file_path: file_path.to_string(),
                            line_number: node.start_position().row as u32 + 1,
                        });
                    }
                }
            }
            _ => {
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    self.walk_tree(child, source, file_path, scope, package, parent_id, symbols, edges)?;
                }
            }
        }
        Ok(())
    }

    /// Shared extraction for struct / union / enum / trait declarations.
    fn extract_named_type(
        &self,
        node: Node,
        source: &str,
        file_path: &str,
        scope: &str,
        package: &str,
        parent_id: Option<&str>,
        kind: SymbolKind,
    ) -> Result<Symbol> {
        let name_node = node.child_by_field_name("name").context("Type missing name")?;
        let name = name_node.utf8_text(source.as_bytes())?;
        let fqn = format!("{}::{}", scope, name);
        let signature = Some(format!("{} {}", kind.as_str(), name));
        let doc = self.extract_doc(node, source);
        self.make_symbol(fqn, kind, source, node, file_path, package, parent_id, signature, doc)
    }

    fn extract_function(
        &self,
        node: Node,
        source: &str,
        file_path: &str,
        scope: &str,
        package: &str,
        parent_id: Option<&str>,
    ) -> Result<Symbol> {
        let name_node = node.child_by_field_name("name").context("Function missing name")?;
        let name = name_node.utf8_text(source.as_bytes())?;
        let fqn = format!("{}::{}", scope, name);
        let signature = {
            let params = node
                .child_by_field_name("parameters")
                .and_then(|p| p.utf8_text(source.as_bytes()).ok())
                .unwrap_or_default();
            Some(format!("fn {}{}", name, params))
        };
        let doc = self.extract_doc(node, source);
        self.make_symbol(fqn, SymbolKind::Method, source, node, file_path, package, parent_id, signature, doc)
    }

    /// Module-level `const` / `static` items and associated constants in impl blocks.
    fn extract_constant(
        &self,
        node: Node,
        source: &str,
        file_path: &str,
        scope: &str,
        package: &str,
        parent_id: Option<&str>,
        kind: &str,
    ) -> Result<Symbol> {
        let name_node = node.child_by_field_name("name").context("Constant missing name")?;
        let name = name_node.utf8_text(source.as_bytes())?;
        let fqn = format!("{}::{}", scope, name);
        let signature = Some(node.utf8_text(source.as_bytes())?.to_string());
        let doc = self.extract_doc(node, source);
        self.make_symbol(
            fqn,
            SymbolKind::Other(kind.to_string()),
            source,
            node,
            file_path,
            package,
            parent_id,
            signature,
            doc,
        )
    }

    /// Struct fields (`field_declaration_list` children).
    fn extract_fields(
        &self,
        node: Node,
        source: &str,
        file_path: &str,
        struct_fqn: &str,
        struct_id: &str,
        package: &str,
        symbols: &mut Vec<Symbol>,
    ) -> Result<()> {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() != "field_declaration_list" {
                continue;
            }
            let mut list_cursor = child.walk();
            for field in child.named_children(&mut list_cursor) {
                if field.kind() != "field_declaration" {
                    continue;
                }
                let Some(name_node) = field.child_by_field_name("name") else {
                    continue;
                };
                let name = name_node.utf8_text(source.as_bytes())?;
                let fqn = format!("{}::{}", struct_fqn, name);
                let signature = field.utf8_text(source.as_bytes())?.to_string();
                let doc = self.extract_doc(field, source);
                let symbol = self.make_symbol(
                    fqn,
                    SymbolKind::Field,
                    source,
                    field,
                    file_path,
                    package,
                    Some(struct_id),
                    Some(signature),
                    doc,
                )?;
                symbols.push(symbol);
            }
        }
        Ok(())
    }

    /// Enum variants (`enum_variant` nodes in the declaration list).
    fn extract_variants(
        &self,
        node: Node,
        source: &str,
        file_path: &str,
        enum_fqn: &str,
        enum_id: &str,
        package: &str,
        symbols: &mut Vec<Symbol>,
    ) -> Result<()> {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() != "declaration_list" {
                continue;
            }
            let mut list_cursor = child.walk();
            for variant in child.named_children(&mut list_cursor) {
                if variant.kind() != "enum_variant" {
                    continue;
                }
                let Some(name_node) = variant.child_by_field_name("name") else {
                    continue;
                };
                let name = name_node.utf8_text(source.as_bytes())?;
                let fqn = format!("{}::{}", enum_fqn, name);
                let signature = variant.utf8_text(source.as_bytes())?.to_string();
                let doc = self.extract_doc(variant, source);
                let symbol = self.make_symbol(
                    fqn,
                    SymbolKind::Other("variant".to_string()),
                    source,
                    variant,
                    file_path,
                    package,
                    Some(enum_id),
                    Some(signature),
                    doc,
                )?;
                symbols.push(symbol);
            }
        }
        Ok(())
    }

    fn extract_parameters(
        &self,
        node: Node,
        source: &str,
        file_path: &str,
        fn_id: &str,
        package: &str,
        symbols: &mut Vec<Symbol>,
        edges: &mut Vec<Edge>,
    ) -> Result<()> {
        let Some(params) = node.child_by_field_name("parameters") else {
            return Ok(());
        };
        let fn_fqn = fn_id.split('#').next().unwrap_or(fn_id);

        let mut cursor = params.walk();
        for child in params.named_children(&mut cursor) {
            // `self_parameter` nodes are skipped automatically (kind != parameter)
            if child.kind() != "parameter" {
                continue;
            }
            let Some(name_node) = child.child_by_field_name("name") else {
                continue;
            };
            let name = name_node.utf8_text(source.as_bytes())?;
            let fqn = format!("{}::{}", fn_fqn, name);
            let signature = child.utf8_text(source.as_bytes())?.to_string();
            let symbol = self.make_symbol(
                fqn,
                SymbolKind::Param,
                source,
                child,
                file_path,
                package,
                Some(fn_id),
                Some(signature),
                (None, None),
            )?;
            symbols.push(symbol);

            // Parameter type edge
            if let Some(type_node) = child.child_by_field_name("type") {
                let target_fqn = type_node.utf8_text(source.as_bytes())?.to_string();
                edges.push(Edge {
                    source_id: fn_id.to_string(),
                    target_id: None,
                    target_fqn,
                    edge_type: EdgeType::ParamType,
                    confidence: Confidence::Medium,
                    file_path: file_path.to_string(),
                    line_number: child.start_position().row as u32 + 1,
                });
            }
        }
        Ok(())
    }

    fn extract_call_edges(&self, node: Node, source: &str, file_path: &str, source_id: &str, edges: &mut Vec<Edge>) -> Result<()> {
        if node.kind() == "call_expression" {
            if let Some(function) = node.child_by_field_name("function") {
                if let Ok(target_fqn) = function.utf8_text(source.as_bytes()) {
                    edges.push(Edge {
                        source_id: source_id.to_string(),
                        target_id: None,
                        target_fqn: target_fqn.to_string(),
                        edge_type: EdgeType::Call,
                        confidence: Confidence::Medium,
                        file_path: file_path.to_string(),
                        line_number: node.start_position().row as u32 + 1,
                    });
                }
            }
        }

        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            self.extract_call_edges(child, source, file_path, source_id, edges)?;
        }
        Ok(())
    }

    /// Doc comments: consecutive `///` lines, or a `/** */` block.
    /// Attribute items (`#[derive(...)]`) are skipped while looking upward.
    fn extract_doc(&self, node: Node, source: &str) -> (Option<String>, Option<String>) {
        let mut lines: Vec<String> = Vec::new();
        let mut prev = node.prev_named_sibling();
        while let Some(sibling) = prev {
            if sibling.kind() == "line_comment" {
                if let Ok(text) = sibling.utf8_text(source.as_bytes()) {
                    if let Some(doc) = text.trim().strip_prefix("///") {
                        lines.insert(0, doc.trim().to_string());
                        prev = sibling.prev_named_sibling();
                        continue;
                    }
                }
                break; // non-doc comment stops the search
            }
            if sibling.kind() == "block_comment" {
                if let Ok(text) = sibling.utf8_text(source.as_bytes()) {
                    let t = text.trim();
                    if t.starts_with("/**") {
                        let cleaned = t
                            .trim_start_matches("/**")
                            .trim_end_matches("*/")
                            .trim()
                            .to_string();
                        let summary = cleaned
                            .lines()
                            .next()
                            .map(|l| l.trim().trim_start_matches('*').trim().to_string())
                            .filter(|l| !l.is_empty());
                        return (Some(cleaned), summary);
                    }
                }
                break;
            }
            if sibling.kind() == "attribute_item" {
                prev = sibling.prev_named_sibling();
                continue;
            }
            break;
        }
        if lines.is_empty() {
            return (None, None);
        }
        let javadoc = lines.join("\n");
        let summary = lines.first().cloned().filter(|l| !l.is_empty());
        (Some(javadoc), summary)
    }
}

impl SourceParser for RustParser {
    fn language(&self) -> &'static str {
        "rust"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["rs"]
    }

    fn parse_file(&mut self, rel_path: &str, source: &str) -> Result<(Vec<Symbol>, Vec<Edge>)> {
        let tree = self.parser.parse(source, None).context("Failed to parse Rust file")?;
        let root = tree.root_node();
        let module = module_from_path(rel_path);

        let mut symbols = Vec::new();
        let mut edges = Vec::new();
        self.walk_tree(root, source, rel_path, &module, &module, None, &mut symbols, &mut edges)?;

        Ok((symbols, edges))
    }

    fn verify_snippet(&self, source: &str) -> Result<Vec<VerificationError>> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .context("Failed to set Rust language")?;

        // Wrap the snippet in a function body.
        let wrapped = format!("fn __verify() {{ {} }}", source);
        let tree = parser.parse(&wrapped, None).context("Failed to parse")?;

        let mut errors = Vec::new();
        collect_errors(tree.root_node(), &mut errors);

        Ok(errors)
    }

    fn verify_file(&self, source: &str) -> Result<Vec<VerificationError>> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .context("Failed to set Rust language")?;
        let tree = parser.parse(source, None).context("Failed to parse")?;
        let mut errors = Vec::new();
        collect_errors(tree.root_node(), &mut errors);
        Ok(errors)
    }

    fn edit_spans(&self, source: &str, symbol: &Symbol) -> Result<Option<EditSpans>> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .context("Failed to set Rust language")?;
        let tree = parser.parse(source, None).context("Failed to parse")?;

        let target_row = (symbol.start_line - 1) as usize;
        let target_end_row = (symbol.end_line - 1) as usize;
        let simple_name = symbol.fqn.rsplit(['.', ':']).next().unwrap_or(&symbol.fqn);

        const DECL_KINDS: &[&str] = &[
            "function_item",
            "struct_item",
            "union_item",
            "enum_item",
            "trait_item",
        ];
        const TYPE_KINDS: &[&str] =
            &["struct_item", "union_item", "enum_item", "trait_item"];

        // Find the declaration node matching the symbol's span and name.
        let mut found = None;
        let mut stack = vec![tree.root_node()];
        while let Some(node) = stack.pop() {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                stack.push(child);
            }
            if !DECL_KINDS.contains(&node.kind())
                || node.start_position().row != target_row
                || node.end_position().row != target_end_row
            {
                continue;
            }
            if let Some(name_node) = node.child_by_field_name("name") {
                if name_node.utf8_text(source.as_bytes())? == simple_name {
                    found = Some(node);
                    break;
                }
            }
        }
        let Some(node) = found else {
            return Ok(None);
        };

        // Include immediately adjacent `///` doc comment lines in `full`.
        let mut full_start = node.start_byte();
        let mut current = node;
        while let Some(prev) = current.prev_named_sibling() {
            if prev.kind() != "line_comment" || !doc_comment_adjacent(prev, current, source) {
                break;
            }
            let Ok(text) = prev.utf8_text(source.as_bytes()) else {
                break;
            };
            if !text.trim_start().starts_with("///") {
                break;
            }
            full_start = prev.start_byte();
            current = prev;
        }

        let body = node.child_by_field_name("body").map(|b| TextSpan {
            start: b.start_byte(),
            end: b.end_byte(),
        });

        let mut type_insert = None;
        if TYPE_KINDS.contains(&node.kind()) && node.end_byte() > 0 {
            if source.as_bytes()[node.end_byte() - 1] == b'}' {
                let close = node.end_byte() - 1;
                type_insert = Some(source[..close].rfind('\n').map(|i| i + 1).unwrap_or(0));
            }
        }

        Ok(Some(EditSpans {
            full: TextSpan {
                start: full_start,
                end: node.end_byte(),
            },
            body,
            type_insert,
        }))
    }
}

/// Derive the FQN module prefix from the repo-relative file path.
///
/// Path-based (no cargo metadata in v0):
/// - `<crate-dir>/src/lib.rs` (or main.rs / mod.rs) -> `<crate_dir>`
/// - `<crate-dir>/src/foo.rs` -> `<crate_dir>::foo`
/// - `<crate-dir>/src/foo/bar.rs` -> `<crate_dir>::foo::bar`
/// - repo-root `src/` files use the literal crate name `crate`.
/// Crate directory names are sanitized (`-` -> `_`).
fn module_from_path(rel_path: &str) -> String {
    let without_ext = rel_path.strip_suffix(".rs").unwrap_or(rel_path);
    let path = without_ext.replace('\\', "/");

    let (crate_name, rest) = if let Some(pos) = path.rfind("/src/") {
        let before = &path[..pos];
        let crate_dir = before.rsplit('/').next().unwrap_or("crate");
        (crate_dir.replace('-', "_"), &path[pos + 5..])
    } else if let Some(rest) = path.strip_prefix("src/") {
        ("crate".to_string(), rest)
    } else {
        ("crate".to_string(), path.as_str())
    };

    let mut segments: Vec<&str> = rest
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    // lib.rs / main.rs / mod.rs are the module directory itself
    if let Some(last) = segments.last() {
        if *last == "lib" || *last == "main" || *last == "mod" {
            segments.pop();
        }
    }

    let mut prefix = crate_name;
    for seg in segments {
        prefix.push_str("::");
        prefix.push_str(seg);
    }
    prefix
}
