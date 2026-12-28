use anyhow::{Context, Result};
use tree_sitter::{Parser, Node};
use crate::models::{Symbol, Edge, SymbolKind, EdgeType, Confidence, VerificationError};
use super::{SourceParser, EditSpans, TextSpan, doc_comment_adjacent, hash_content, collect_errors};

pub struct PythonParser {
    parser: Parser,
}

pub fn create_parser() -> Result<Box<dyn SourceParser>> {
    Ok(Box::new(PythonParser::new()?))
}

impl PythonParser {
    pub fn new() -> Result<Self> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_python::LANGUAGE.into())
            .context("Failed to set Python language")?;
        Ok(PythonParser { parser })
    }

    fn walk_tree(
        &self,
        node: Node,
        source: &str,
        file_path: &str,
        module: &str,
        parent_id: Option<&str>,
        symbols: &mut Vec<Symbol>,
        edges: &mut Vec<Edge>,
    ) -> Result<()> {
        match node.kind() {
            "class_definition" => {
                let symbol = self.extract_class(node, source, file_path, module, parent_id)?;
                let symbol_id = symbol.id.clone();
                // Class-level assignments become fields
                self.extract_fields(node, source, file_path, &symbol_id, symbols)?;
                symbols.push(symbol);

                self.extract_inheritance_edges(node, source, file_path, &symbol_id, edges)?;

                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.walk_tree(child, source, file_path, module, Some(&symbol_id), symbols, edges)?;
                }
            }
            "function_definition" => {
                let symbol = self.extract_method(node, source, file_path, module, parent_id)?;
                let symbol_id = symbol.id.clone();
                symbols.push(symbol);

                self.extract_method_edges(node, source, file_path, &symbol_id, edges)?;
                self.extract_parameters(node, source, file_path, module, &symbol_id, symbols)?;
            }
            "import_statement" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    if let Ok(name) = name_node.utf8_text(source.as_bytes()) {
                        edges.push(Edge {
                            source_id: parent_id.unwrap_or("").to_string(),
                            target_id: None,
                            target_fqn: name.to_string(),
                            edge_type: EdgeType::Import,
                            confidence: Confidence::High,
                            file_path: file_path.to_string(),
                            line_number: node.start_position().row as u32 + 1,
                        });
                    }
                }
            }
            "import_from_statement" => {
                if let Some(module_node) = node.child_by_field_name("module_name") {
                    if let Ok(module_name) = module_node.utf8_text(source.as_bytes()) {
                        let mut target = module_name.to_string();
                        // "from X import Y" -> "X.Y", unless Y is just X's last segment
                        if let Some(name_node) = node.child_by_field_name("name") {
                            if let Ok(imported) = name_node.utf8_text(source.as_bytes()) {
                                let last_segment = target.rsplit('.').next().unwrap_or("");
                                if imported != last_segment {
                                    target = format!("{}.{}", target, imported);
                                }
                            }
                        }
                        edges.push(Edge {
                            source_id: parent_id.unwrap_or("").to_string(),
                            target_id: None,
                            target_fqn: target,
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
                for child in node.children(&mut cursor) {
                    self.walk_tree(child, source, file_path, module, parent_id, symbols, edges)?;
                }
            }
        }
        Ok(())
    }

    fn extract_class(&self, node: Node, source: &str, file_path: &str, module: &str, parent_id: Option<&str>) -> Result<Symbol> {
        let name_node = node.child_by_field_name("name").context("Class missing name")?;
        let name = name_node.utf8_text(source.as_bytes())?;

        let fqn = if let Some(parent) = parent_id {
            let parent_fqn = parent.split('#').next().unwrap_or(parent);
            format!("{}.{}", parent_fqn, name)
        } else {
            format!("{}.{}", module, name)
        };

        // Python "enums" are classes subclassing Enum
        let mut kind = SymbolKind::Class;
        if let Some(superclasses) = node.child_by_field_name("superclasses") {
            if let Ok(text) = superclasses.utf8_text(source.as_bytes()) {
                if text.contains("Enum") {
                    kind = SymbolKind::Enum;
                }
            }
        }

        let start_line = node.start_position().row as u32 + 1;
        let end_line = node.end_position().row as u32 + 1;

        let (javadoc, javadoc_summary) = self.extract_docstring(node, source);

        let content = node.utf8_text(source.as_bytes())?;
        let content_hash = hash_content(content);
        let id = format!("{}#{}", fqn, &content_hash[..8]);

        Ok(Symbol {
            id,
            fqn,
            kind,
            file_path: file_path.to_string(),
            start_line,
            end_line,
            signature: Some(format!("class {}", name)),
            javadoc,
            javadoc_summary,
            parent_id: parent_id.map(|s| s.to_string()),
            package_name: Some(module.to_string()),
            content_hash,
        })
    }

    fn extract_method(&self, node: Node, source: &str, file_path: &str, module: &str, parent_id: Option<&str>) -> Result<Symbol> {
        let name_node = node.child_by_field_name("name").context("Function missing name")?;
        let name = name_node.utf8_text(source.as_bytes())?;

        // __init__ maps to constructor
        let kind = if name == "__init__" {
            SymbolKind::Constructor
        } else {
            SymbolKind::Method
        };

        let fqn = if let Some(parent) = parent_id {
            let parent_fqn = parent.split('#').next().unwrap_or(parent);
            format!("{}.{}", parent_fqn, name)
        } else {
            format!("{}.{}", module, name)
        };

        let start_line = node.start_position().row as u32 + 1;
        let end_line = node.end_position().row as u32 + 1;

        let signature = self.build_signature(node, source);
        let (javadoc, javadoc_summary) = self.extract_docstring(node, source);

        let content = node.utf8_text(source.as_bytes())?;
        let content_hash = hash_content(content);
        let id = format!("{}#{}", fqn, &content_hash[..8]);

        Ok(Symbol {
            id,
            fqn,
            kind,
            file_path: file_path.to_string(),
            start_line,
            end_line,
            signature,
            javadoc,
            javadoc_summary,
            parent_id: parent_id.map(|s| s.to_string()),
            package_name: Some(module.to_string()),
            content_hash,
        })
    }

    /// Class-level simple assignments (`x = value`) become fields.
    fn extract_fields(&self, node: Node, source: &str, file_path: &str, class_id: &str, symbols: &mut Vec<Symbol>) -> Result<()> {
        let Some(body) = node.child_by_field_name("body") else {
            return Ok(());
        };
        let class_fqn = class_id.split('#').next().unwrap_or(class_id);
        let package_name = class_fqn.rsplit_once('.').map(|(p, _)| p.to_string());

        let mut cursor = body.walk();
        for child in body.named_children(&mut cursor) {
            if child.kind() != "expression_statement" {
                continue;
            }
            let mut child_cursor = child.walk();
            let Some(assign) = child.named_children(&mut child_cursor).next() else {
                continue;
            };
            if assign.kind() != "assignment" {
                continue;
            }
            let Some(left) = assign.child_by_field_name("left") else {
                continue;
            };
            if left.kind() != "identifier" {
                continue;
            }
            let name = left.utf8_text(source.as_bytes())?;
            let fqn = format!("{}.{}", class_fqn, name);

            let signature = assign.utf8_text(source.as_bytes())?.to_string();
            let content_hash = hash_content(&signature);
            let id = format!("{}#{}", fqn, &content_hash[..8]);

            symbols.push(Symbol {
                id,
                fqn,
                kind: SymbolKind::Field,
                file_path: file_path.to_string(),
                start_line: assign.start_position().row as u32 + 1,
                end_line: assign.end_position().row as u32 + 1,
                signature: Some(signature),
                javadoc: None,
                javadoc_summary: None,
                parent_id: Some(class_id.to_string()),
                package_name: package_name.clone(),
                content_hash,
            });
        }
        Ok(())
    }

    fn extract_parameters(&self, node: Node, source: &str, file_path: &str, _module: &str, method_id: &str, symbols: &mut Vec<Symbol>) -> Result<()> {
        let Some(params) = node.child_by_field_name("parameters") else {
            return Ok(());
        };
        let method_fqn = method_id.split('#').next().unwrap_or(method_id);
        let package_name = method_fqn.rsplit_once('.').map(|(p, _)| p.to_string());

        let mut cursor = params.walk();
        for child in params.named_children(&mut cursor) {
            if child.kind() != "parameter" {
                continue;
            }
            let Some(name_node) = child.child_by_field_name("name") else {
                continue;
            };
            let name = name_node.utf8_text(source.as_bytes())?;
            // Skip "self"
            if name == "self" {
                continue;
            }

            let fqn = format!("{}.{}", method_fqn, name);
            let signature = child.utf8_text(source.as_bytes())?.to_string();
            let content_hash = hash_content(&signature);
            let id = format!("{}#{}", fqn, &content_hash[..8]);

            symbols.push(Symbol {
                id,
                fqn,
                kind: SymbolKind::Param,
                file_path: file_path.to_string(),
                start_line: child.start_position().row as u32 + 1,
                end_line: child.end_position().row as u32 + 1,
                signature: Some(signature),
                javadoc: None,
                javadoc_summary: None,
                parent_id: Some(method_id.to_string()),
                package_name: package_name.clone(),
                content_hash,
            });
        }
        Ok(())
    }

    fn extract_inheritance_edges(&self, node: Node, source: &str, file_path: &str, source_id: &str, edges: &mut Vec<Edge>) -> Result<()> {
        let Some(superclasses) = node.child_by_field_name("superclasses") else {
            return Ok(());
        };
        let line_number = node.start_position().row as u32 + 1;

        let mut cursor = superclasses.walk();
        for child in superclasses.named_children(&mut cursor) {
            if let Ok(target_fqn) = child.utf8_text(source.as_bytes()) {
                edges.push(Edge {
                    source_id: source_id.to_string(),
                    target_id: None,
                    target_fqn: target_fqn.to_string(),
                    edge_type: EdgeType::Extends,
                    confidence: Confidence::High,
                    file_path: file_path.to_string(),
                    line_number,
                });
            }
        }
        Ok(())
    }

    fn extract_method_edges(&self, node: Node, source: &str, file_path: &str, source_id: &str, edges: &mut Vec<Edge>) -> Result<()> {
        let line_number = node.start_position().row as u32 + 1;

        // Return type annotation
        if let Some(return_type) = node.child_by_field_name("return_type") {
            let target_fqn = return_type.utf8_text(source.as_bytes())?.to_string();
            edges.push(Edge {
                source_id: source_id.to_string(),
                target_id: None,
                target_fqn,
                edge_type: EdgeType::ReturnType,
                confidence: Confidence::Medium,
                file_path: file_path.to_string(),
                line_number,
            });
        }

        // Parameter type annotations
        if let Some(params) = node.child_by_field_name("parameters") {
            let mut cursor = params.walk();
            for child in params.named_children(&mut cursor) {
                if child.kind() == "parameter" {
                    if let Some(type_node) = child.child_by_field_name("type") {
                        let target_fqn = type_node.utf8_text(source.as_bytes())?.to_string();
                        edges.push(Edge {
                            source_id: source_id.to_string(),
                            target_id: None,
                            target_fqn,
                            edge_type: EdgeType::ParamType,
                            confidence: Confidence::Medium,
                            file_path: file_path.to_string(),
                            line_number: child.start_position().row as u32 + 1,
                        });
                    }
                }
            }
        }

        // Calls in the body
        if let Some(body) = node.child_by_field_name("body") {
            self.extract_call_edges(body, source, file_path, source_id, edges)?;
        }
        Ok(())
    }

    fn extract_call_edges(&self, node: Node, source: &str, file_path: &str, source_id: &str, edges: &mut Vec<Edge>) -> Result<()> {
        if node.kind() == "call" {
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
        for child in node.children(&mut cursor) {
            self.extract_call_edges(child, source, file_path, source_id, edges)?;
        }
        Ok(())
    }

    fn build_signature(&self, node: Node, source: &str) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(name_node) = node.child_by_field_name("name") {
            parts.push(name_node.utf8_text(source.as_bytes()).ok()?.to_string());
        }
        if let Some(params_node) = node.child_by_field_name("parameters") {
            parts.push(params_node.utf8_text(source.as_bytes()).ok()?.to_string());
        }
        if let Some(return_type) = node.child_by_field_name("return_type") {
            parts.push(format!("-> {}", return_type.utf8_text(source.as_bytes()).ok()?));
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(" "))
        }
    }

    /// A docstring is the first statement of a body if it's a string literal.
    fn extract_docstring(&self, node: Node, source: &str) -> (Option<String>, Option<String>) {
        let Some(body) = node.child_by_field_name("body") else {
            return (None, None);
        };
        let mut cursor = body.walk();
        let Some(first) = body.named_children(&mut cursor).next() else {
            return (None, None);
        };
        if first.kind() != "expression_statement" {
            return (None, None);
        }
        let mut child_cursor = first.walk();
        let Some(string_node) = first.named_children(&mut child_cursor).next() else {
            return (None, None);
        };
        if string_node.kind() != "string" {
            return (None, None);
        }
        let Ok(text) = string_node.utf8_text(source.as_bytes()) else {
            return (None, None);
        };
        let cleaned = strip_quotes(text);
        let summary = cleaned
            .lines()
            .next()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty());
        (Some(cleaned), summary)
    }
}

