//! Workspace: global ~/.mmm, current workspace, config loading.
//! See specs/architecture.md (Workspace section).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const WORKSPACE_MARKER: &str = ".mmm";
const CONFIG_FILE: &str = "config/workspace.yaml";

/// Minimal workspace-level configuration (LLM endpoints, defaults).
/// Loaded from `content_root/config/workspace.yaml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceConfig {
    /// Optional LLM endpoint URL (e.g. Anthropic base URL).
    pub llm_endpoint: Option<String>,
    /// Optional default settings (timeouts, etc.).
    pub defaults: Option<DefaultConfig>,
}

/// Default settings that can be overridden per step.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DefaultConfig {
    /// Optional timeouts (e.g. `llm: 60s`).
    pub timeouts: Option<TimeoutsConfig>,
}

/// Timeout defaults.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TimeoutsConfig {
    /// LLM call timeout (e.g. "60s").
    pub llm: Option<String>,
    /// Shell command timeout (e.g. "120s").
    pub shell: Option<String>,
    /// Agent send timeout (e.g. "300s").
    pub agent_send: Option<String>,
}

/// Returns the global MMM directory `$HOME/.mmm`.
///
/// Uses `HOME` on Unix. Windows can be added later via `USERPROFILE` or the `dirs` crate.
/// Does not create the directory; callers may create it when needed.
pub fn resolve_global_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home).join(WORKSPACE_MARKER)
}

/// Resolves the current workspace root by walking up from `cwd` until a directory
/// containing a `.mmm` marker directory is found.
///
/// If `cwd` is a file path, its parent is used. Returns `None` if no workspace
/// marker is found in the directory tree.
pub fn resolve_current_workspace(cwd: &Path) -> Option<PathBuf> {
    let mut current = if cwd.is_file() {
        cwd.parent().map(PathBuf::from)?
    } else {
        cwd.to_path_buf()
    };

    loop {
        if current.join(WORKSPACE_MARKER).is_dir() {
            return Some(current);
        }
        current = current.parent().map(PathBuf::from)?;
    }
}

/// Returns the content root for a local workspace (directory containing config/, agents/, etc.).
///
/// For a local workspace, content lives under `workspace_root/.mmm`. For global, the content
/// root is `resolve_global_dir()` (~/.mmm) with no nested `.mmm`.
pub fn workspace_content_root(workspace_root: &Path) -> PathBuf {
    workspace_root.join(WORKSPACE_MARKER)
}

/// Loads workspace config from `content_root/config/workspace.yaml`.
///
/// Callers must pass the **content root**: for a local workspace use
/// `workspace_content_root(workspace_root)`, for global use `resolve_global_dir()`.
/// Returns `None` if the file is missing or invalid.
pub fn load_config(content_root: &Path) -> Option<WorkspaceConfig> {
    let path = content_root.join(CONFIG_FILE);
    let contents = std::fs::read_to_string(&path).ok()?;
    serde_yaml::from_str(&contents).ok()
}

/// Default content for `config/workspace.yaml` when initializing a workspace.
pub const DEFAULT_WORKSPACE_YAML: &str = r#"# MMM workspace config
defaults:
  timeouts:
    llm: 60s
    shell: 120s
    agent_send: 300s
"#;

/// Subdirectories created under the content root (config, agents, plans, etc.).
const CONTENT_SUBDIRS: &[&str] = &["config", "agents", "plans", "lib", "logs", "functions"];

