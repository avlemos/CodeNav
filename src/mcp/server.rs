use anyhow::Result;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use crate::mcp::tools::McpTools;

pub struct McpServer {
    tools: McpTools,
}

impl McpServer {
    pub fn new(tools: McpTools) -> Self {
        McpServer { tools }
    }

    /// Run the MCP server on stdio
    pub async fn run_stdio(&mut self) -> Result<()> {
        let stdin = tokio::io::stdin();
        let stdout = tokio::io::stdout();
        
        let mut reader = BufReader::new(stdin);
        let mut writer = stdout;
        
        let mut line = String::new();
        
        loop {
            line.clear();
            let bytes_read = reader.read_line(&mut line).await?;
            if bytes_read == 0 {
                break; // EOF
            }
            
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            
            let request: Value = match serde_json::from_str(trimmed) {
                Ok(v) => v,
                Err(e) => {
                    let error_response = json!({
                        "jsonrpc": "2.0",
                        "id": null,
                        "error": {
                            "code": -32700,
                            "message": format!("Parse error: {}", e),
                        }
                    });
                    writer.write_all(error_response.to_string().as_bytes()).await?;
                    writer.write_all(b"\n").await?;
                    writer.flush().await?;
                    continue;
                }
            };
            
            let response = self.handle_request(request).await;
            
            writer.write_all(response.to_string().as_bytes()).await?;
            writer.write_all(b"\n").await?;
            writer.flush().await?;
        }
        
        Ok(())
    }

