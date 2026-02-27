//! Tests for the shell tool: run echo hello, capture stdout.

use mmm_runtime::Tool;
use mmm_tools_shell::ShellTool;

#[tokio::test]
async fn shell_tool_echo_hello_captures_stdout() {
    let tool = ShellTool::new();
    let out = tool.run("echo hello").await.expect("run");
    assert!(
        out.contains("hello"),
        "stdout should contain 'hello', got: {:?}",
        out
    );
}