/// Error from initializing a workspace.
#[derive(Debug, thiserror::Error)]
pub enum InitError {
    #[error("failed to create directory '{path}': {source}")]
    CreateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to write config '{path}': {source}")]
    WriteConfig {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Initializes a workspace at `root`: creates directory structure and default
/// `config/workspace.yaml` if missing. When `global` is true, `root` is the
/// global dir (~/.mmm) and content is created directly under it; when false,
/// creates `root/.mmm/` and all content (config, agents, plans, etc.) under it.
pub fn init_workspace(root: &Path, global: bool) -> Result<(), InitError> {
    let content_root = if global {
        root.to_path_buf()
    } else {
        let cr = root.join(WORKSPACE_MARKER);
        std::fs::create_dir_all(&cr).map_err(|source| InitError::CreateDir {
            path: cr.clone(),
            source,
        })?;
        cr
    };
    for d in CONTENT_SUBDIRS {
        let path = content_root.join(d);
        std::fs::create_dir_all(&path).map_err(|source| InitError::CreateDir {
            path: path.clone(),
            source,
        })?;
    }
    let config_path = content_root.join(CONFIG_FILE);
    if !config_path.exists() {
        std::fs::create_dir_all(content_root.join("config")).map_err(|source| InitError::CreateDir {
            path: content_root.join("config"),
            source,
        })?;
        std::fs::write(&config_path, DEFAULT_WORKSPACE_YAML).map_err(|source| InitError::WriteConfig {
            path: config_path.clone(),
            source,
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn resolve_current_workspace_with_marker_returns_that_dir() {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path();
        fs::create_dir(root.join(WORKSPACE_MARKER)).expect("create .mmm");

        let got = resolve_current_workspace(root);
        assert_eq!(got, Some(root.to_path_buf()));
    }

    #[test]
    fn resolve_current_workspace_from_subdir_returns_workspace_root() {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path();
        fs::create_dir(root.join(WORKSPACE_MARKER)).expect("create .mmm");
        let subdir = root.join("subdir");
        fs::create_dir(&subdir).expect("create subdir");

        let got = resolve_current_workspace(&subdir);
        assert_eq!(got, Some(root.to_path_buf()));
    }

    #[test]
    fn resolve_current_workspace_without_marker_returns_none() {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path();

        let got = resolve_current_workspace(root);
        assert!(got.is_none());
    }

    #[test]
    fn resolve_global_dir_returns_path_under_home() {
        let temp = tempfile::tempdir().expect("temp dir");
        let home = temp.path().to_path_buf();
        let prev = std::env::var("HOME").ok();
        unsafe {
            std::env::set_var("HOME", home.as_os_str());
        }

        let got = resolve_global_dir();
        assert!(got.starts_with(&home));
        assert_eq!(got.file_name().and_then(|p| p.to_str()), Some(WORKSPACE_MARKER));

        unsafe {
            if let Some(p) = prev {
                std::env::set_var("HOME", p);
            } else {
                std::env::remove_var("HOME");
            }
        }
    }

    #[test]
    fn init_workspace_local_creates_structure_and_resolve_finds_it() {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path();
        init_workspace(root, false).expect("init");

        let content = root.join(WORKSPACE_MARKER);
        assert!(content.is_dir());
        assert!(content.join("config").is_dir());
        assert!(content.join("config/workspace.yaml").is_file());
        assert!(content.join("agents").is_dir());
        assert!(content.join("plans").is_dir());
        assert!(content.join("lib").is_dir());
        assert!(content.join("logs").is_dir());
        assert!(content.join("functions").is_dir());

        let got = resolve_current_workspace(root);
        assert_eq!(got, Some(root.to_path_buf()));

        let config = load_config(&content).expect("config should load");
        assert!(config.defaults.is_some());
        let timeouts = config.defaults.as_ref().and_then(|d| d.timeouts.as_ref()).unwrap();
        assert_eq!(timeouts.llm.as_deref(), Some("60s"));
        assert_eq!(timeouts.shell.as_deref(), Some("120s"));
        assert_eq!(timeouts.agent_send.as_deref(), Some("300s"));
    }

    #[test]
    fn init_workspace_global_creates_structure_under_mmm() {
        let temp = tempfile::tempdir().expect("temp dir");
        let home = temp.path().to_path_buf();
        let prev = std::env::var("HOME").ok();
        unsafe {
            std::env::set_var("HOME", home.as_os_str());
        }

        let global_root = resolve_global_dir();
        init_workspace(&global_root, true).expect("init");

        assert!(!global_root.join(WORKSPACE_MARKER).exists());
        assert!(global_root.join("config").is_dir());
        assert!(global_root.join("config/workspace.yaml").is_file());
        assert!(global_root.join("agents").is_dir());
        assert!(global_root.join("plans").is_dir());
        assert!(global_root.join("lib").is_dir());
        assert!(global_root.join("logs").is_dir());
        assert!(global_root.join("functions").is_dir());
        assert!(load_config(&global_root).is_some());

        unsafe {
            if let Some(p) = prev {
                std::env::set_var("HOME", p);
            } else {
                std::env::remove_var("HOME");
            }
        }
    }

    #[test]
    fn init_workspace_does_not_overwrite_existing_config() {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path();
        let content = root.join(WORKSPACE_MARKER);
        fs::create_dir_all(content.join("config")).expect("config dir");
        let custom = "custom: true\n";
        std::fs::write(content.join("config/workspace.yaml"), custom).expect("write");

        init_workspace(root, false).expect("init");

        let contents = std::fs::read_to_string(content.join("config/workspace.yaml")).expect("read");
        assert_eq!(contents, custom);
    }
}
