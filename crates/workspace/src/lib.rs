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

/// Minimal entry for agents or plans in a workspace snapshot (for workspace.snapshot built-in).
#[derive(Debug, Clone)]
pub struct SnapshotEntry {
    pub name: String,
    pub path: String,
}

/// Snapshot of workspace DSL context for the LLM (agents, plans, dsl_reference).
/// See specs/architecture.md and specs/mvp-backend.md Section L.
#[derive(Debug, Clone, Default)]
pub struct WorkspaceSnapshot {
    pub agents: Vec<SnapshotEntry>,
    pub plans: Vec<SnapshotEntry>,
    pub dsl_reference: String,
}

/// Error from taking a workspace snapshot.
#[derive(Debug, thiserror::Error)]
pub enum SnapshotError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

/// Serializes the workspace DSL context for the factory (agents, plans, optional dsl_reference).
pub fn snapshot(content_root: &Path) -> Result<WorkspaceSnapshot, SnapshotError> {
    let mut out = WorkspaceSnapshot::default();
    out.dsl_reference = "MMM DSL: plans have steps (run: agent.send, agent.receive, agent.reply, fn.call, etc.). Agents have role, tools (llm, shell).".to_string();

    let agents_dir = content_root.join("agents");
    if agents_dir.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&agents_dir) {
            for e in entries.filter_map(|e| e.ok()) {
                let p = e.path();
                if p.extension().map_or(false, |ext| ext == "yaml" || ext == "yml") {
                    if let Some(stem) = p.file_stem() {
                        out.agents.push(SnapshotEntry {
                            name: stem.to_string_lossy().to_string(),
                            path: p.display().to_string(),
                        });
                    }
                }
            }
        }
    }
    out.agents.sort_by(|a, b| a.name.cmp(&b.name));

    let plans_dir = content_root.join("plans");
    if plans_dir.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&plans_dir) {
            for e in entries.filter_map(|e| e.ok()) {
                let p = e.path();
                if p.extension().map_or(false, |ext| ext == "yaml" || ext == "yml") {
                    if let Some(stem) = p.file_stem() {
                        out.plans.push(SnapshotEntry {
                            name: stem.to_string_lossy().to_string(),
                            path: p.display().to_string(),
                        });
                    }
                }
            }
        }
    }
    out.plans.sort_by(|a, b| a.name.cmp(&b.name));

    Ok(out)
}

/// Writes content under content_root at the given path. Path must be relative to content_root.
/// Returns the full path of the written file.
pub fn write_content(
    content_root: &Path,
    path: impl AsRef<Path>,
    content: &str,
) -> Result<PathBuf, std::io::Error> {
    let full = content_root.join(path.as_ref());
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&full, content)?;
    Ok(full)
}

/// Error from resolving a plan path (by name or path).
#[derive(Debug, thiserror::Error)]
pub enum PlanResolutionError {
    #[error("missing plan name or path. Usage: mmm run <plan-name>  or  mmm run path/to/plan.yaml")]
    MissingTarget,
    #[error("plan file not found: {0}")]
    NotFound(PathBuf),
    #[error("not a file: {0}")]
    NotAFile(PathBuf),
    #[error("no workspace (run from a directory with .mmm, or use: mmm run path/to/plan.yaml)")]
    NoWorkspace,
    #[error("plan not found: {name} (looked in {root}/plans/)")]
    PlanNotFoundInWorkspace { name: String, root: PathBuf },
}