impl SourceParser for PythonParser {
    fn language(&self) -> &'static str {
        "python"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["py"]
    }

    fn parse_file(&mut self, rel_path: &str, source: &str) -> Result<(Vec<Symbol>, Vec<Edge>)> {
        let tree = self.parser.parse(source, None).context("Failed to parse Python file")?;
        let root = tree.root_node();
        let module = module_from_path(rel_path);

        let mut symbols = Vec::new();
        let mut edges = Vec::new();
        self.walk_tree(root, source, rel_path, &module, None, &mut symbols, &mut edges)?;

        Ok((symbols, edges))
    }

    fn verify_snippet(&self, source: &str) -> Result<Vec<VerificationError>> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_python::LANGUAGE.into())
            .context("Failed to set Python language")?;

        // Wrap the snippet in a function body (indent every line).
        let indented = source
            .lines()
            .map(|l| format!("    {}", l))
            .collect::<Vec<_>>()
            .join("\n");
        let wrapped = format!("def __verify():\n{}\n", indented);
        let tree = parser.parse(&wrapped, None).context("Failed to parse")?;

        let mut errors = Vec::new();
        collect_errors(tree.root_node(), &mut errors);

        Ok(errors)
    }

    fn verify_file(&self, source: &str) -> Result<Vec<VerificationError>> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_python::LANGUAGE.into())
            .context("Failed to set Python language")?;
        let tree = parser.parse(source, None).context("Failed to parse")?;
        let mut errors = Vec::new();
        collect_errors(tree.root_node(), &mut errors);
        Ok(errors)
    }

    fn edit_spans(&self, source: &str, symbol: &Symbol) -> Result<Option<EditSpans>> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_python::LANGUAGE.into())
            .context("Failed to set Python language")?;
        let tree = parser.parse(source, None).context("Failed to parse")?;

        let target_row = (symbol.start_line - 1) as usize;
        let target_end_row = (symbol.end_line - 1) as usize;
        let simple_name = symbol.fqn.rsplit('.').next().unwrap_or(&symbol.fqn);

        // Find the declaration node matching the symbol's span and name.
        let mut found = None;
        let mut stack = vec![tree.root_node()];
        while let Some(node) = stack.pop() {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                stack.push(child);
            }
            if !matches!(node.kind(), "function_definition" | "class_definition")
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

        // Include immediately adjacent decorators in `full` (decorators of a
        // decorated definition are previous siblings within the wrapper).
        let mut full_start = node.start_byte();
        let mut current = node;
        while let Some(prev) = current.prev_named_sibling() {
            if prev.kind() != "decorator" || !doc_comment_adjacent(prev, current, source) {
                break;
            }
            full_start = prev.start_byte();
            current = prev;
        }

        // Body block: first statement token .. last statement end. For
        // replace_body the agent supplies the new body; the original
        // indentation before the first statement is preserved.
        let body = node.child_by_field_name("body").map(|b| TextSpan {
            start: b.start_byte(),
            end: b.end_byte(),
        });

        // Insert new members at the end of the class body block; edit.rs
        // prefixes a newline when the insertion point doesn't follow one.
        let type_insert = if node.kind() == "class_definition" {
            node.child_by_field_name("body").map(|b| b.end_byte())
        } else {
            None
        };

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