    async fn handle_request(&mut self, request: Value) -> Value {
        let method = request.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let params = request.get("params").cloned().unwrap_or(json!({}));
        
        match method {
            "initialize" => {
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-06-18",
                        "capabilities": {
                            "tools": {},
                        },
                        "serverInfo": {
                            "name": "codenav",
                            "version": "0.1.0",
                        }
                    }
                })
            }
            "tools/list" => {
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "tools": [
                            {
                                "name": "codenav_index",
                                "description": "Index a Java repository",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {
                                        "repo_path": { "type": "string", "description": "Path to the repository" },
                                        "incremental": { "type": "boolean", "description": "Incremental reindex" }
                                    }
                                }
                            },
                            {
                                "name": "codenav_search",
                                "description": "Search symbols by query",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {
                                        "query": { "type": "string" },
                                        "kind": { "type": "string", "description": "Symbol kind filter: class, interface, enum, record, method, constructor, field, param, or language-specific kinds (e.g. struct, trait, union, variant)" },
                                        "package": { "type": "string" },
                                        "limit": { "type": "integer", "default": 20 }
                                    },
                                    "required": ["query"]
                                }
                            },
                            {
                                "name": "codenav_outline",
                                "description": "Get class/interface outline",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {
                                        "path": { "type": "string", "description": "File path (absolute or repo-relative) or FQN" }
                                    },
                                    "required": ["path"]
                                }
                            },
                            {
                                "name": "codenav_expand",
                                "description": "Get full source spans",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {
                                        "ids": { "type": "array", "items": { "type": "string" } }
                                    },
                                    "required": ["ids"]
                                }
                            },
                            {
                                "name": "codenav_deps",
                                "description": "Get dependency closure",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {
                                        "id": { "type": "string" },
                                        "direction": { "type": "string", "enum": ["callers", "callees", "imports", "imported_by"] },
                                        "max_depth": { "type": "integer", "default": 3 }
                                    },
                                    "required": ["id", "direction"]
                                }
                            },
                            {
                                "name": "codenav_impact",
                                "description": "Impact analysis: what breaks if this symbol changes (callers, inheritance, tests)",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {
                                        "id": { "type": "string", "description": "Symbol ID or FQN" },
                                        "max_depth": { "type": "integer", "default": 5 }
                                    },
                                    "required": ["id"]
                                }
                            },
                            {
                                "name": "codenav_rename",
                                "description": "Rename a symbol and update all references via LSP (dry run by default)",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {
                                        "id": { "type": "string", "description": "Symbol ID or FQN" },
                                        "new_name": { "type": "string" },
                                        "apply": { "type": "boolean", "default": false, "description": "Write edits to files; default false returns edits only" }
                                    },
                                    "required": ["id", "new_name"]
                                }
                            },
                            {
                                "name": "codenav_edit",
                                "description": "AST-level edit ops with whole-file parse check: replace_body, insert_method, delete_method, rename (LSP caller fixing). Dry run by default; delete reports callers",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {
                                        "id": { "type": "string", "description": "Symbol ID or FQN (for insert_method: the parent type)" },
                                        "op": { "type": "string", "enum": ["replace_body", "insert_method", "delete_method", "rename"] },
                                        "new_body": { "type": "string", "description": "replace_body: full new body, braces included" },
                                        "source": { "type": "string", "description": "insert_method: full member source (indentation included)" },
                                        "new_name": { "type": "string", "description": "rename: new symbol name" },
                                        "apply": { "type": "boolean", "default": false, "description": "Write to disk when the result parses; default false is a dry run" }
                                    },
                                    "required": ["id", "op"]
                                }
                            },
                            {
                                "name": "codenav_typecheck",
                                "description": "Semantic typecheck of a whole file via LSP diagnostics (Rust: rust-analyzer, Java: JDT LS, Python: pyright). Provide path or symbol id",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {
                                        "path": { "type": "string", "description": "Repo-relative file path" },
                                        "id": { "type": "string", "description": "Symbol ID or FQN (checks the file containing it)" }
                                    }
                                }
                            },
                            {
                                "name": "codenav_verify",
                                "description": "Verify proposed edit parses",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {
                                        "ids": { "type": "array", "items": { "type": "string" } },
                                        "proposed_body": { "type": "string" }
                                    },
                                    "required": ["ids", "proposed_body"]
                                }
                            }
                        ]
                    }
                })
            }
            "tools/call" => {
                let tool_name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
                let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
                
                let result = match tool_name {
                    "codenav_index" => {
                        // Note: index needs mutable access via CLI; MCP clients should call CLI first
                        json!({ "error": "Index tool requires mutable access - use CLI: codenav index <path>" })
                    }
                    "codenav_search" => {
                        let query = arguments.get("query").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let kind = arguments.get("kind").and_then(|v| v.as_str()).map(String::from);
                        let package = arguments.get("package").and_then(|v| v.as_str()).map(String::from);
                        let limit = arguments.get("limit").and_then(|v| v.as_u64()).map(|v| v as u32);
                        self.tools.search(query, kind, package, limit)
                    }
                    "codenav_outline" => {
                        let path = arguments.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        self.tools.outline(path)
                    }
                    "codenav_expand" => {
                        let ids: Vec<String> = arguments
                            .get("ids")
                            .and_then(|v| v.as_array())
                            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                            .unwrap_or_default();
                        self.tools.expand(ids)
                    }
                    "codenav_deps" => {
                        let id = arguments.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let direction = arguments.get("direction").and_then(|v| v.as_str()).unwrap_or("callers").to_string();
                        let max_depth = arguments.get("max_depth").and_then(|v| v.as_u64()).map(|v| v as u32);
                        self.tools.deps(id, direction, max_depth)
                    }
                    "codenav_impact" => {
                        let id = arguments.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let max_depth = arguments.get("max_depth").and_then(|v| v.as_u64()).map(|v| v as u32);
                        self.tools.impact(id, max_depth)
                    }
                    "codenav_rename" => {
                        let id = arguments.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let new_name = arguments.get("new_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let apply = arguments.get("apply").and_then(|v| v.as_bool()).unwrap_or(false);
                        self.tools.rename(id, new_name, apply)
                    }
                    "codenav_edit" => {
                        let id = arguments.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let op = arguments.get("op").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let new_body = arguments.get("new_body").and_then(|v| v.as_str()).map(|s| s.to_string());
                        let source = arguments.get("source").and_then(|v| v.as_str()).map(|s| s.to_string());
                        let new_name = arguments.get("new_name").and_then(|v| v.as_str()).map(|s| s.to_string());
                        let apply = arguments.get("apply").and_then(|v| v.as_bool()).unwrap_or(false);
                        self.tools.edit(id, op, new_body, source, new_name, apply)
                    }
                    "codenav_typecheck" => {
                        let id = arguments.get("id").and_then(|v| v.as_str()).map(|s| s.to_string());
                        let path = arguments.get("path").and_then(|v| v.as_str()).map(|s| s.to_string());
                        self.tools.typecheck(id, path)
                    }
                    "codenav_verify" => {
                        let ids: Vec<String> = arguments
                            .get("ids")
                            .and_then(|v| v.as_array())
                            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                            .unwrap_or_default();
                        let proposed_body = arguments.get("proposed_body").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        self.tools.verify(ids, proposed_body)
                    }
                    _ => json!({ "error": format!("Unknown tool: {}", tool_name) }),
                };
                
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [
                            {
                                "type": "text",
                                "text": result.to_string(),
                            }
                        ]
                    }
                })
            }
            "ping" => {
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {}
                })
            }
            _ => {
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": -32601,
                        "message": format!("Method not found: {}", method),
                    }
                })
            }
        }
    }
}
