use anyhow::{Context, Result};
use tree_sitter::{Parser, Node};
use crate::models::{Symbol, Edge, SymbolKind, EdgeType, Confidence, VerificationError};
use super::{SourceParser, EditSpans, TextSpan, doc_comment_adjacent, hash_content, collect_errors};

pub struct JavaParser {
    parser: Parser,
}

pub fn create_parser() -> Result<Box<dyn SourceParser>> {
    Ok(Box::new(JavaParser::new()?))
}

impl JavaParser {
    pub fn new() -> Result<Self> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_java::LANGUAGE.into())
            .context("Failed to set Java language")?;
        Ok(JavaParser { parser })
    }

    fn extract_package(&self, root: Node, source: &str) -> Option<String> {
        let mut cursor = root.walk();
        for child in root.children(&mut cursor) {
            if child.kind() == "package_declaration" {
                // In tree-sitter-java, package_declaration has the name as a named child
                let mut child_cursor = child.walk();
                for grandchild in child.children(&mut child_cursor) {
                    if grandchild.is_named() && grandchild.kind() != ";" {
                        if let Ok(text) = grandchild.utf8_text(source.as_bytes()) {
                            // Skip the "package" keyword
                            if text != "package" {
                                return Some(text.to_string());
                            }
                        }
                    }
                }
                // Fallback: get all text after "package" keyword
                if let Ok(text) = child.utf8_text(source.as_bytes()) {
                    let trimmed = text.trim();
                    if let Some(rest) = trimmed.strip_prefix("package") {
                        let pkg = rest.trim().trim_end_matches(';').trim();
                        if !pkg.is_empty() {
                            return Some(pkg.to_string());
                        }
                    }
                }
            }
        }
        None
    }

    fn walk_tree(
        &self,
        node: Node,
        source: &str,
        file_path: &str,
        package_name: &Option<String>,
        parent_id: Option<&str>,
        symbols: &mut Vec<Symbol>,
        edges: &mut Vec<Edge>,
    ) -> Result<()> {
        match node.kind() {
            "class_declaration" => {
                let symbol = self.extract_class(node, source, file_path, package_name, parent_id)?;
                let symbol_id = symbol.id.clone();
                symbols.push(symbol);

                // Extract extends/implements edges
                self.extract_inheritance_edges(node, source, file_path, &symbol_id, edges)?;

                // Walk children (methods, fields, nested classes)
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.walk_tree(child, source, file_path, package_name, Some(&symbol_id), symbols, edges)?;
                }
            }
            "interface_declaration" => {
                let symbol = self.extract_interface(node, source, file_path, package_name, parent_id)?;
                let symbol_id = symbol.id.clone();
                symbols.push(symbol);

                self.extract_inheritance_edges(node, source, file_path, &symbol_id, edges)?;

                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.walk_tree(child, source, file_path, package_name, Some(&symbol_id), symbols, edges)?;
                }
            }
            "enum_declaration" => {
                let symbol = self.extract_enum(node, source, file_path, package_name, parent_id)?;
                let symbol_id = symbol.id.clone();
                symbols.push(symbol);

                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.walk_tree(child, source, file_path, package_name, Some(&symbol_id), symbols, edges)?;
                }
            }
            "record_declaration" => {
                let symbol = self.extract_record(node, source, file_path, package_name, parent_id)?;
                let symbol_id = symbol.id.clone();
                symbols.push(symbol);

                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.walk_tree(child, source, file_path, package_name, Some(&symbol_id), symbols, edges)?;
                }
            }
            "method_declaration" => {
                let symbol = self.extract_method(node, source, file_path, package_name, parent_id)?;
                let symbol_id = symbol.id.clone();
                symbols.push(symbol);

                // Extract call edges and param/return type edges
                self.extract_method_edges(node, source, file_path, &symbol_id, edges)?;

                // Extract parameters
                self.extract_parameters(node, source, file_path, package_name, &symbol_id, symbols)?;
            }
            "constructor_declaration" => {
                let symbol = self.extract_constructor(node, source, file_path, package_name, parent_id)?;
                let symbol_id = symbol.id.clone();
                symbols.push(symbol);

                self.extract_method_edges(node, source, file_path, &symbol_id, edges)?;
                self.extract_parameters(node, source, file_path, package_name, &symbol_id, symbols)?;
            }
            "field_declaration" => {
                let field_symbols = self.extract_fields(node, source, file_path, package_name, parent_id)?;
                for symbol in field_symbols {
                    symbols.push(symbol);
                }
            }
            "import_declaration" => {
                if let Some(edge) = self.extract_import(node, source, file_path, parent_id) {
                    edges.push(edge);
                }
            }
            _ => {
                // Continue walking
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.walk_tree(child, source, file_path, package_name, parent_id, symbols, edges)?;
                }
            }
        }
        Ok(())
    }

    fn extract_class(&self, node: Node, source: &str, file_path: &str, package_name: &Option<String>, parent_id: Option<&str>) -> Result<Symbol> {
        let name_node = node.child_by_field_name("name").context("Class missing name")?;
        let name = name_node.utf8_text(source.as_bytes())?;

        let fqn = if let Some(parent) = parent_id {
            // Nested class: parent FQN + nested name
            let parent_fqn = parent.split('#').next().unwrap_or(parent);
            format!("{}.{}", parent_fqn, name)
        } else {
            match package_name {
                Some(pkg) => format!("{}.{}", pkg, name),
                None => name.to_string(),
            }
        };

        let start_line = node.start_position().row as u32 + 1;
        let end_line = node.end_position().row as u32 + 1;

        // Extract javadoc
        let (javadoc, javadoc_summary) = self.extract_javadoc(node, source);

        let content = node.utf8_text(source.as_bytes())?;
        let content_hash = hash_content(content);

        let id = format!("{}#{}", fqn, &content_hash[..8]);

        Ok(Symbol {
            id,
            fqn,
            kind: SymbolKind::Class,
            file_path: file_path.to_string(),
            start_line,
            end_line,
            signature: Some(format!("class {}", name)),
            javadoc,
            javadoc_summary,
            parent_id: parent_id.map(|s| s.to_string()),
            package_name: package_name.clone(),
            content_hash,
        })
    }

    fn extract_interface(&self, node: Node, source: &str, file_path: &str, package_name: &Option<String>, parent_id: Option<&str>) -> Result<Symbol> {
        let name_node = node.child_by_field_name("name").context("Interface missing name")?;
        let name = name_node.utf8_text(source.as_bytes())?;

        let fqn = if let Some(parent) = parent_id {
            let parent_fqn = parent.split('#').next().unwrap_or(parent);
            format!("{}.{}", parent_fqn, name)
        } else {
            match package_name {
                Some(pkg) => format!("{}.{}", pkg, name),
                None => name.to_string(),
            }
        };

        let start_line = node.start_position().row as u32 + 1;
        let end_line = node.end_position().row as u32 + 1;

        let (javadoc, javadoc_summary) = self.extract_javadoc(node, source);

        let content = node.utf8_text(source.as_bytes())?;
        let content_hash = hash_content(content);

        let id = format!("{}#{}", fqn, &content_hash[..8]);

        Ok(Symbol {
            id,
            fqn,
            kind: SymbolKind::Interface,
            file_path: file_path.to_string(),
            start_line,
            end_line,
            signature: Some(format!("interface {}", name)),
            javadoc,
            javadoc_summary,
            parent_id: parent_id.map(|s| s.to_string()),
            package_name: package_name.clone(),
            content_hash,
        })
    }

    fn extract_enum(&self, node: Node, source: &str, file_path: &str, package_name: &Option<String>, parent_id: Option<&str>) -> Result<Symbol> {
        let name_node = node.child_by_field_name("name").context("Enum missing name")?;
        let name = name_node.utf8_text(source.as_bytes())?;

        let fqn = if let Some(parent) = parent_id {
            let parent_fqn = parent.split('#').next().unwrap_or(parent);
            format!("{}.{}", parent_fqn, name)
        } else {
            match package_name {
                Some(pkg) => format!("{}.{}", pkg, name),
                None => name.to_string(),
            }
        };

        let start_line = node.start_position().row as u32 + 1;
        let end_line = node.end_position().row as u32 + 1;

        let (javadoc, javadoc_summary) = self.extract_javadoc(node, source);

        let content = node.utf8_text(source.as_bytes())?;
        let content_hash = hash_content(content);

        let id = format!("{}#{}", fqn, &content_hash[..8]);

        Ok(Symbol {
            id,
            fqn,
            kind: SymbolKind::Enum,
            file_path: file_path.to_string(),
            start_line,
            end_line,
            signature: Some(format!("enum {}", name)),
            javadoc,
            javadoc_summary,
            parent_id: parent_id.map(|s| s.to_string()),
            package_name: package_name.clone(),
            content_hash,
        })
    }

    fn extract_record(&self, node: Node, source: &str, file_path: &str, package_name: &Option<String>, parent_id: Option<&str>) -> Result<Symbol> {
        let name_node = node.child_by_field_name("name").context("Record missing name")?;
        let name = name_node.utf8_text(source.as_bytes())?;

        let fqn = if let Some(parent) = parent_id {
            let parent_fqn = parent.split('#').next().unwrap_or(parent);
            format!("{}.{}", parent_fqn, name)
        } else {
            match package_name {
                Some(pkg) => format!("{}.{}", pkg, name),
                None => name.to_string(),
            }
        };

        let start_line = node.start_position().row as u32 + 1;
        let end_line = node.end_position().row as u32 + 1;

        let (javadoc, javadoc_summary) = self.extract_javadoc(node, source);

        let content = node.utf8_text(source.as_bytes())?;
        let content_hash = hash_content(content);

        let id = format!("{}#{}", fqn, &content_hash[..8]);

        Ok(Symbol {
            id,
            fqn,
            kind: SymbolKind::Record,
            file_path: file_path.to_string(),
            start_line,
            end_line,
            signature: Some(format!("record {}", name)),
            javadoc,
            javadoc_summary,
            parent_id: parent_id.map(|s| s.to_string()),
            package_name: package_name.clone(),
            content_hash,
        })
    }

    fn extract_method(&self, node: Node, source: &str, file_path: &str, package_name: &Option<String>, parent_id: Option<&str>) -> Result<Symbol> {
        let name_node = node.child_by_field_name("name").context("Method missing name")?;
        let name = name_node.utf8_text(source.as_bytes())?;

        // Build FQN: package.Parent.method or package.method or just method
        let fqn = if let Some(parent) = parent_id {
            // Extract parent FQN from parent_id (format: FQN#hash)
            let parent_fqn = parent.split('#').next().unwrap_or(parent);
            format!("{}.{}", parent_fqn, name)
        } else {
            match package_name {
                Some(pkg) => format!("{}.{}", pkg, name),
                None => name.to_string(),
            }
        };

        let start_line = node.start_position().row as u32 + 1;
        let end_line = node.end_position().row as u32 + 1;

        // Build signature
        let signature = self.build_method_signature(node, source);

        let (javadoc, javadoc_summary) = self.extract_javadoc(node, source);

        let content = node.utf8_text(source.as_bytes())?;
        let content_hash = hash_content(content);

        let id = format!("{}#{}", fqn, &content_hash[..8]);

        Ok(Symbol {
            id,
            fqn,
            kind: SymbolKind::Method,
            file_path: file_path.to_string(),
            start_line,
            end_line,
            signature,
            javadoc,
            javadoc_summary,
            parent_id: parent_id.map(|s| s.to_string()),
            package_name: package_name.clone(),
            content_hash,
        })
    }

    fn extract_constructor(&self, node: Node, source: &str, file_path: &str, package_name: &Option<String>, parent_id: Option<&str>) -> Result<Symbol> {
        let name_node = node.child_by_field_name("name").context("Constructor missing name")?;
        let name = name_node.utf8_text(source.as_bytes())?;

        let fqn = if let Some(parent) = parent_id {
            let parent_fqn = parent.split('#').next().unwrap_or(parent);
            format!("{}.{}", parent_fqn, name)
        } else {
            match package_name {
                Some(pkg) => format!("{}.{}", pkg, name),
                None => name.to_string(),
            }
        };

        let start_line = node.start_position().row as u32 + 1;
        let end_line = node.end_position().row as u32 + 1;

        let signature = self.build_constructor_signature(node, source);

        let (javadoc, javadoc_summary) = self.extract_javadoc(node, source);

        let content = node.utf8_text(source.as_bytes())?;
        let content_hash = hash_content(content);

        let id = format!("{}#{}", fqn, &content_hash[..8]);

        Ok(Symbol {
            id,
            fqn,
            kind: SymbolKind::Constructor,
            file_path: file_path.to_string(),
            start_line,
            end_line,
            signature,
            javadoc,
            javadoc_summary,
            parent_id: parent_id.map(|s| s.to_string()),
            package_name: package_name.clone(),
            content_hash,
        })
    }

    fn extract_fields(&self, node: Node, source: &str, file_path: &str, package_name: &Option<String>, parent_id: Option<&str>) -> Result<Vec<Symbol>> {
        let mut fields = Vec::new();
        let mut cursor = node.walk();

        // Find variable_declarator nodes
        for child in node.children(&mut cursor) {
            if child.kind() == "variable_declarator" {
                if let Some(name_node) = child.child_by_field_name("name") {
                    let name = name_node.utf8_text(source.as_bytes())?;

                    let fqn = if let Some(parent) = parent_id {
                        let parent_fqn = parent.split('#').next().unwrap_or(parent);
                        format!("{}.{}", parent_fqn, name)
                    } else {
                        match package_name {
                            Some(pkg) => format!("{}.{}", pkg, name),
                            None => name.to_string(),
                        }
                    };

                    let start_line = child.start_position().row as u32 + 1;
                    let end_line = child.end_position().row as u32 + 1;

                    let signature = child.utf8_text(source.as_bytes())?.to_string();
                    let content_hash = hash_content(&signature);
                    let id = format!("{}#{}", fqn, &content_hash[..8]);

                    fields.push(Symbol {
                        id,
                        fqn,
                        kind: SymbolKind::Field,
                        file_path: file_path.to_string(),
                        start_line,
                        end_line,
                        signature: Some(signature),
                        javadoc: None,
                        javadoc_summary: None,
                        parent_id: parent_id.map(|s| s.to_string()),
                        package_name: package_name.clone(),
                        content_hash,
                    });
                }
            }
        }

        Ok(fields)
    }

    fn extract_parameters(&self, node: Node, source: &str, file_path: &str, package_name: &Option<String>, method_id: &str, symbols: &mut Vec<Symbol>) -> Result<()> {
        let params_node = node.child_by_field_name("parameters");
        if let Some(params) = params_node {
            let mut cursor = params.walk();
            for child in params.children(&mut cursor) {
                if child.kind() == "formal_parameter" {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        let name = name_node.utf8_text(source.as_bytes())?;

                        let method_fqn = method_id.split('#').next().unwrap_or(method_id);
                        let fqn = format!("{}.{}", method_fqn, name);

                        let start_line = child.start_position().row as u32 + 1;
                        let end_line = child.end_position().row as u32 + 1;

                        let signature = child.utf8_text(source.as_bytes())?.to_string();
                        let content_hash = hash_content(&signature);
                        let id = format!("{}#{}", fqn, &content_hash[..8]);

                        symbols.push(Symbol {
                            id,
                            fqn,
                            kind: SymbolKind::Param,
                            file_path: file_path.to_string(),
                            start_line,
                            end_line,
                            signature: Some(signature),
                            javadoc: None,
                            javadoc_summary: None,
                            parent_id: Some(method_id.to_string()),
                            package_name: package_name.clone(),
                            content_hash,
                        });
                    }
                }
            }
        }
        Ok(())
    }

    fn extract_import(&self, node: Node, source: &str, file_path: &str, source_id: Option<&str>) -> Option<Edge> {
        let name_node = node.child_by_field_name("name")?;
        let name = name_node.utf8_text(source.as_bytes()).ok()?;

        let line_number = node.start_position().row as u32 + 1;

        Some(Edge {
            source_id: source_id.unwrap_or("").to_string(),
            target_id: None,
            target_fqn: name.to_string(),
            edge_type: EdgeType::Import,
            confidence: Confidence::High,
            file_path: file_path.to_string(),
            line_number,
        })
    }

    fn extract_inheritance_edges(&self, node: Node, source: &str, file_path: &str, source_id: &str, edges: &mut Vec<Edge>) -> Result<()> {
        let line_number = node.start_position().row as u32 + 1;

        // Check for extends
        if let Some(extends_node) = node.child_by_field_name("superclass") {
            let mut target_fqn = extends_node.utf8_text(source.as_bytes())?.to_string();
            // Remove "extends " prefix if present
            if let Some(stripped) = target_fqn.strip_prefix("extends ") {
                target_fqn = stripped.to_string();
            }
            edges.push(Edge {
                source_id: source_id.to_string(),
                target_id: None,
                target_fqn,
                edge_type: EdgeType::Extends,
                confidence: Confidence::High,
                file_path: file_path.to_string(),
                line_number,
            });
        }

        // Check for interfaces (implements)
        if let Some(interfaces_node) = node.child_by_field_name("interfaces") {
            let mut cursor = interfaces_node.walk();
            for child in interfaces_node.children(&mut cursor) {
                if child.kind() == "type_list" || child.kind() == "interface_type" {
                    let mut target_fqn = child.utf8_text(source.as_bytes())?.to_string();
                    // Remove "implements " prefix if present
                    if let Some(stripped) = target_fqn.strip_prefix("implements ") {
                        target_fqn = stripped.to_string();
                    }
                    edges.push(Edge {
                        source_id: source_id.to_string(),
                        target_id: None,
                        target_fqn,
                        edge_type: EdgeType::Implements,
                        confidence: Confidence::High,
                        file_path: file_path.to_string(),
                        line_number,
                    });
                }
            }
        }

        Ok(())
    }

    fn extract_method_edges(&self, node: Node, source: &str, file_path: &str, source_id: &str, edges: &mut Vec<Edge>) -> Result<()> {
        // Extract return type edge
        if let Some(return_type) = node.child_by_field_name("type") {
            let target_fqn = return_type.utf8_text(source.as_bytes())?.to_string();
            edges.push(Edge {
                source_id: source_id.to_string(),
                target_id: None,
                target_fqn,
                edge_type: EdgeType::ReturnType,
                confidence: Confidence::Medium,
                file_path: file_path.to_string(),
                line_number: node.start_position().row as u32 + 1,
            });
        }

        // Extract param type edges
        if let Some(params_node) = node.child_by_field_name("parameters") {
            let mut cursor = params_node.walk();
            for child in params_node.children(&mut cursor) {
                if child.kind() == "formal_parameter" {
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

        // Extract method call edges from body
        if let Some(body) = node.child_by_field_name("body") {
            self.extract_call_edges(body, source, file_path, source_id, edges)?;
        }

        Ok(())
    }

    fn extract_call_edges(&self, node: Node, source: &str, file_path: &str, source_id: &str, edges: &mut Vec<Edge>) -> Result<()> {
        if node.kind() == "method_invocation" {
            if let Some(name_node) = node.child_by_field_name("name") {
                let method_name = name_node.utf8_text(source.as_bytes())?;

                // Try to get the object/qualifier
                let target_fqn = if let Some(object) = node.child_by_field_name("object") {
                    let obj_text = object.utf8_text(source.as_bytes())?;
                    format!("{}.{}", obj_text, method_name)
                } else {
                    method_name.to_string()
                };

                edges.push(Edge {
                    source_id: source_id.to_string(),
                    target_id: None,
                    target_fqn,
                    edge_type: EdgeType::Call,
                    confidence: Confidence::Medium,
                    file_path: file_path.to_string(),
                    line_number: node.start_position().row as u32 + 1,
                });
            }
        }

        if node.kind() == "object_creation_expression" {
            if let Some(type_node) = node.child_by_field_name("type") {
                let target_fqn = type_node.utf8_text(source.as_bytes())?.to_string();
                edges.push(Edge {
                    source_id: source_id.to_string(),
                    target_id: None,
                    target_fqn,
                    edge_type: EdgeType::New,
                    confidence: Confidence::High,
                    file_path: file_path.to_string(),
                    line_number: node.start_position().row as u32 + 1,
                });
            }
        }

        // Recursively walk children
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.extract_call_edges(child, source, file_path, source_id, edges)?;
        }

        Ok(())
    }

    fn build_method_signature(&self, node: Node, source: &str) -> Option<String> {
        // Extract modifiers, return type, name, and parameters
        let mut parts = Vec::new();

        // Modifiers
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "modifiers" {
                if let Ok(mod_text) = child.utf8_text(source.as_bytes()) {
                    parts.push(mod_text.trim().to_string());
                }
            }
        }

        // Return type
        if let Some(type_node) = node.child_by_field_name("type") {
            if let Ok(type_text) = type_node.utf8_text(source.as_bytes()) {
                parts.push(type_text.to_string());
            }
        }

        // Name
        if let Some(name_node) = node.child_by_field_name("name") {
            if let Ok(name_text) = name_node.utf8_text(source.as_bytes()) {
                parts.push(name_text.to_string());
            }
        }

        // Parameters
        if let Some(params_node) = node.child_by_field_name("parameters") {
            if let Ok(params_text) = params_node.utf8_text(source.as_bytes()) {
                parts.push(params_text.to_string());
            }
        }

        if parts.is_empty() {
            None
        } else {
            Some(parts.join(" "))
        }
    }

    fn build_constructor_signature(&self, node: Node, source: &str) -> Option<String> {
        let mut parts = Vec::new();

        // Modifiers
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "modifiers" {
                if let Ok(mod_text) = child.utf8_text(source.as_bytes()) {
                    parts.push(mod_text.trim().to_string());
                }
            }
        }

        // Name
        if let Some(name_node) = node.child_by_field_name("name") {
            if let Ok(name_text) = name_node.utf8_text(source.as_bytes()) {
                parts.push(name_text.to_string());
            }
        }

        // Parameters
        if let Some(params_node) = node.child_by_field_name("parameters") {
            if let Ok(params_text) = params_node.utf8_text(source.as_bytes()) {
                parts.push(params_text.to_string());
            }
        }

        if parts.is_empty() {
            None
        } else {
            Some(parts.join(" "))
        }
    }

    fn extract_javadoc(&self, node: Node, source: &str) -> (Option<String>, Option<String>) {
        // Look for block_comment nodes before this declaration
        // tree-sitter-java uses "block_comment" for /** */ comments
        let mut prev = node.prev_named_sibling();
        while let Some(sibling) = prev {
            if sibling.kind() == "block_comment" || sibling.kind() == "comment" {
                if let Ok(text) = sibling.utf8_text(source.as_bytes()) {
                    if text.starts_with("/**") {
                        let summary = text
                            .lines()
                            .skip(1)
                            .map(|l| l.trim().trim_start_matches('*').trim())
                            .find(|l| !l.is_empty() && !l.starts_with("@") && !l.starts_with("*/"))
                            .map(|s| s.to_string());
                        return (Some(text.to_string()), summary);
                    }
                }
                // If it's a non-javadoc comment, stop looking
                break;
            }
            // Skip non-comment named siblings (like annotations)
            if sibling.is_named() && sibling.kind() != "modifiers" {
                break;
            }
            prev = sibling.prev_named_sibling();
        }
        (None, None)
    }
}

