use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use crate::models::{Symbol, Edge, FileHash, SymbolKind, EdgeType, Confidence};

pub struct Database {
    conn: Connection,
}

impl Database {
    pub fn new(path: &str) -> Result<Self> {
        let conn = Connection::open(path).context("Failed to open database")?;
        let db = Database { conn };
        db.apply_pragmas()?;
        db.init_schema()?;
        Ok(db)
    }

    pub fn in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().context("Failed to open in-memory database")?;
        let db = Database { conn };
        db.init_schema()?;
        Ok(db)
    }

    /// Apply performance pragmas for fast bulk writes
    fn apply_pragmas(&self) -> Result<()> {
        self.conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA cache_size=-64000;
             PRAGMA temp_store=MEMORY;
             PRAGMA busy_timeout=5000;",
        ).context("Failed to apply pragmas")?;
        Ok(())
    }

    fn init_schema(&self) -> Result<()> {
        self.conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS symbols (
                id TEXT PRIMARY KEY,
                fqn TEXT NOT NULL,
                kind TEXT NOT NULL,
                file_path TEXT NOT NULL,
                start_line INTEGER NOT NULL,
                end_line INTEGER NOT NULL,
                signature TEXT,
                javadoc TEXT,
                javadoc_summary TEXT,
                parent_id TEXT,
                package_name TEXT,
                content_hash TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_symbols_fqn ON symbols(fqn);
            CREATE INDEX IF NOT EXISTS idx_symbols_kind ON symbols(kind);
            CREATE INDEX IF NOT EXISTS idx_symbols_file ON symbols(file_path);
            CREATE INDEX IF NOT EXISTS idx_symbols_package ON symbols(package_name);
            CREATE INDEX IF NOT EXISTS idx_symbols_parent ON symbols(parent_id);

            CREATE TABLE IF NOT EXISTS edges (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                source_id TEXT NOT NULL,
                target_id TEXT,
                target_fqn TEXT NOT NULL,
                edge_type TEXT NOT NULL,
                confidence TEXT NOT NULL,
                file_path TEXT NOT NULL,
                line_number INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_edges_source ON edges(source_id);
            CREATE INDEX IF NOT EXISTS idx_edges_target ON edges(target_id);
            CREATE INDEX IF NOT EXISTS idx_edges_type ON edges(edge_type);
            CREATE INDEX IF NOT EXISTS idx_edges_file ON edges(file_path);
            CREATE INDEX IF NOT EXISTS idx_edges_target_fqn ON edges(target_fqn);

            CREATE TABLE IF NOT EXISTS file_hashes (
                file_path TEXT PRIMARY KEY,
                mtime INTEGER NOT NULL,
                content_hash TEXT NOT NULL
            );
            "
        ).context("Failed to initialize schema")?;
        Ok(())
    }

    pub fn insert_symbol(&self, symbol: &Symbol) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO symbols (id, fqn, kind, file_path, start_line, end_line, signature, javadoc, javadoc_summary, parent_id, package_name, content_hash) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                symbol.id,
                symbol.fqn,
                symbol.kind.as_str(),
                symbol.file_path,
                symbol.start_line,
                symbol.end_line,
                symbol.signature,
                symbol.javadoc,
                symbol.javadoc_summary,
                symbol.parent_id,
                symbol.package_name,
                symbol.content_hash,
            ],
        ).context("Failed to insert symbol")?;
        Ok(())
    }

    pub fn insert_edge(&self, edge: &Edge) -> Result<()> {
        self.conn.execute(
            "INSERT INTO edges (source_id, target_id, target_fqn, edge_type, confidence, file_path, line_number) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                edge.source_id,
                edge.target_id,
                edge.target_fqn,
                edge.edge_type.as_str(),
                edge.confidence.as_str(),
                edge.file_path,
                edge.line_number,
            ],
        ).context("Failed to insert edge")?;
        Ok(())
    }

    /// Insert all data for a single file in one transaction.
    /// Replaces any existing data for that file first.
    pub fn insert_file_data(&self, file_path: &str, symbols: &[Symbol], edges: &[Edge], file_hash: &FileHash) -> Result<()> {
        self.conn.execute_batch("BEGIN IMMEDIATE TRANSACTION")?;
        let result = self.insert_file_data_inner(file_path, symbols, edges, file_hash);
        match result {
            Ok(()) => {
                self.conn.execute_batch("COMMIT")?;
                Ok(())
            }
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    fn insert_file_data_inner(&self, file_path: &str, symbols: &[Symbol], edges: &[Edge], file_hash: &FileHash) -> Result<()> {
        // Remove old data for this file
        self.conn.execute("DELETE FROM symbols WHERE file_path = ?1", params![file_path])?;
        self.conn.execute("DELETE FROM edges WHERE file_path = ?1", params![file_path])?;
        
        // Insert symbols
        {
            let mut stmt = self.conn.prepare(
                "INSERT OR REPLACE INTO symbols (id, fqn, kind, file_path, start_line, end_line, signature, javadoc, javadoc_summary, parent_id, package_name, content_hash) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)"
            )?;
            for symbol in symbols {
                stmt.execute(params![
                    symbol.id,
                    symbol.fqn,
                    symbol.kind.as_str(),
                    symbol.file_path,
                    symbol.start_line,
                    symbol.end_line,
                    symbol.signature,
                    symbol.javadoc,
                    symbol.javadoc_summary,
                    symbol.parent_id,
                    symbol.package_name,
                    symbol.content_hash,
                ])?;
            }
        }
        
        // Insert edges
        {
            let mut stmt = self.conn.prepare(
                "INSERT INTO edges (source_id, target_id, target_fqn, edge_type, confidence, file_path, line_number) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"
            )?;
            for edge in edges {
                stmt.execute(params![
                    edge.source_id,
                    edge.target_id,
                    edge.target_fqn,
                    edge.edge_type.as_str(),
                    edge.confidence.as_str(),
                    edge.file_path,
                    edge.line_number,
                ])?;
            }
        }
        
        // Upsert file hash
        self.conn.execute(
            "INSERT OR REPLACE INTO file_hashes (file_path, mtime, content_hash) VALUES (?1, ?2, ?3)",
            params![file_hash.file_path, file_hash.mtime, file_hash.content_hash],
        )?;
        
        Ok(())
    }

    /// Insert a batch of edges in a single transaction (used by LSP
    /// enrichment, which adds high-confidence edges after initial indexing).
    pub fn insert_edges_batch(&self, edges: &[Edge]) -> Result<()> {
        if edges.is_empty() {
            return Ok(());
        }
        self.conn.execute_batch("BEGIN IMMEDIATE TRANSACTION")?;
        let result = (|| -> Result<()> {
            let mut stmt = self.conn.prepare(
                "INSERT INTO edges (source_id, target_id, target_fqn, edge_type, confidence, file_path, line_number) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for edge in edges {
                stmt.execute(params![
                    edge.source_id,
                    edge.target_id,
                    edge.target_fqn,
                    edge.edge_type.as_str(),
                    edge.confidence.as_str(),
                    edge.file_path,
                    edge.line_number,
                ])?;
            }
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.conn.execute_batch("COMMIT")?;
                Ok(())
            }
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    pub fn insert_file_hash(&self, file_hash: &FileHash) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO file_hashes (file_path, mtime, content_hash) VALUES (?1, ?2, ?3)",
            params![file_hash.file_path, file_hash.mtime, file_hash.content_hash],
        ).context("Failed to insert file hash")?;
        Ok(())
    }

    pub fn get_file_hash(&self, file_path: &str) -> Result<Option<FileHash>> {
        let mut stmt = self.conn.prepare(
            "SELECT file_path, mtime, content_hash FROM file_hashes WHERE file_path = ?1"
        )?;
        let mut rows = stmt.query(params![file_path])?;
        if let Some(row) = rows.next()? {
            Ok(Some(FileHash {
                file_path: row.get(0)?,
                mtime: row.get(1)?,
                content_hash: row.get(2)?,
            }))
        } else {
            Ok(None)
        }
    }

    pub fn delete_symbols_by_file(&self, file_path: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM symbols WHERE file_path = ?1",
            params![file_path],
        )?;
        self.conn.execute(
            "DELETE FROM edges WHERE file_path = ?1",
            params![file_path],
        )?;
        Ok(())
    }

    pub fn delete_file_hash(&self, file_path: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM file_hashes WHERE file_path = ?1",
            params![file_path],
        )?;
        Ok(())
    }

    pub fn search_symbols(&self, query: &str, kind: Option<&str>, package: Option<&str>, limit: u32) -> Result<Vec<Symbol>> {
        let mut sql = String::from("SELECT id, fqn, kind, file_path, start_line, end_line, signature, javadoc, javadoc_summary, parent_id, package_name, content_hash FROM symbols WHERE fqn LIKE ?1");
        let mut params_vec: Vec<String> = vec![format!("%{}%", query)];
        
        if let Some(k) = kind {
            sql.push_str(" AND kind = ?");
            params_vec.push(k.to_string());
        }
        if let Some(p) = package {
            sql.push_str(" AND package_name LIKE ?");
            params_vec.push(format!("%{}%", p));
        }
        sql.push_str(" LIMIT ?");
        params_vec.push(limit.to_string());
        
        let mut stmt = self.conn.prepare(&sql)?;
        let param_refs: Vec<&dyn rusqlite::ToSql> = params_vec.iter().map(|s| s as &dyn rusqlite::ToSql).collect();
        let mut rows = stmt.query(param_refs.as_slice())?;
        
        let mut symbols = Vec::new();
        while let Some(row) = rows.next()? {
            symbols.push(Symbol {
                id: row.get(0)?,
                fqn: row.get(1)?,
                kind: SymbolKind::from_str_lossy(&row.get::<_, String>(2)?),
                file_path: row.get(3)?,
                start_line: row.get(4)?,
                end_line: row.get(5)?,
                signature: row.get(6)?,
                javadoc: row.get(7)?,
                javadoc_summary: row.get(8)?,
                parent_id: row.get(9)?,
                package_name: row.get(10)?,
                content_hash: row.get(11)?,
            });
        }
        Ok(symbols)
    }

    pub fn get_symbol_by_id(&self, id: &str) -> Result<Option<Symbol>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, fqn, kind, file_path, start_line, end_line, signature, javadoc, javadoc_summary, parent_id, package_name, content_hash FROM symbols WHERE id = ?1"
        )?;
        let mut rows = stmt.query(params![id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(Symbol {
                id: row.get(0)?,
                fqn: row.get(1)?,
                kind: SymbolKind::from_str_lossy(&row.get::<_, String>(2)?),
                file_path: row.get(3)?,
                start_line: row.get(4)?,
                end_line: row.get(5)?,
                signature: row.get(6)?,
                javadoc: row.get(7)?,
                javadoc_summary: row.get(8)?,
                parent_id: row.get(9)?,
                package_name: row.get(10)?,
                content_hash: row.get(11)?,
            }))
        } else {
            Ok(None)
        }
    }

    /// Exact FQN lookup (unlike search_symbols, which is a LIKE substring
    /// query and can miss the exact match when limited).
    pub fn get_symbol_by_fqn(&self, fqn: &str) -> Result<Option<Symbol>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, fqn, kind, file_path, start_line, end_line, signature, javadoc, javadoc_summary, parent_id, package_name, content_hash FROM symbols WHERE fqn = ?1"
        )?;
        let mut rows = stmt.query(params![fqn])?;
        if let Some(row) = rows.next()? {
            Ok(Some(Symbol {
                id: row.get(0)?,
                fqn: row.get(1)?,
                kind: SymbolKind::from_str_lossy(&row.get::<_, String>(2)?),
                file_path: row.get(3)?,
                start_line: row.get(4)?,
                end_line: row.get(5)?,
                signature: row.get(6)?,
                javadoc: row.get(7)?,
                javadoc_summary: row.get(8)?,
                parent_id: row.get(9)?,
                package_name: row.get(10)?,
                content_hash: row.get(11)?,
            }))
        } else {
            Ok(None)
        }
    }

    pub fn get_symbols_by_file(&self, file_path: &str) -> Result<Vec<Symbol>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, fqn, kind, file_path, start_line, end_line, signature, javadoc, javadoc_summary, parent_id, package_name, content_hash FROM symbols WHERE file_path = ?1"
        )?;
        let mut rows = stmt.query(params![file_path])?;
        let mut symbols = Vec::new();
        while let Some(row) = rows.next()? {
            symbols.push(Symbol {
                id: row.get(0)?,
                fqn: row.get(1)?,
                kind: SymbolKind::from_str_lossy(&row.get::<_, String>(2)?),
                file_path: row.get(3)?,
                start_line: row.get(4)?,
                end_line: row.get(5)?,
                signature: row.get(6)?,
                javadoc: row.get(7)?,
                javadoc_summary: row.get(8)?,
                parent_id: row.get(9)?,
                package_name: row.get(10)?,
                content_hash: row.get(11)?,
            });
        }
        Ok(symbols)
    }

    pub fn get_children(&self, parent_id: &str) -> Result<Vec<Symbol>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, fqn, kind, file_path, start_line, end_line, signature, javadoc, javadoc_summary, parent_id, package_name, content_hash FROM symbols WHERE parent_id = ?1"
        )?;
        let mut rows = stmt.query(params![parent_id])?;
        let mut symbols = Vec::new();
        while let Some(row) = rows.next()? {
            symbols.push(Symbol {
                id: row.get(0)?,
                fqn: row.get(1)?,
                kind: SymbolKind::from_str_lossy(&row.get::<_, String>(2)?),
                file_path: row.get(3)?,
                start_line: row.get(4)?,
                end_line: row.get(5)?,
                signature: row.get(6)?,
                javadoc: row.get(7)?,
                javadoc_summary: row.get(8)?,
                parent_id: row.get(9)?,
                package_name: row.get(10)?,
                content_hash: row.get(11)?,
            });
        }
        Ok(symbols)
    }

    pub fn get_edges_from(&self, source_id: &str) -> Result<Vec<Edge>> {
        let mut stmt = self.conn.prepare(
            "SELECT source_id, target_id, target_fqn, edge_type, confidence, file_path, line_number FROM edges WHERE source_id = ?1"
        )?;
        let mut rows = stmt.query(params![source_id])?;
        let mut edges = Vec::new();
        while let Some(row) = rows.next()? {
            edges.push(Edge {
                source_id: row.get(0)?,
                target_id: row.get(1)?,
                target_fqn: row.get(2)?,
                edge_type: EdgeType::from_str(&row.get::<_, String>(3)?).unwrap_or(EdgeType::Call),
                confidence: Confidence::from_str(&row.get::<_, String>(4)?).unwrap_or(Confidence::Medium),
                file_path: row.get(5)?,
                line_number: row.get(6)?,
            });
        }
        Ok(edges)
    }

    pub fn get_edges_to(&self, target_fqn: &str) -> Result<Vec<Edge>> {
        let mut stmt = self.conn.prepare(
            "SELECT source_id, target_id, target_fqn, edge_type, confidence, file_path, line_number FROM edges WHERE target_fqn = ?1"
        )?;
        let mut rows = stmt.query(params![target_fqn])?;
        let mut edges = Vec::new();
        while let Some(row) = rows.next()? {
            edges.push(Edge {
                source_id: row.get(0)?,
                target_id: row.get(1)?,
                target_fqn: row.get(2)?,
                edge_type: EdgeType::from_str(&row.get::<_, String>(3)?).unwrap_or(EdgeType::Call),
                confidence: Confidence::from_str(&row.get::<_, String>(4)?).unwrap_or(Confidence::Medium),
                file_path: row.get(5)?,
                line_number: row.get(6)?,
            });
        }
        Ok(edges)
    }

    /// Call/new edges targeting a symbol, matched by resolved target ID or
    /// FQN. LSP-enriched edges carry target_id; tree-sitter edges usually
    /// have unresolved target_fqn values that won't match a full FQN.
    pub fn get_call_edges_to(&self, id: &str, fqn: &str) -> Result<Vec<Edge>> {
        let mut stmt = self.conn.prepare(
            "SELECT source_id, target_id, target_fqn, edge_type, confidence, file_path, line_number \
             FROM edges WHERE edge_type IN ('call', 'new') AND (target_id = ?1 OR target_fqn = ?2)",
        )?;
        let mut rows = stmt.query(params![id, fqn])?;
        let mut edges = Vec::new();
        while let Some(row) = rows.next()? {
            edges.push(Edge {
                source_id: row.get(0)?,
                target_id: row.get(1)?,
                target_fqn: row.get(2)?,
                edge_type: EdgeType::from_str(&row.get::<_, String>(3)?).unwrap_or(EdgeType::Call),
                confidence: Confidence::from_str(&row.get::<_, String>(4)?)
                    .unwrap_or(Confidence::Medium),
                file_path: row.get(5)?,
                line_number: row.get(6)?,
            });
        }
        Ok(edges)
    }

    /// Inheritance edges (extends/implements) targeting a type, matched by
    /// full FQN or simple name (tree-sitter records simple names only).
    pub fn get_inheritance_edges_to(&self, fqn: &str, simple_name: &str) -> Result<Vec<Edge>> {
        let mut stmt = self.conn.prepare(
            "SELECT source_id, target_id, target_fqn, edge_type, confidence, file_path, line_number \
             FROM edges WHERE edge_type IN ('extends', 'implements') AND (target_fqn = ?1 OR target_fqn = ?2)",
        )?;
        let mut rows = stmt.query(params![fqn, simple_name])?;
        let mut edges = Vec::new();
        while let Some(row) = rows.next()? {
            edges.push(Edge {
                source_id: row.get(0)?,
                target_id: row.get(1)?,
                target_fqn: row.get(2)?,
                edge_type: EdgeType::from_str(&row.get::<_, String>(3)?)
                    .unwrap_or(EdgeType::Extends),
                confidence: Confidence::from_str(&row.get::<_, String>(4)?)
                    .unwrap_or(Confidence::Medium),
                file_path: row.get(5)?,
                line_number: row.get(6)?,
            });
        }
        Ok(edges)
    }

    pub fn count_callers(&self, target_fqn: &str) -> Result<u32> {
        let count: u32 = self.conn.query_row(
            "SELECT COUNT(DISTINCT source_id) FROM edges WHERE target_fqn = ?1 AND edge_type = 'call'",
            params![target_fqn],
            |row| row.get(0),
        )?;
        Ok(count)
    }

    pub fn get_all_file_paths(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare("SELECT file_path FROM file_hashes")?;
        let mut rows = stmt.query([])?;
        let mut files = Vec::new();
        while let Some(row) = rows.next()? {
            files.push(row.get(0)?);
        }
        Ok(files)
    }

    pub fn get_imports(&self, file_path: &str) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT target_fqn FROM edges WHERE file_path = ?1 AND edge_type = 'import'"
        )?;
        let mut rows = stmt.query(params![file_path])?;
        let mut imports = Vec::new();
        while let Some(row) = rows.next()? {
            imports.push(row.get(0)?);
        }
        Ok(imports)
    }

    pub fn get_extends(&self, symbol_id: &str) -> Result<Option<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT target_fqn FROM edges WHERE source_id = ?1 AND edge_type = 'extends' LIMIT 1"
        )?;
        let mut rows = stmt.query(params![symbol_id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(row.get(0)?))
        } else {
            Ok(None)
        }
    }

    pub fn get_implements(&self, symbol_id: &str) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT target_fqn FROM edges WHERE source_id = ?1 AND edge_type = 'implements'"
        )?;
        let mut rows = stmt.query(params![symbol_id])?;
        let mut interfaces = Vec::new();
        while let Some(row) = rows.next()? {
            interfaces.push(row.get(0)?);
        }
        Ok(interfaces)
    }
}
