//! JDT LS (Eclipse JDT Language Server) backend for Java.
//!
//! Expects JDT LS 1.60+ installed at ~/.local/share/codenav/jdtls (override
//! with CODENAV_JDTLS_HOME) and Java 21+ (override with CODENAV_JAVA;
//! defaults to the Homebrew openjdk@21 path when present, else `java`).

use anyhow::{Context, Result};
use sha2::{Sha256, Digest};
use std::path::{Path, PathBuf};
use super::{path_to_uri, LspClient};

pub struct JdtLs {
    pub client: LspClient,
}

impl JdtLs {
    /// Start JDT LS rooted at the given repo directory (should contain a
    /// pom.xml or build.gradle for project import).
    pub fn start(repo_root: &Path) -> Result<Self> {
        let base = jdtls_home()?;
        let java = java_executable();
        let launcher = find_launcher(&base)?;
        let config = config_dir(&base)?;
        let data = data_dir(repo_root);

        let args = vec![
            "-Declipse.application=org.eclipse.jdt.ls.core.id1".to_string(),
            "-Dosgi.bundles.defaultStartLevel=4".to_string(),
            "-Declipse.product=org.eclipse.jdt.ls.core.product".to_string(),
            "-Dosgi.checkConfiguration=true".to_string(),
            format!("-Dosgi.sharedConfiguration.area={}", config.display()),
            "-Dosgi.sharedConfiguration.area.readOnly=true".to_string(),
            "-Dosgi.configuration.cascaded=true".to_string(),
            "-Xms1G".to_string(),
            "--add-modules=ALL-SYSTEM".to_string(),
            "--add-opens".to_string(),
            "java.base/java.util=ALL-UNNAMED".to_string(),
            "--add-opens".to_string(),
            "java.base/java.lang=ALL-UNNAMED".to_string(),
            "-jar".to_string(),
            launcher.to_string_lossy().to_string(),
            "-data".to_string(),
            data.to_string_lossy().to_string(),
        ];

        let mut client = LspClient::spawn(&java, &args)?;
        client.initialize(&path_to_uri(repo_root))?;
        Ok(JdtLs { client })
    }

    pub fn shutdown(&mut self) -> Result<()> {
        self.client.shutdown()
    }
}

fn jdtls_home() -> Result<PathBuf> {
    if let Ok(p) = std::env::var("CODENAV_JDTLS_HOME") {
        return Ok(PathBuf::from(p));
    }
    let home = std::env::var("HOME").context("HOME not set")?;
    let p = PathBuf::from(home).join(".local/share/codenav/jdtls");
    if !p.exists() {
        anyhow::bail!(
            "JDT LS not found at {} — set CODENAV_JDTLS_HOME or install JDT LS 1.60+ (see README)",
            p.display()
        );
    }
    Ok(p)
}

fn java_executable() -> String {
    if let Ok(p) = std::env::var("CODENAV_JAVA") {
        return p;
    }
    let homebrew = "/opt/homebrew/opt/openjdk@21/bin/java";
    if Path::new(homebrew).exists() {
        return homebrew.to_string();
    }
    "java".to_string()
}

fn find_launcher(base: &Path) -> Result<PathBuf> {
    let plugins = base.join("plugins");
    let plain = plugins.join("org.eclipse.equinox.launcher.jar");
    if plain.exists() {
        return Ok(plain);
    }
    for entry in std::fs::read_dir(&plugins)? {
        let p = entry?.path();
        let is_launcher = p
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.starts_with("org.eclipse.equinox.launcher_") && n.ends_with(".jar"))
            .unwrap_or(false);
        if is_launcher {
            return Ok(p);
        }
    }
    anyhow::bail!("Cannot find equinox launcher in {}", plugins.display())
}

fn config_dir(base: &Path) -> Result<PathBuf> {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    let name = match (os, arch) {
        ("macos", "aarch64") => "config_mac_arm",
        ("macos", _) => "config_mac",
        ("linux", "aarch64") => "config_linux_arm",
        ("linux", _) => "config_linux",
        ("windows", _) => "config_win",
        _ => anyhow::bail!("Unsupported platform {}-{}", os, arch),
    };
    let p = base.join(name);
    if !p.exists() {
        anyhow::bail!("JDT LS config dir missing: {}", p.display());
    }
    Ok(p)
}

fn data_dir(repo_root: &Path) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(repo_root.to_string_lossy().as_bytes());
    let hash = hex::encode(hasher.finalize());
    std::env::temp_dir().join(format!("codenav-jdtls-{}", &hash[..8]))
}
