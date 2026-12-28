//! Minimal LSP client over stdio.
//!
//! Speaks JSON-RPC with LSP `Content-Length` framing. Supports the subset
//! needed for edge enrichment: initialize, didOpen, references, definition,
//! shutdown. Server->client requests are answered with `null` results so
//! language servers don't block waiting for them.

pub mod enrich;
pub mod jdtls;
pub mod pyright;
pub mod rust_analyzer;

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::Duration;

#[derive(Debug, Clone, Deserialize)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Location {
    pub uri: String,
    pub range: Range,
}

pub struct LspClient {
    child: Child,
    stdin: ChildStdin,
    reader: BufReader<std::process::ChildStdout>,
    next_id: i64,
    /// Per-document didOpen versions, incremented on every didOpen so a
    /// re-open after a "content modified" error supersedes the old state.
    versions: HashMap<String, u32>,
    /// Latest push diagnostics per URI, captured from
    /// textDocument/publishDiagnostics notifications while pumping requests.
    pending_diagnostics: HashMap<String, Vec<Value>>,
}

impl LspClient {
    /// Spawn a language server process (stdio transport).
    pub fn spawn(command: &str, args: &[String]) -> Result<Self> {
        let mut child = Command::new(command)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context(format!("Failed to spawn LSP server: {}", command))?;
        let stdin = child.stdin.take().context("No stdin")?;
        let stdout = child.stdout.take().context("No stdout")?;
        Ok(LspClient {
            child,
            stdin,
            reader: BufReader::new(stdout),
            next_id: 1,
            versions: HashMap::new(),
            pending_diagnostics: HashMap::new(),
        })
    }

    /// Send a JSON-RPC message with LSP framing.
    fn send(&mut self, msg: &Value) -> Result<()> {
        let body = msg.to_string();
        write!(self.stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body)?;
        self.stdin.flush()?;
        Ok(())
    }

    /// Read one framed JSON-RPC message.
    fn read_message(&mut self) -> Result<Value> {
        let mut content_length: Option<usize> = None;
        loop {
            let mut line = String::new();
            let n = self.reader.read_line(&mut line)?;
            if n == 0 {
                anyhow::bail!("LSP server closed stdout");
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                break; // end of headers
            }
            if let Some(v) = trimmed
                .strip_prefix("Content-Length:")
                .or_else(|| trimmed.strip_prefix("content-length:"))
            {
                content_length = Some(v.trim().parse()?);
            }
        }
        let len = content_length.context("Missing Content-Length header")?;
        let mut buf = vec![0u8; len];
        self.reader.read_exact(&mut buf)?;
        let msg: Value = serde_json::from_slice(&buf).context("Invalid JSON-RPC message")?;
        Ok(msg)
    }

