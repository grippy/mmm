//! Shell tool for agents. See specs/architecture.md (Tools) and specs/mvp-backend.md Section G/R.

use std::path::{Path, PathBuf};
use std::time::Duration;

use mmm_runtime::ToolError;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// Full output from a shell command (plan-level shell.exec). Always returned; exit_code may be non-zero.
#[derive(Debug, Clone)]
pub struct ShellOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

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

    /// Runs a command and returns full output (stdout, stderr, exit_code). Used by plan-level shell.exec.
    /// Working dir and stdin are applied when provided; timeout uses `self.timeout`.
    pub async fn run_full(
        &self,
        command: &str,
        working_dir: Option<&Path>,
        stdin: Option<&str>,
    ) -> Result<ShellOutput, ToolError> {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(command);
        if let Some(dir) = working_dir {
            cmd.current_dir(dir);
        } else if let Some(ref dir) = self.working_dir {
            cmd.current_dir(dir);
        }
        if let Some(stdin_str) = stdin {
            cmd.stdin(std::process::Stdio::piped());
            let mut child = cmd
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .map_err(|e| ToolError(format!("shell exec failed: {}", e)))?;
            if let Some(mut stdin_handle) = child.stdin.take() {
                stdin_handle
                    .write_all(stdin_str.as_bytes())
                    .await
                    .map_err(|e| ToolError(format!("stdin write failed: {}", e)))?;
                stdin_handle
                    .shutdown()
                    .await
                    .map_err(|e| ToolError(format!("stdin shutdown failed: {}", e)))?;
            }
            let output = if let Some(dur) = self.timeout {
                tokio::time::timeout(dur, child.wait_with_output())
                    .await
                    .map_err(|_| ToolError("shell command timed out".to_string()))?
                    .map_err(|e| ToolError(format!("shell exec failed: {}", e)))?
            } else {
                child
                    .wait_with_output()
                    .await
                    .map_err(|e| ToolError(format!("shell exec failed: {}", e)))?
            };
            let exit_code = output.status.code().unwrap_or(-1);
            let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            return Ok(ShellOutput {
                stdout,
                stderr,
                exit_code,
            });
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
        let exit_code = output.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        Ok(ShellOutput {
            stdout,
            stderr,
            exit_code,
        })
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
