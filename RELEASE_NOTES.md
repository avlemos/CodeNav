## CodeNav v0.1.0 — structural code interface for LLM agents

Query and edit Java, Rust, and Python codebases at the symbol level instead
of grep + reading whole files.

### Features

- Symbol-level indexing (tree-sitter) into SQLite: search, outline, expand,
  deps, impact, verify
- LSP enrichment via rust-analyzer / JDT LS / pyright for accurate edges,
  rename, and typecheck
- Safe AST edits (`codenav_edit`) with parse checks, dry-run by default
- Watch daemon for incremental reindexing
- MCP server (stdio) with config snippets for Vibe / Claude Code
- Token-efficient exploration: symbol cards + elided outlines instead of
  grep/cat

### Installation

Download the prebuilt binary for your platform (macOS or Linux, attached to
this release) and place it on your PATH, or build from source:

```bash
git clone https://github.com/avlemos/CodeNav.git
cd CodeNav
cargo build --release
```

### MCP configuration (Vibe example)

```json
{
  "mcpServers": {
    "codenav": {
      "command": "/path/to/codenav",
      "args": ["serve", "--repo", "/path/to/your/repo", "--watch"]
    }
  }
}
```

Full documentation: see `README.md` in this repository.