impl SourceParser for JavaParser {
    fn language(&self) -> &'static str {
        "java"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["java"]
    }

    fn parse_file(&mut self, rel_path: &str, source: &str) -> Result<(Vec<Symbol>, Vec<Edge>)> {
        let tree = self.parser.parse(source, None).context("Failed to parse Java file")?;
        let root = tree.root_node();

        // Extract package name
        let package_name = self.extract_package(root, source);

        let mut symbols = Vec::new();
        let mut edges = Vec::new();

        // Walk the tree and extract symbols
        self.walk_tree(root, source, rel_path, &package_name, None, &mut symbols, &mut edges)?;

        Ok((symbols, edges))
    }

    fn verify_snippet(&self, source: &str) -> Result<Vec<VerificationError>> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_java::LANGUAGE.into())
            .context("Failed to set Java language")?;

        // Wrap in a generic method with Object return type to accept any return statement
        let wrapped = format!("class __Verify {{ Object __m() {{ {} }} }}", source);
        let tree = parser.parse(&wrapped, None).context("Failed to parse")?;

        let mut errors = Vec::new();
        collect_errors(tree.root_node(), &mut errors);

        Ok(errors)
    }

    fn verify_file(&self, source: &str) -> Result<Vec<VerificationError>> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_java::LANGUAGE.into())
            .context("Failed to set Java language")?;
        let tree = parser.parse(source, None).context("Failed to parse")?;
        let mut errors = Vec::new();
        collect_errors(tree.root_node(), &mut errors);
        Ok(errors)
    }

    fn edit_spans(&self, source: &str, symbol: &Symbol) -> Result<Option<EditSpans>> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_java::LANGUAGE.into())
            .context("Failed to set Java language")?;
        let tree = parser.parse(source, None).context("Failed to parse")?;

        let target_row = (symbol.start_line - 1) as usize;
        let target_end_row = (symbol.end_line - 1) as usize;
        let simple_name = symbol.fqn.rsplit('.').next().unwrap_or(&symbol.fqn);

        const DECL_KINDS: &[&str] = &[
            "method_declaration",
            "constructor_declaration",
            "class_declaration",
            "interface_declaration",
            "enum_declaration",
            "record_declaration",
            "annotation_type_declaration",
        ];
        const TYPE_KINDS: &[&str] = &[
            "class_declaration",
            "interface_declaration",
            "enum_declaration",
            "record_declaration",
            "annotation_type_declaration",
        ];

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

        // Include an immediately adjacent javadoc comment in `full`.
        // tree-sitter-java uses "block_comment" for /** */ comments.
        let mut full_start = node.start_byte();
        if let Some(prev) = node.prev_named_sibling() {
            if matches!(prev.kind(), "comment" | "block_comment")
                && doc_comment_adjacent(prev, node, source)
            {
                if let Ok(text) = prev.utf8_text(source.as_bytes()) {
                    if text.trim_start().starts_with("/**") {
                        full_start = prev.start_byte();
                    }
                }
            }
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
