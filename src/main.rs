use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use codenav::indexer::Indexer;
use codenav::mcp::server::McpServer;
use codenav::mcp::tools::McpTools;

#[derive(Parser)]
#[command(name = "codenav")]
#[command(about = "Structural code interface for LLM agents (Java)", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Index a repository
    Index {
        /// Path to the repository
        repo_path: String,
        /// Database path (default: .codenav/index.db)
        #[arg(short, long, default_value = ".codenav/index.db")]
        db: String,
        /// Force full reindex (not incremental)
        #[arg(short, long)]
        full: bool,
        /// Enrich edges via LSP (rust-analyzer) for changed Rust files.
        /// Use --full for a complete LSP reindex.
        #[arg(long)]
        lsp: bool,
    },
    /// Search symbols
    Search {
        /// Search query
        query: String,
        /// Filter by kind (class, method, field, etc.)
        #[arg(short, long)]
        kind: Option<String>,
        /// Filter by package
        #[arg(short, long)]
        package: Option<String>,
        /// Maximum results
        #[arg(short, long, default_value = "20")]
        limit: u32,
        /// Database path
        #[arg(short, long, default_value = ".codenav/index.db")]
        db: String,
    },
    /// Start the MCP server (stdio transport)
    Serve {
        /// Database path
        #[arg(short, long, default_value = ".codenav/index.db")]
        db: String,
        /// Repository root path
        #[arg(short, long)]
        repo: Option<String>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    
    match cli.command {
        Commands::Index { repo_path, db, full, lsp } => {
            // Ensure db directory exists
            if let Some(parent) = std::path::Path::new(&db).parent() {
                std::fs::create_dir_all(parent)?;
            }
            
            let mut indexer = Indexer::new(&db)
                .context("Failed to create indexer")?
                .with_lsp(lsp);
            let incremental = !full;
            
            eprintln!("Indexing {} (incremental: {})...", repo_path, incremental);
            let result = indexer.index_repo_with_progress(&repo_path, incremental, Some(&|done, total, name| {
                let pct = if total > 0 { (done * 100) / total } else { 0 };
                eprintln!("  [{}/{}] {}% — {}", done, total, pct, name);
            }))?;
            
            eprintln!(
                "Done: {} files, {} symbols, {} edges in {}ms",
                result.indexed_files, result.new_symbols, result.new_edges, result.duration_ms
            );
        }
        Commands::Search { query, kind, package, limit, db } => {
            let indexer = Indexer::new(&db).context("Failed to open indexer")?;
            let tools = McpTools::new(indexer, ".".to_string());
            
            let result = tools.search(query, kind, package, Some(limit));
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        Commands::Serve { db, repo } => {
            // Ensure db directory exists
            if let Some(parent) = std::path::Path::new(&db).parent() {
                std::fs::create_dir_all(parent)?;
            }
            
            let indexer = Indexer::new(&db).context("Failed to create indexer")?;
            let repo_root = repo.unwrap_or_else(|| ".".to_string());
            let tools = McpTools::new(indexer, repo_root);
            let mut server = McpServer::new(tools);
            
            eprintln!("CodeNav MCP server starting on stdio...");
            server.run_stdio().await?;
        }
    }
    
    Ok(())
}