/// Derive the dotted package name from the repo-relative file path.
/// Uses the containing directory (the Python package). Common source roots
/// are stripped wherever they appear in the path, so this works both for
/// `<repo>/src/main/python/...` and for monorepo layouts like
/// `<repo>/<project>/src/main/python/...`.
/// Note: module-level functions get `package.function` FQNs (the file stem
/// is not included), which can collide across files in the same package —
/// classes, methods and fields are unaffected.
fn module_from_path(rel_path: &str) -> String {
    let without_ext = rel_path.strip_suffix(".py").unwrap_or(rel_path);
    let mut path = without_ext;
    // Most specific roots first; take the text after the LAST occurrence.
    for root in ["src/main/python/", "src/main/", "src/", "python/", "lib/"] {
        if let Some(pos) = path.rfind(root) {
            path = &path[pos + root.len()..];
            break;
        }
    }
    // Keep only the directory portion (the package)
    match path.rsplit_once(|c| c == '/' || c == '\\') {
        Some((dir, _file)) => dir.replace(['/', '\\'], "."),
        None => String::new(),
    }
}

fn strip_quotes(s: &str) -> String {
    let t = s.trim();
    for q in ["\"\"\"", "'''", "\"", "'"] {
        if let Some(rest) = t.strip_prefix(q) {
            if let Some(inner) = rest.strip_suffix(q) {
                return inner.to_string();
            }
        }
    }
    t.to_string()
}
