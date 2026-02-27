//! Plan-level shell runner for shell.exec steps. See specs/mvp-backend.md Section R.

use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use mmm_dsl::{DslError, ShellRunner};
use tokio::process::Command;

/// Parses a duration string like "120s" into Duration. Returns None if invalid or missing.
fn parse_duration(s: Option<&str>) -> Option<Duration> {
    let s = s?.trim();
    if s.is_empty() {
        return None;
    }
    let s = s.strip_suffix('s').unwrap_or(s);
    let secs: u64 = s.parse().ok()?;
    Some(Duration::from_secs(secs))
}

/// Shell runner that runs commands via `sh -c` and returns stdout, stderr, exit_code.
pub struct PlanShellRunner {
    timeout: Option<Duration>,
    default_working_dir: Option<std::path::PathBuf>,
}

impl PlanShellRunner {
    /// Creates a runner with optional timeout (e.g. from workspace config "120s") and optional default working dir.
    pub fn new(timeout_str: Option<&str>, default_working_dir: Option<std::path::PathBuf>) -> Self {
        Self {
            timeout: parse_duration(timeout_str),
            default_working_dir,
        }
    }

    async fn run_impl(
        &self,
        command: &str,
        working_dir: Option<&str>,
        stdin: Option<&str>,
    ) -> Result<(String, String, i32), DslError> {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(command);
        if let Some(dir_str) = working_dir {
            let path = Path::new(dir_str);
            if path.is_dir() {
                cmd.current_dir(path);
            }
        } else if let Some(ref dir) = self.default_working_dir {
            cmd.current_dir(dir);
        }
        let output = if let Some(stdin_str) = stdin {
            cmd.stdin(std::process::Stdio::piped());
            let mut child = cmd
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .map_err(|e| DslError::Executor(format!("shell exec failed: {}", e)))?;
            if let Some(mut stdin_handle) = child.stdin.take() {
                use tokio::io::AsyncWriteExt;
                stdin_handle
                    .write_all(stdin_str.as_bytes())
                    .await
                    .map_err(|e| DslError::Executor(format!("stdin write failed: {}", e)))?;
                stdin_handle
                    .shutdown()
                    .await
                    .map_err(|e| DslError::Executor(format!("stdin shutdown failed: {}", e)))?;
            }
            let fut = child.wait_with_output();
            let output = if let Some(dur) = self.timeout {
                tokio::time::timeout(dur, fut)
                    .await
                    .map_err(|_| DslError::Executor("shell command timed out".to_string()))?
            } else {
                fut.await
            };
            output.map_err(|e| DslError::Executor(format!("shell exec failed: {}", e)))?
        } else {
            let fut = cmd.output();
            let output = if let Some(dur) = self.timeout {
                tokio::time::timeout(dur, fut)
                    .await
                    .map_err(|_| DslError::Executor("shell command timed out".to_string()))?
            } else {
                fut.await
            };
            output.map_err(|e| DslError::Executor(format!("shell exec failed: {}", e)))?
        };
        let exit_code = output.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        Ok((stdout, stderr, exit_code))
    }
}

#[async_trait]
impl ShellRunner for PlanShellRunner {
    async fn run(
        &self,
        command: &str,
        working_dir: Option<&str>,
        stdin: Option<&str>,
    ) -> Result<(String, String, i32), DslError> {
        tracing::info!(
            command = %command,
            working_dir = ?working_dir,
            "shell.exec starting"
        );
        let result = self.run_impl(command, working_dir, stdin).await;
        if let Ok((ref stdout, ref stderr, exit_code)) = result {
            tracing::info!(
                exit_code = exit_code,
                stdout_len = stdout.len(),
                stderr_len = stderr.len(),
                "shell.exec finished"
            );
            const MAX_LOG_LEN: usize = 2000;
            let trim_stdout = stdout.trim_end();
            if !trim_stdout.is_empty() {
                let s = if trim_stdout.len() > MAX_LOG_LEN {
                    format!("{}...", &trim_stdout[..MAX_LOG_LEN])
                } else {
                    trim_stdout.to_string()
                };
                tracing::info!(stdout = %s, "shell.exec stdout");
            }
            let trim_stderr = stderr.trim_end();
            if !trim_stderr.is_empty() {
                let s = if trim_stderr.len() > MAX_LOG_LEN {
                    format!("{}...", &trim_stderr[..MAX_LOG_LEN])
                } else {
                    trim_stderr.to_string()
                };
                tracing::warn!(stderr = %s, "shell.exec stderr");
            }
        } else {
            tracing::warn!(command = %command, "shell.exec failed");
        }
        result
    }
}
