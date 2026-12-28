//! Pyright LSP backend for Python.
//!
//! Expects pyright installed as an npm prefix at
//! ~/.local/share/codenav/pyright:
//!   npm install --prefix ~/.local/share/codenav/pyright pyright
//! Override the server binary with CODENAV_PYRIGHT.
//!
//! Pyright quirk: it ignores rootUri unless `workspaceFolders` is provided
//! in the initialize params (otherwise it uses its own install directory as
//! the workspace root and finds no source files), so we send
//! workspaceFolders + workspace capabilities explicitly.

use anyhow::{Context, Result};
use serde_json::json;
use std::path::{Path, PathBuf};
use super::{path_to_uri, LspClient};

pub struct Pyright {
    pub client: LspClient,
}

impl Pyright {
    /// Start pyright-langserver rooted at the given repo directory.
    pub fn start(repo_root: &Path) -> Result<Self> {
        let server = pyright_server()?;
        let mut client = LspClient::spawn(&server, &["--stdio".to_string()])?;
        let root_uri = path_to_uri(repo_root);
        let name = repo_root
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("repo")
            .to_string();
        client.initialize_with(json!({
            "processId": std::process::id(),
            "rootUri": root_uri,
            "workspaceFolders": [{ "uri": root_uri, "name": name }],
            "capabilities": {
                "workspace": { "workspaceFolders": true, "configuration": true },
                "textDocument": { "references": {}, "definition": {}, "rename": {} }
            },
        }))?;
        Ok(Pyright { client })
    }

    pub fn shutdown(&mut self) -> Result<()> {
        self.client.shutdown()
    }
}

fn pyright_server() -> Result<String> {
    if let Ok(p) = std::env::var("CODENAV_PYRIGHT") {
        return Ok(p);
    }
    let home = std::env::var("HOME").context("HOME not set")?;
    let default = PathBuf::from(home)
        .join(".local/share/codenav/pyright/node_modules/.bin/pyright-langserver");
    if default.exists() {
        return Ok(default.to_string_lossy().to_string());
    }
    anyhow::bail!(
        "Pyright not found at {} — install with: npm install --prefix ~/.local/share/codenav/pyright pyright (or set CODENAV_PYRIGHT to the pyright-langserver binary)",
        default.display()
    )
}