    /// Send a request and wait for its response, skipping notifications and
    /// answering server->client requests with null results.
    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        loop {
            let msg = self.read_message()?;
            if msg.get("id").and_then(|i| i.as_i64()) == Some(id)
                && (msg.get("result").is_some() || msg.get("error").is_some())
            {
                if let Some(err) = msg.get("error") {
                    anyhow::bail!("LSP error in {}: {}", method, err);
                }
                return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
            }
            // Server->client request (has method + id, no result): answer null.
            if msg.get("method").is_some() && msg.get("id").is_some() {
                let reply_id = msg.get("id").cloned().unwrap();
                self.send(&json!({"jsonrpc": "2.0", "id": reply_id, "result": Value::Null}))?;
                continue;
            }
            // Capture push diagnostics notifications for later collection.
            if msg.get("method").and_then(|m| m.as_str()) == Some("textDocument/publishDiagnostics") {
                if let Some(params) = msg.get("params") {
                    if let Some(uri) = params.get("uri").and_then(|u| u.as_str()) {
                        if let Some(items) = params.get("diagnostics").and_then(|d| d.as_array()) {
                            self.pending_diagnostics
                                .insert(uri.to_string(), items.clone());
                        }
                    }
                }
                continue;
            }
            // Other notifications and unrelated messages: ignore.
        }
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }

    pub fn initialize(&mut self, root_uri: &str) -> Result<()> {
        self.request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "rootUri": root_uri,
                "capabilities": {
                    "textDocument": {
                        "references": {},
                        "definition": {},
                        "documentSymbol": {},
                    }
                }
            }),
        )?;
        self.notify("initialized", json!({}))?;
        Ok(())
    }

    /// Initialize with fully custom params. Needed by servers like pyright
    /// that ignore rootUri unless workspaceFolders is provided.
    pub fn initialize_with(&mut self, params: Value) -> Result<()> {
        self.request("initialize", params)?;
        self.notify("initialized", json!({}))?;
        Ok(())
    }

    pub fn did_open(&mut self, uri: &str, language_id: &str, text: &str) -> Result<()> {
        let version = self.versions.entry(uri.to_string()).or_insert(0);
        *version += 1;
        let version = *version;
        self.notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": uri,
                    "languageId": language_id,
                    "version": version,
                    "text": text,
                }
            }),
        )
    }

    /// References with retry on LSP "content modified" (-32801).
    /// Call `did_open` once per file first. RA loads files from disk during
    /// project load, which can race with an early didOpen; on that error we
    /// re-open with a bumped version and retry.
    pub fn references_with_retry(
        &mut self,
        uri: &str,
        language_id: &str,
        text: &str,
        line: u32,
        character: u32,
    ) -> Result<Vec<Location>> {
        for attempt in 0..4 {
            match self.references(uri, line, character) {
                Ok(locations) => return Ok(locations),
                Err(e) => {
                    let msg = e.to_string();
                    let retryable = msg.contains("content modified") || msg.contains("-32801");
                    if retryable && attempt < 3 {
                        std::thread::sleep(Duration::from_millis(500 * (attempt + 1) as u64));
                        self.did_open(uri, language_id, text)?;
                        continue;
                    }
                    return Err(e);
                }
            }
        }
        unreachable!()
    }

    /// Definition with the same content-modified retry as
    /// `references_with_retry`.
    pub fn definition_with_retry(
        &mut self,
        uri: &str,
        language_id: &str,
        text: &str,
        line: u32,
        character: u32,
    ) -> Result<Vec<Location>> {
        for attempt in 0..4 {
            match self.definition(uri, line, character) {
                Ok(locations) => return Ok(locations),
                Err(e) => {
                    let msg = e.to_string();
                    let retryable = msg.contains("content modified") || msg.contains("-32801");
                    if retryable && attempt < 3 {
                        std::thread::sleep(Duration::from_millis(500 * (attempt + 1) as u64));
                        self.did_open(uri, language_id, text)?;
                        continue;
                    }
                    return Err(e);
                }
            }
        }
        unreachable!()
    }

    /// All references to the symbol at the given 0-based position.
    pub fn references(&mut self, uri: &str, line: u32, character: u32) -> Result<Vec<Location>> {
        let result = self.request(
            "textDocument/references",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character },
                "context": { "includeDeclaration": false },
            }),
        )?;
        if result.is_null() {
            return Ok(Vec::new());
        }
        let locations: Vec<Location> =
            serde_json::from_value(result).context("Invalid references result")?;
        Ok(locations)
    }

    /// References including the declaration. Used as a server-readiness
    /// probe: while the workspace is loading, servers return null; a loaded
    /// server always returns at least the declaration location.
    pub fn references_with_declaration(&mut self, uri: &str, line: u32, character: u32) -> Result<Vec<Location>> {
        let result = self.request(
            "textDocument/references",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character },
                "context": { "includeDeclaration": true },
            }),
        )?;
        if result.is_null() {
            return Ok(Vec::new());
        }
        let locations: Vec<Location> =
            serde_json::from_value(result).context("Invalid references result")?;
        Ok(locations)
    }

    /// Collect push diagnostics for a document. Pumps the message loop with
    /// lightweight hover requests (which also drains incoming notifications)
    /// and returns the LATEST publishDiagnostics snapshot captured for `uri`.
    /// Uses the push model so it works with both rust-analyzer and JDT LS
    /// regardless of pull-diagnostics support. `attempts` bounds the total
    /// pumping time (~500ms each); more attempts let late snapshots arrive.
    pub fn collect_diagnostics(&mut self, uri: &str, attempts: usize) -> Result<Vec<Value>> {
        for _ in 0..attempts {
            let _ = self.request(
                "textDocument/hover",
                json!({
                    "textDocument": { "uri": uri },
                    "position": { "line": 0, "character": 0 },
                }),
            );
            std::thread::sleep(Duration::from_millis(500));
        }
        Ok(self
            .pending_diagnostics
            .get(uri)
            .cloned()
            .unwrap_or_default())
    }

    /// Definition of the symbol at the given 0-based position.
    pub fn definition(&mut self, uri: &str, line: u32, character: u32) -> Result<Vec<Location>> {
        let result = self.request(
            "textDocument/definition",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character },
            }),
        )?;
        if result.is_null() {
            return Ok(Vec::new());
        }
        let locations: Vec<Location> =
            serde_json::from_value(result).context("Invalid definition result")?;
        Ok(locations)
    }

    /// Validate that the symbol at the position can be renamed.
    pub fn prepare_rename(&mut self, uri: &str, line: u32, character: u32) -> Result<Value> {
        self.request(
            "textDocument/prepareRename",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character },
            }),
        )
    }

    /// Rename the symbol at the position to new_name. Returns a WorkspaceEdit
    /// covering the declaration and all references (caller fixing).
    pub fn rename(&mut self, uri: &str, line: u32, character: u32, new_name: &str) -> Result<Value> {
        self.request(
            "textDocument/rename",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character },
                "newName": new_name,
            }),
        )
    }

    pub fn shutdown(&mut self) -> Result<()> {
        let _ = self.request("shutdown", Value::Null);
        let _ = self.notify("exit", Value::Null);
        let _ = self.child.kill();
        Ok(())
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

/// Convert a file path to a file:// URI (simple case: no spaces/special chars).
pub fn path_to_uri(path: &std::path::Path) -> String {
    format!("file://{}", path.to_string_lossy())
}

/// Convert a file:// URI back to a path (simple case).
pub fn uri_to_path(uri: &str) -> String {
    uri.strip_prefix("file://").unwrap_or(uri).to_string()
}
