# CodeNav Design: Symbol & Edge Schema

## Overview

CodeNav builds a structural index of a Java codebase using tree-sitter-java for parsing and SQLite for storage. The index enables LLM agents to query code at the symbol level (classes, methods, fields) rather than grep + reading whole files.

## Design Principles

1. **All spans are 1-based lines** — consistent with editor/IDE conventions
2. **All IDs are FQNs + content hash** — never bare line numbers (stable across edits)
3. **Compact JSON responses** — long bodies only via `expand`
4. **Resolution confidence** — mark edges with confidence scores (high/medium/low)

## SQLite Schema

### `symbols` table

Stores all discovered symbols (classes, methods, fields, etc.)

```sql
CREATE TABLE symbols (
    id TEXT PRIMARY KEY,           -- FQN + content hash (e.g., "com.example.Foo.bar#abc123")
    fqn TEXT NOT NULL,              -- Fully Qualified Name (e.g., "com.example.Foo.bar")
    kind TEXT NOT NULL,             -- class, interface, enum, record, method, constructor, field, param
    file_path TEXT NOT NULL,        -- Relative path from repo root
    start_line INTEGER NOT NULL,    -- 1-based start line
    end_line INTEGER NOT NULL,      -- 1-based end line
    signature TEXT,                 -- Method/field signature (e.g., "public void bar(String x)")
    javadoc TEXT,                   -- Extracted javadoc comment
    javadoc_summary TEXT,           -- First line/sentence of javadoc
    parent_id TEXT,                 -- ID of parent symbol (e.g., class containing a method)
    package_name TEXT,              -- Package name
    content_hash TEXT NOT NULL,     -- Hash of the symbol's source content
    resolution_confidence TEXT      -- high/medium/low (for resolved references)
);

CREATE INDEX idx_symbols_fqn ON symbols(fqn);
CREATE INDEX idx_symbols_kind ON symbols(kind);
CREATE INDEX idx_symbols_file ON symbols(file_path);
CREATE INDEX idx_symbols_package ON symbols(package_name);
CREATE INDEX idx_symbols_parent ON symbols(parent_id);
```

### `edges` table

Stores relationships between symbols (calls, imports, extends, implements, etc.)

```sql
CREATE TABLE edges (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source_id TEXT NOT NULL,        -- ID of the source symbol
    target_id TEXT,                 -- ID of the target symbol (NULL if unresolved)
    target_fqn TEXT,                -- FQN of target (even if unresolved)
    edge_type TEXT NOT NULL,        -- call, import, extends, implements, field_access, param_type, return_type
    confidence TEXT NOT NULL,       -- high/medium/low
    file_path TEXT NOT NULL,        -- File where this edge originates
    line_number INTEGER NOT NULL    -- Line where this edge originates
);

CREATE INDEX idx_edges_source ON edges(source_id);
CREATE INDEX idx_edges_target ON edges(target_id);
CREATE INDEX idx_edges_type ON edges(edge_type);
```

### `file_hashes` table

Tracks file modification times and content hashes for incremental reindexing

```sql
CREATE TABLE file_hashes (
    file_path TEXT PRIMARY KEY,
    mtime INTEGER NOT NULL,         -- Unix timestamp (seconds)
    content_hash TEXT NOT NULL      -- Hash of file content
);
```

## Edge Types

| Edge Type | Description | Confidence |
|-----------|-------------|------------|
| `call` | Method invocation | high (qualified), medium (unqualified) |
| `import` | Import statement | high |
| `extends` | Class/interface inheritance | high |
| `implements` | Interface implementation | high |
| `field_access` | Field access via `.` | medium |
| `param_type` | Method parameter type reference | medium |
| `return_type` | Method return type reference | medium |
| `new` | Constructor invocation (`new Foo()`) | high |

## Symbol Kinds

| Kind | Description |
|------|-------------|
| `class` | Regular class declaration |
| `interface` | Interface declaration |
| `enum` | Enum declaration |
| `record` | Record declaration |
| `method` | Method declaration |
| `constructor` | Constructor declaration |
| `field` | Field declaration |
| `param` | Method parameter |
| `package` | Package declaration (implicit) |

## ID Format

IDs are constructed as: `{fqn}#{content_hash}`

Examples:
- `com.example.Foo#abc123def`
- `com.example.Foo.bar#def456ghi`
- `com.example.Foo.bar#param1#ghi789jkl`

The content hash ensures IDs change when the symbol's source changes, enabling cache invalidation.

## Span Format

All spans use 1-based line numbers:
- `start_line`: First line of the symbol (including javadoc if present)
- `end_line`: Last line of the symbol (including closing brace)

Example: A method spanning lines 10-25 has `start_line=10, end_line=25`.

## Resolution Confidence

Edges are marked with confidence based on how unambiguous the reference is:

- **high**: Fully qualified reference (e.g., `com.example.Foo.bar()`), explicit import
- **medium**: Unqualified reference that matches a unique symbol (e.g., `bar()` where only one `bar` exists)
- **low**: Unqualified reference with ambiguous matches (multiple candidates)

## Indexing Strategy

### Full Index
1. Walk the repo directory tree
2. For each `.java` file:
   - Parse with tree-sitter-java
   - Extract all symbols (classes, methods, fields, etc.)
   - Extract all edges (calls, imports, extends, etc.)
   - Compute content hashes
   - Store in SQLite
3. Record file mtime + hash in `file_hashes`

### Incremental Reindex
1. Compare current file mtime/hash against `file_hashes`
2. For changed files:
   - Remove old symbols/edges for that file
   - Re-parse and re-index
3. For new files: full index
4. For deleted files: remove symbols/edges

## Performance Targets

- Full index of 5k-file repo: < 60 seconds
- Incremental reindex: < 1 second

## MCP Tools

### `codenav_index`
Index a repo path. Supports incremental reindex.

**Input:** `{ repo_path: string, incremental?: boolean }`
**Output:** `{ indexed_files: number, new_symbols: number, new_edges: number, duration_ms: number }`

### `codenav_search`
Search symbols by query, kind, and/or package.

**Input:** `{ query: string, kind?: string, package?: string, limit?: number }`
**Output:** `{ results: [{ id, fqn, kind, file, start_line, end_line, signature, javadoc_summary, call_count }] }`

### `codenav_outline`
Get module/class interface with bodies elided.

**Input:** `{ path: string }` (file path or FQN)
**Output:** `{ fqn, kind, file, imports: string[], superclass?: string, interfaces: string[], members: [{ id, kind, name, signature, line_count }] }`

### `codenav_expand`
Return full source spans for given symbol IDs.

**Input:** `{ ids: string[] }`
**Output:** `{ results: [{ id, fqn, file, start_line, end_line, source }] }`

### `codenav_deps`
Transitive call/import closure.

**Input:** `{ id: string, direction: "callers"|"callees"|"imports"|"imported_by", max_depth: number }`
**Output:** `{ results: [{ id, fqn, kind, depth, edge_type }] }`

### `codenav_verify`
Check if a proposed edit parses correctly (syntax-only, no typecheck).

**Input:** `{ ids: string[], proposed_body: string }`
**Output:** `{ valid: boolean, errors: [{ line, column, message }] }`
