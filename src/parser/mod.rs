//! Language-agnostic parsing infrastructure.
//!
//! Each language implements [`SourceParser`]; [`ParserRegistry`] maps file
//! extensions to parser factories. Adding a language means: add the
//! tree-sitter grammar dependency, implement `SourceParser`, and register
//! it in `ParserRegistry::with_defaults` (or a custom registry).

pub mod java;
pub mod python;
pub mod rust;

use anyhow::Result;
use std::collections::HashMap;
use tree_sitter::Node;
use sha2::{Sha256, Digest};
use crate::models::{Symbol, Edge, VerificationError};

/// A parser for one programming language.
pub trait SourceParser: Send {
    /// Language identifier (e.g. "java", "python").
    fn language(&self) -> &'static str;

    /// File extensions handled by this parser (without dot, e.g. "java").
    fn extensions(&self) -> &'static [&'static str];

    /// Parse a source file into symbols and edges.
    /// `rel_path` is the path relative to the repo root; implementations
    /// use it to derive module/package names for FQNs.
    fn parse_file(&mut self, rel_path: &str, source: &str) -> Result<(Vec<Symbol>, Vec<Edge>)>;

    /// Check whether a proposed code snippet parses in this language.
    /// Returns syntax errors (empty = valid).
    fn verify_snippet(&self, source: &str) -> Result<Vec<VerificationError>>;
}

/// Factory function producing a new parser instance.
pub type ParserFactory = fn() -> Result<Box<dyn SourceParser>>;

/// Maps file extensions to parser factories.
pub struct ParserRegistry {
    factories: HashMap<&'static str, ParserFactory>,
}

impl ParserRegistry {
    /// Registry with all built-in languages (Java, Python).
    pub fn with_defaults() -> Self {
        let mut registry = ParserRegistry {
            factories: HashMap::new(),
        };
        registry.register("java", java::create_parser);
        registry.register("py", python::create_parser);
        registry.register("rs", rust::create_parser);
        registry
    }

    pub fn register(&mut self, extension: &'static str, factory: ParserFactory) {
        self.factories.insert(extension, factory);
    }

    pub fn supports(&self, extension: &str) -> bool {
        self.factories.contains_key(extension)
    }

    pub fn create(&self, extension: &str) -> Result<Box<dyn SourceParser>> {
        match self.factories.get(extension) {
            Some(factory) => factory(),
            None => anyhow::bail!("No parser registered for extension '.{}'", extension),
        }
    }

    pub fn extensions(&self) -> Vec<&'static str> {
        self.factories.keys().copied().collect()
    }
}

/// SHA-256 hex digest of content, used for symbol IDs and file hashes.
pub fn hash_content(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    hex::encode(hasher.finalize())
}

/// Collect syntax errors from a parse tree (error or missing nodes).
pub(crate) fn collect_errors(node: Node, errors: &mut Vec<VerificationError>) {
    if node.is_error() || node.is_missing() {
        errors.push(VerificationError {
            line: node.start_position().row as u32 + 1,
            column: node.start_position().column as u32 + 1,
            message: format!("Syntax error: {}", node.kind()),
        });
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_errors(child, errors);
    }
}