/// Error from listing plan names in a workspace.
#[derive(Debug, thiserror::Error)]
pub enum ListPlansError {
    #[error("failed to read plans dir: {0}")]
    ReadDir(#[from] std::io::Error),
}

/// Resolves plan path and content_root.
///
/// For plan name: requires workspace; path = workspace/plans/<name>.yaml (.yml fallback).
/// For path: uses path as-is; content_root = current workspace if cwd is in one.
pub fn resolve_plan_path(
    cwd: &Path,
    target: Option<&str>,
) -> Result<(PathBuf, Option<PathBuf>), PlanResolutionError> {
    let workspace = resolve_current_workspace(cwd);
    let content_root = workspace.as_ref().map(|ws| workspace_content_root(ws));

    let target = match target {
        Some(t) => t,
        None => return Err(PlanResolutionError::MissingTarget),
    };

    let looks_like_path = target.contains(std::path::MAIN_SEPARATOR)
        || target.contains('/')
        || target.contains('\\');
    let path_buf = PathBuf::from(target);
    let is_existing_file = path_buf.is_file();

    if looks_like_path || is_existing_file {
        if !path_buf.exists() {
            return Err(PlanResolutionError::NotFound(path_buf));
        }
        if !path_buf.is_file() {
            return Err(PlanResolutionError::NotAFile(path_buf));
        }
        return Ok((path_buf, content_root));
    }

    let ws = workspace.ok_or(PlanResolutionError::NoWorkspace)?;
    let root = workspace_content_root(&ws);
    let plans_dir = root.join("plans");
    let yaml = plans_dir.join(target).with_extension("yaml");
    let yml = plans_dir.join(target).with_extension("yml");
    if yaml.is_file() {
        return Ok((yaml, Some(root)));
    }
    if yml.is_file() {
        return Ok((yml, Some(root)));
    }
    Err(PlanResolutionError::PlanNotFoundInWorkspace {
        name: target.to_string(),
        root,
    })
}

/// Lists plan names (stems) in workspace/plans/ (.yaml and .yml), sorted.
///
/// Returns an empty vec if the plans directory does not exist.
pub fn list_plan_names(workspace_root: &Path) -> Result<Vec<String>, ListPlansError> {
    let content = workspace_content_root(workspace_root);
    let plans_dir = content.join("plans");
    if !plans_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut names: Vec<String> = std::fs::read_dir(&plans_dir)?
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.path()
                .extension()
                .map_or(false, |ext| ext == "yaml" || ext == "yml")
        })
        .filter_map(|e| e.path().file_stem().map(|s| s.to_string_lossy().into_owned()))
        .collect();
    names.sort();
    Ok(names)
}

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

    #[test]
    fn resolve_plan_path_with_workspace_and_name_returns_path_and_content_root() {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path();
        init_workspace(root, false).expect("init");
        let content = root.join(WORKSPACE_MARKER);
        let plans_dir = content.join("plans");
        std::fs::write(plans_dir.join("minimal.yaml"), "name: minimal\n").expect("write");

        let (path, content_root) =
            resolve_plan_path(root, Some("minimal")).expect("resolve should succeed");
        assert_eq!(path, plans_dir.join("minimal.yaml"));
        assert_eq!(content_root, Some(content.clone()));
    }

    #[test]
    fn resolve_plan_path_without_workspace_and_name_returns_error() {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path();
        // No .mmm workspace

        let err = resolve_plan_path(root, Some("minimal")).expect_err("should fail");
        match &err {
            PlanResolutionError::NoWorkspace => {}
            _ => panic!("expected NoWorkspace, got {:?}", err),
        }
    }

    #[test]
    fn resolve_plan_path_missing_target_returns_error() {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path();

        let err = resolve_plan_path(root, None).expect_err("should fail");
        match &err {
            PlanResolutionError::MissingTarget => {}
            _ => panic!("expected MissingTarget, got {:?}", err),
        }
    }

    #[test]
    fn list_plan_names_returns_sorted_stems() {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path();
        init_workspace(root, false).expect("init");
        let plans_dir = root.join(WORKSPACE_MARKER).join("plans");
        std::fs::write(plans_dir.join("beta.yaml"), "").expect("write");
        std::fs::write(plans_dir.join("alpha.yml"), "").expect("write");

        let names = list_plan_names(root).expect("list should succeed");
        assert_eq!(names, ["alpha", "beta"]);
    }

    #[test]
    fn list_plan_names_empty_plans_dir_returns_empty_vec() {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path();
        init_workspace(root, false).expect("init");
        // plans/ exists but is empty

        let names = list_plan_names(root).expect("list should succeed");
        assert!(names.is_empty());
    }

    #[test]
    fn snapshot_returns_agents_and_plans_from_content_root() {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path();
        init_workspace(root, false).expect("init");
        let content = root.join(WORKSPACE_MARKER);
        let plans_dir = content.join("plans");
        let agents_dir = content.join("agents");
        std::fs::write(plans_dir.join("my-plan.yaml"), "name: my-plan\n").expect("write plan");
        std::fs::write(agents_dir.join("coder.yaml"), "name: coder\n").expect("write agent");

        let snap = snapshot(&content).expect("snapshot should succeed");
        assert_eq!(snap.plans.len(), 1);
        assert_eq!(snap.plans[0].name, "my-plan");
        assert!(snap.plans[0].path.contains("my-plan"));
        assert_eq!(snap.agents.len(), 1);
        assert_eq!(snap.agents[0].name, "coder");
        assert!(snap.agents[0].path.contains("coder"));
        assert!(!snap.dsl_reference.is_empty());
    }

    #[test]
    fn write_content_creates_file_under_content_root() {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path();
        init_workspace(root, false).expect("init");
        let content = root.join(WORKSPACE_MARKER);

        let path = write_content(&content, "agents/new-agent.yaml", "name: new-agent\n").expect("write");
        assert!(path.is_file());
        assert!(path.to_string_lossy().contains("new-agent"));
        let read = std::fs::read_to_string(&path).expect("read");
        assert_eq!(read, "name: new-agent\n");
    }
}
