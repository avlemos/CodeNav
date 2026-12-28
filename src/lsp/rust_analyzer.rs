//! rust-analyzer LSP backend.

use anyhow::Result;
use std::path::Path;
use super::{path_to_uri, LspClient};

pub struct RustAnalyzer {
    pub client: LspClient,
}

impl RustAnalyzer {
    /// Start rust-analyzer rooted at the given repo directory.
    /// The repo should contain a Cargo.toml (workspace or package).
    pub fn start(repo_root: &Path) -> Result<Self> {
        let mut client = LspClient::spawn("rust-analyzer", &[])?;
        client.initialize(&path_to_uri(repo_root))?;
        Ok(RustAnalyzer { client })
    }

    pub fn shutdown(&mut self) -> Result<()> {
        self.client.shutdown()
    }
}
