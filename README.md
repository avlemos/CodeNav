# CodeNav

![CI](https://github.com/avlemos/CodeNav/actions/workflows/ci.yml/badge.svg)

Structural code interface for LLM agents. Query and edit codebases at the symbol level instead of grep + reading whole files.

![CodeNav demo: index, search, outline, expand, deps, impact, verify, edit, rename, typecheck, watch](docs/demo.gif)

*Demo on the fixture repo — JSON output abbreviated for readability.*

**Supported languages:** Java, Python, Rust. The parser architecture is plugin-based (`SourceParser` trait + extension registry) — adding a language only requires a new tree-sitter grammar and parser implementation.

## Features

- **Symbol-level indexing** — classes, interfaces, records, enums, methods, constructors, fields, params
- **Polyglot repos** — Java, Python, and Rust files indexed in one pass, auto-detected by extension
- **Docstring/Javadoc extraction** — summaries included in search results
- **Call/import/dependency edges** — transitive closure queries
- **Incremental reindexing** — fast updates on file changes
- **MCP server** — stdio transport for LLM agent integration
- **Syntax verification** — check if proposed edits parse correctly (per-language)

## Why CodeNav? Token efficiency for agents

Exploring code with grep/cat pulls whole files and match dumps into the
agent's context — typically **600–1,500 tokens per file**. CodeNav returns
compact symbol cards and elided outlines instead: **~150–400 tokens per
exploration step (~70–80% fewer)**, fetching full source only via
`codenav_expand` when an edit actually requires it.

| Approach | Tokens per file exploration |
|---|---|
| grep + cat | 600–1,500 |
| codenav_search + codenav_outline | 150–400 |

On long-running sessions this keeps the context window focused on the task
instead of on file contents.

## Quick Start

### Build

```bash
cargo build --release
```

### Index a repository

```bash
codenav index /path/to/java/repo
```

### Index with LSP enrichment (v1)

```bash
# Rust: accurate, high-confidence call edges via rust-analyzer
codenav index /path/to/repo --lsp --full
```

LSP enrichment runs at index time and can take minutes on large repos
(the workspace load plus one references request per function). Backends:
Rust (rust-analyzer), Java (JDT LS), and Python (pyright). On a 3,815-file
multi-module Maven repo, a FULL LSP index takes ~1 hour — use incremental
`codenav index --lsp` (changed files only) or `--watch --lsp` in practice.

### Watch mode (daemon)

Keep the index up to date while you edit — new, modified, and deleted
files are picked up automatically (incremental reindex per scan):

```bash
# Standalone daemon (Ctrl-C to stop)
codenav watch /path/to/repo --db .codenav/index.db --interval-ms 2000

# Or let the MCP server watch automatically (background thread,
# second SQLite connection — WAL mode allows concurrent access)
codenav serve --repo /path/to/repo --db .codenav/index.db --watch
```

### LSP backend setup (v1)

- **Rust**: `rustup component add rust-analyzer`
- **Java**: JDT LS 1.60+ requires **Java 21+**. Install JDT LS and a JDK:
  ```bash
  # Java 21 (Homebrew Formula, no sudo)
  brew install openjdk@21
  # JDT LS server
  mkdir -p ~/.local/share/codenav/jdtls
  curl -sL -o /tmp/jdtls.tar.gz \
    https://download.eclipse.org/jdtls/milestones/1.60.0/jdt-language-server-1.60.0-202606262232.tar.gz
  tar xzf /tmp/jdtls.tar.gz -C ~/.local/share/codenav/jdtls
  ```
  Overrides: `CODENAV_JAVA` (java executable), `CODENAV_JDTLS_HOME`
  (JDT LS install dir). Java projects need a `pom.xml` or `build.gradle`
  for JDT LS to import them.
- **Python**: pyright (npm):
  ```bash
  npm install --prefix ~/.local/share/codenav/pyright pyright
  ```
  Override: `CODENAV_PYRIGHT` (path to the pyright-langserver binary).
  Python projects should have a `pyrightconfig.json` so imports resolve
  (see `test/fixtures/python-repo` for an example).

### Search symbols

```bash
codenav search "parseConfig" --kind method
codenav search "User" --package com.example
```

### Start MCP server

```bash
codenav serve --repo /path/to/java/repo
```

## MCP Client Configuration

### Vibe Code

Add to your MCP settings:

```json
{
  "mcpServers": {
    "codenav": {
      "command": "/path/to/codenav/target/release/codenav",
      "args": ["serve", "--repo", "/path/to/java/repo"]
    }
  }
}
```

### Claude Code

```json
{
  "mcpServers": {
    "codenav": {
      "command": "/path/to/codenav/target/release/codenav",
      "args": ["serve", "--repo", "/path/to/java/repo"]
    }
  }
}
```

## Available Tools

| Tool | Description |
|------|-------------|
| `codenav_index` | Index a repo path (use CLI: `codenav index <path>`) |
| `codenav_search` | Search symbols by query, kind, package |
| `codenav_outline` | Get class/interface interface with bodies elided |
| `codenav_expand` | Get full source spans for symbol IDs |
| `codenav_deps` | Transitive call/import closure |
| `codenav_impact` | What breaks if a symbol changes (callers, inheritance, tests) |
| `codenav_rename` | Rename a symbol and update all references via LSP (dry run by default) |
| `codenav_edit` | AST edit ops (replace_body, insert_method, delete_method, rename) with parse check |
| `codenav_typecheck` | Semantic errors for a whole file via LSP diagnostics (Rust, Java + Python) |
| `codenav_verify` | Check if proposed edit parses (syntax only) |

## For LLM agents

For code exploration (Java, Python, or Rust), use the CodeNav MCP tools
(`codenav_search`, `codenav_outline`, `codenav_expand`, `codenav_deps`,
`codenav_impact`) instead of grep/sed/cat — they return symbol-level
results (FQNs, source spans, signatures) rather than raw text matches.
Use `codenav_impact` to see what breaks if you change a symbol (most
meaningful on indexes built with `--lsp`, since reverse lookups need
resolved edges). Use `codenav_verify` to check that a proposed edit
parses in the target language. Use `codenav_rename` to rename a symbol
with caller fixing: it returns the LSP WorkspaceEdit as a dry run
(`apply: false`, the default) or writes the changes to disk
(`apply: true`). Rename and typecheck need the LSP backends above (Rust,
Java, and Python). Use
`codenav_edit` for AST-level edits: `replace_body` (new body, braces
included), `insert_method` (into a type), `delete_method` (reports affected
callers; call sites are never auto-modified), or `rename`. Every op is a
dry run unless `apply: true`, and the file is only written when the result
passes a whole-file parse check. After a write the index is incrementally
reindexed. Use `codenav_typecheck` (path or symbol id) for semantic
errors — type mismatches, unresolved names — via LSP diagnostics; it
complements `codenav_verify`, which checks syntax only.

## CLI Smoke Test

```bash
# Index the fixture repo
codenav index test/fixtures/java-repo

# Search for a symbol
codenav search parseConfig

# Search with filters
codenav search User --kind class --package com.example
```

## Architecture

```mermaid
flowchart LR
    J["Java (.java)"] --> TS["tree-sitter parsers"]
    R["Rust (.rs)"] --> TS
    P["Python (.py)"] --> TS
    TS --> DB[("SQLite DB<br/>symbols · edges · file_hashes")]
    LSP["LSP enrichment<br/>rust-analyzer · JDT LS · pyright"] --> DB
    W["watch daemon<br/>incremental reindex"] --> DB
    DB --> MCP["MCP server (stdio)<br/>search · outline · expand · deps · impact<br/>rename · edit · typecheck · verify"]
```

## Database Schema

See [docs/design.md](docs/design.md) for the full schema design.

### Tables

- **symbols** — All discovered symbols (classes, methods, fields, etc.)
- **edges** — Relationships between symbols (calls, imports, extends, etc.)
- **file_hashes** — File mtime + content hash for incremental indexing

## Testing

```bash
cargo test
```

Tests cover: nested classes, generics, enums, records, interfaces with default methods, javadoc, multi-module layout.

## Project Structure

```
├── src/
│   ├── main.rs          # CLI entry point
│   ├── lib.rs           # Library root
│   ├── models.rs        # Data models (Symbol, Edge, etc.)
│   ├── db.rs            # SQLite database layer
│   ├── parser/          # Language-agnostic parsing (trait + registry)
│   │   ├── mod.rs       #   SourceParser trait, ParserRegistry
│   │   ├── java.rs      #   Java parser (tree-sitter-java)
│   │   ├── python.rs    #   Python parser (tree-sitter-python)
│   │   └── rust.rs      #   Rust parser (tree-sitter-rust)
│   ├── indexer.rs       # Indexing orchestration
│   └── mcp/
│       ├── mod.rs
│       ├── server.rs    # MCP stdio server
│       └── tools.rs     # MCP tool implementations
├── test/fixtures/
│   └── java-repo/       # Synthetic Java fixture repo
├── tests/
│   └── integration.rs   # Integration tests
└── docs/
    ├── design.md        # Design documentation
    └── demo.gif         # Demo animation
```

## Performance Targets

- Full index of 5k-file repo: < 60 seconds
- Incremental reindex: < 1 second

## License

MIT
