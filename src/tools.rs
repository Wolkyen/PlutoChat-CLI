use std::time::Duration;
use tokio::process::Command;

const MAX_OUTPUT_CHARS: usize = 8000;

/// Execute a shell command. `timeout_secs == None` means infinite (no timeout).
/// `kill_on_drop(true)` ensures cancelling via Esc/Ctrl+C or timeout terminates the child process.
pub async fn run_bash(command: String, timeout_secs: Option<u64>) -> String {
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

    let output_res = match timeout_secs {
        Some(secs) => match tokio::time::timeout(Duration::from_secs(secs), cmd.output()).await {
            Ok(res) => res,
            Err(_) => return format!("command timed out after {}", format_duration(secs)),
        },
        None => cmd.output().await,
    };

    match output_res {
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

pub fn format_duration(secs: u64) -> String {
    if secs % 3600 == 0 {
        format!("{}h", secs / 3600)
    } else if secs % 60 == 0 {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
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
