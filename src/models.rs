use serde::{Deserialize, Serialize};

/// Symbol kinds discovered in source files.
///
/// The common kinds are enum variants for type safety; `Other` allows
/// language-specific kinds from parsers that don't fit the common set.
/// Serializes as a plain string either way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SymbolKind {
    Class,
    Interface,
    Enum,
    Record,
    Method,
    Constructor,
    Field,
    Param,
    Package,
    /// Language-specific kind not in the common set (e.g. "trait", "module").
    Other(String),
}

impl SymbolKind {
    pub fn as_str(&self) -> &str {
        match self {
            SymbolKind::Class => "class",
            SymbolKind::Interface => "interface",
            SymbolKind::Enum => "enum",
            SymbolKind::Record => "record",
            SymbolKind::Method => "method",
            SymbolKind::Constructor => "constructor",
            SymbolKind::Field => "field",
            SymbolKind::Param => "param",
            SymbolKind::Package => "package",
            SymbolKind::Other(s) => s.as_str(),
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "class" => Some(SymbolKind::Class),
            "interface" => Some(SymbolKind::Interface),
            "enum" => Some(SymbolKind::Enum),
            "record" => Some(SymbolKind::Record),
            "method" => Some(SymbolKind::Method),
            "constructor" => Some(SymbolKind::Constructor),
            "field" => Some(SymbolKind::Field),
            "param" => Some(SymbolKind::Param),
            "package" => Some(SymbolKind::Package),
            _ => None,
        }
    }

    /// Like `from_str`, but unknown kinds become `Other` instead of `None`.
    pub fn from_str_lossy(s: &str) -> Self {
        Self::from_str(s).unwrap_or_else(|| SymbolKind::Other(s.to_string()))
    }
}

impl Serialize for SymbolKind {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for SymbolKind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Ok(SymbolKind::from_str_lossy(&s))
    }
}

/// Resolution confidence for edges
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum Confidence {
    High,
    Medium,
    Low,
}

impl Confidence {
    pub fn as_str(&self) -> &str {
        match self {
            Confidence::High => "high",
            Confidence::Medium => "medium",
            Confidence::Low => "low",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "high" => Some(Confidence::High),
            "medium" => Some(Confidence::Medium),
            "low" => Some(Confidence::Low),
            _ => None,
        }
    }
}

/// Edge types between symbols
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum EdgeType {
    Call,
    Import,
    Extends,
    Implements,
    FieldAccess,
    ParamType,
    ReturnType,
    New,
}

impl EdgeType {
    pub fn as_str(&self) -> &str {
        match self {
            EdgeType::Call => "call",
            EdgeType::Import => "import",
            EdgeType::Extends => "extends",
            EdgeType::Implements => "implements",
            EdgeType::FieldAccess => "field_access",
            EdgeType::ParamType => "param_type",
            EdgeType::ReturnType => "return_type",
            EdgeType::New => "new",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "call" => Some(EdgeType::Call),
            "import" => Some(EdgeType::Import),
            "extends" => Some(EdgeType::Extends),
            "implements" => Some(EdgeType::Implements),
            "field_access" => Some(EdgeType::FieldAccess),
            "param_type" => Some(EdgeType::ParamType),
            "return_type" => Some(EdgeType::ReturnType),
            "new" => Some(EdgeType::New),
            _ => None,
        }
    }
}

/// A symbol discovered in the codebase
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Symbol {
    pub id: String,
    pub fqn: String,
    pub kind: SymbolKind,
    pub file_path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub signature: Option<String>,
    pub javadoc: Option<String>,
    pub javadoc_summary: Option<String>,
    pub parent_id: Option<String>,
    pub package_name: Option<String>,
    pub content_hash: String,
}

/// An edge between symbols
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Edge {
    pub source_id: String,
    pub target_id: Option<String>,
    pub target_fqn: String,
    pub edge_type: EdgeType,
    pub confidence: Confidence,
    pub file_path: String,
    pub line_number: u32,
}

/// File hash record for incremental indexing
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileHash {
    pub file_path: String,
    pub mtime: i64,
    pub content_hash: String,
}

/// Search result symbol card
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolCard {
    pub id: String,
    pub fqn: String,
    pub kind: String,
    pub file: String,
    pub start_line: u32,
    pub end_line: u32,
    pub signature: Option<String>,
    pub javadoc_summary: Option<String>,
    pub call_count: u32,
}

/// Outline of a class/interface
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Outline {
    pub fqn: String,
    pub kind: String,
    pub file: String,
    pub imports: Vec<String>,
    pub superclass: Option<String>,
    pub interfaces: Vec<String>,
    pub members: Vec<MemberInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemberInfo {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub signature: Option<String>,
    pub line_count: u32,
}

/// Expanded source span
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpandedSpan {
    pub id: String,
    pub fqn: String,
    pub file: String,
    pub start_line: u32,
    pub end_line: u32,
    pub source: String,
}

/// Dependency closure result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Dependency {
    pub id: String,
    pub fqn: String,
    pub kind: String,
    pub depth: u32,
    pub edge_type: String,
}

/// Verification error
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationError {
    pub line: u32,
    pub column: u32,
    pub message: String,
}
