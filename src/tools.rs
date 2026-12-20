use tokio::process::Command;

const MAX_OUTPUT_CHARS: usize = 8000;

/// Execute a shell command with no arbitrary timeout (user can cancel anytime with Esc / Ctrl+C).
/// `kill_on_drop(true)` ensures cancelling the task terminates the child process cleanly.
pub async fn run_bash(command: String) -> String {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-Command", &command]);
        c
    };

    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("bash");
        c.args(["-c", &command]);
        c
    };

    cmd.kill_on_drop(true);

    match cmd.output().await {
        Ok(output) => {
            let code = output.status.code().unwrap_or(-1);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);

            let mut result = format!("exit code: {code}");
            if !stdout.trim().is_empty() {
                result.push_str("\nstdout:\n");
                result.push_str(stdout.trim_end());
            }
            if !stderr.trim().is_empty() {
                result.push_str("\nstderr:\n");
                result.push_str(stderr.trim_end());
            }
            truncate_chars(&result, MAX_OUTPUT_CHARS)
        }
        Err(e) => format!("failed to execute command: {e}"),
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push_str("\n...[output truncated]");
    out
}
