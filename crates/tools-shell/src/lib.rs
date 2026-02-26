//! Shell tool for agents. See specs/architecture.md (Tools) and specs/mvp-backend.md Section G.

use std::path::PathBuf;
use std::time::Duration;

use mmm_runtime::ToolError;
use tokio::process::Command;

/// Shell tool that runs `input` as a shell command (`sh -c input`).
/// Implements `mmm_runtime::Tool` for the agent loop.
#[derive(Debug, Clone)]
pub struct ShellTool {
    /// Timeout for the command (default: 120s if None).
    pub timeout: Option<Duration>,
    /// Working directory (None = inherit).
    pub working_dir: Option<PathBuf>,
}

impl Default for ShellTool {
    fn default() -> Self {
        Self {
            timeout: Some(Duration::from_secs(120)),
            working_dir: None,
        }
    }
}

impl ShellTool {
    /// Creates a shell tool with default timeout (120s).
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the timeout (None = no timeout).
    pub fn with_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.timeout = timeout;
        self
    }

    /// Sets the working directory.
    pub fn with_working_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.working_dir = dir;
        self
    }
}

#[async_trait::async_trait]
impl mmm_runtime::Tool for ShellTool {
    async fn run(&self, input: &str) -> Result<String, ToolError> {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(input);
        if let Some(ref dir) = self.working_dir {
            cmd.current_dir(dir);
        }

        let output = if let Some(dur) = self.timeout {
            tokio::time::timeout(dur, cmd.output())
                .await
                .map_err(|_| ToolError("shell command timed out".to_string()))?
                .map_err(|e| ToolError(format!("shell exec failed: {}", e)))?
        } else {
            cmd.output()
                .await
                .map_err(|e| ToolError(format!("shell exec failed: {}", e)))?
        };

        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

        if output.status.success() {
            Ok(stdout)
        } else {
            let code = output
                .status
                .code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "unknown".to_string());
            let msg = if stderr.is_empty() {
                format!("exit code {}", code)
            } else {
                format!("exit code {}: {}", code, stderr.trim())
            };
            Err(ToolError(msg))
        }
    }
}
