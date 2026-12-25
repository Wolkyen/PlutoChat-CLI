use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct FileSnapshot {
    pub existed: bool,
    pub is_dir: bool,
    pub bytes: Option<Vec<u8>>,
    #[cfg(unix)]
    pub mode: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct BashUndoSnapshot {
    pub cwd: PathBuf,
    pub skipped_read_only: bool,
    pub git_root: Option<PathBuf>,
    pub pre_head: Option<String>,
    pub pre_untracked: BTreeSet<PathBuf>,
    pub pre_modified: BTreeSet<PathBuf>,
    pub files: BTreeMap<PathBuf, FileSnapshot>,
    pub post_untracked: BTreeSet<PathBuf>,
    pub post_modified: BTreeSet<PathBuf>,
    pub post_head: Option<String>,
    pub warnings: Vec<String>,
    total_bytes: usize,
}

#[derive(Debug, Default)]
pub struct UndoReport {
    pub restored: Vec<String>,
    pub removed: Vec<String>,
    pub warnings: Vec<String>,
    pub skipped_read_only: usize,
}

impl UndoReport {
    pub fn summary(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.restored.is_empty() {
            parts.push(format!(
                "restored {} file{}: {}",
                self.restored.len(),
                if self.restored.len() == 1 { "" } else { "s" },
                compact_list(&self.restored, 4)
            ));
        }
        if !self.removed.is_empty() {
            parts.push(format!(
                "removed {} created item{}: {}",
                self.removed.len(),
                if self.removed.len() == 1 { "" } else { "s" },
                compact_list(&self.removed, 4)
            ));
        }
        if parts.is_empty() {
            if !self.warnings.is_empty() {
                parts.push("no tracked file changes to revert".to_string());
            } else {
                parts.push("no file changes made".to_string());
            }
        }
        let mut out = parts.join(" · ");
        if !self.warnings.is_empty() {
            out.push_str(" (note: ");
            out.push_str(&self.warnings.join("; "));
            out.push(')');
        }
        out
    }
}

fn compact_list(items: &[String], max_show: usize) -> String {
    if items.len() <= max_show {
        items.join(", ")
    } else {
        format!(
            "{} +{} more",
            items[..max_show].join(", "),
            items.len() - max_show
        )
    }
}

impl BashUndoSnapshot {
    /// Take a fast pre-command snapshot of files that may be modified by `command`.
    /// Pure read-only commands are skipped cleanly.
    pub fn capture_pre(command: &str) -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let read_only = is_read_only_command(command);
        let mut snap = Self {
            cwd: cwd.clone(),
            skipped_read_only: read_only,
            git_root: None,
            pre_head: None,
            pre_untracked: BTreeSet::new(),
            pre_modified: BTreeSet::new(),
            files: BTreeMap::new(),
            post_untracked: BTreeSet::new(),
            post_modified: BTreeSet::new(),
            post_head: None,
            warnings: Vec::new(),
            total_bytes: 0,
        };
        if read_only {
            return snap;
        }

        // Flag obviously non-filesystem / irreversible side effects honestly
        for (pat, label) in [
            ("curl ", "network request (curl)"),
            ("wget ", "network request (wget)"),
            ("git push", "git push"),
            ("apt install", "package install (apt)"),
            ("apt-get install", "package install (apt-get)"),
            ("apt remove", "package removal (apt)"),
            ("apt purge", "package purge (apt)"),
            ("pacman -S", "package install (pacman)"),
            ("pacman -R", "package removal (pacman)"),
            ("dnf install", "package install (dnf)"),
            ("pip install", "package install (pip)"),
            ("npm install -g", "global npm install"),
            ("systemctl ", "system service change (systemctl)"),
            ("service ", "system service change"),
            ("sudo ", "privileged command (sudo)"),
            ("ssh ", "remote command (ssh)"),
            ("scp ", "remote copy (scp)"),
            ("docker ", "docker command"),
            ("crontab ", "crontab change"),
        ] {
            if command.to_ascii_lowercase().contains(pat) {
                snap.warnings
                    .push(format!("{label} cannot be auto-undone"));
            }
        }

        // 1. Direct path extraction (works inside AND outside git repos, incl. ~/.config/...)
        for path in extract_candidate_paths(command, &cwd) {
            snap.record_path(&path);
        }

        // 2. Git working-tree snapshot (catches scripts, sed, python, cargo, etc. inside repo)
        if let Some(root) = git_toplevel(&cwd) {
            snap.pre_head = git_head(&root);
            let (modified, untracked) = git_status_paths(&root);
            for p in &modified {
                snap.record_path(p);
            }
            for p in &untracked {
                snap.record_path(p);
            }
            snap.pre_modified = modified;
            snap.pre_untracked = untracked;
            snap.git_root = Some(root);
        }

        snap
    }

    /// Record post-command git state so newly created/modified/deleted files are caught even
    /// when a command didn't name them directly (e.g. `python3 script.py`).
    pub fn capture_post(&mut self) {
        if self.skipped_read_only {
            return;
        }
        if let Some(root) = self.git_root.clone() {
            self.post_head = git_head(&root);
            let (modified, untracked) = git_status_paths(&root);
            self.post_modified = modified;
            self.post_untracked = untracked;
        }
    }

    fn record_path(&mut self, path: &Path) {
        if self.files.contains_key(path) {
            return;
        }
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() => {
                self.files.insert(
                    path.to_path_buf(),
                    FileSnapshot {
                        existed: true,
                        is_dir: true,
                        bytes: None,
                        #[cfg(unix)]
                        mode: None,
                    },
                );
            }
            Ok(meta) if meta.is_file() => {
                if meta.len() > MAX_FILE_BYTES
                    || self.total_bytes + meta.len() as usize > MAX_TOTAL_BYTES
                {
                    self.warnings.push(format!(
                        "{} too large to snapshot",
                        short_display(path, &self.cwd)
                    ));
                    return;
                }
                if let Ok(bytes) = fs::read(path) {
                    self.total_bytes += bytes.len();
                    #[cfg(unix)]
                    let mode = {
                        use std::os::unix::fs::PermissionsExt;
                        Some(meta.permissions().mode())
                    };
                    self.files.insert(
                        path.to_path_buf(),
                        FileSnapshot {
                            existed: true,
                            is_dir: false,
                            bytes: Some(bytes),
                            #[cfg(unix)]
                            mode,
                        },
                    );
                }
            }
            Ok(_) => {} // skip sockets/fifos/devices
            Err(_) => {
                // Did not exist before command — remember so we can delete it if created!
                self.files.insert(
                    path.to_path_buf(),
                    FileSnapshot {
                        existed: false,
                        is_dir: false,
                        bytes: None,
                        #[cfg(unix)]
                        mode: None,
                    },
                );
            }
        }
    }

    /// Revert all tracked file changes made by this command.
    pub fn revert(self, report: &mut UndoReport) {
        if self.skipped_read_only {
            report.skipped_read_only += 1;
            return;
        }
        report.warnings.extend(self.warnings.clone());

        let mut handled: BTreeSet<PathBuf> = BTreeSet::new();

        // 1. Revert explicitly snapshotted files (direct paths + pre-dirty git files)
        for (path, fsnap) in &self.files {
            if fsnap.is_dir {
                handled.insert(path.clone());
                continue;
            }
            if fsnap.existed {
                let Some(orig_bytes) = &fsnap.bytes else {
                    continue;
                };
                let same = fs::read(path).ok().as_deref() == Some(orig_bytes.as_slice());
                if !same {
                    if let Some(parent) = path.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    match fs::write(path, orig_bytes) {
                        Ok(()) => {
                            #[cfg(unix)]
                            if let Some(m) = fsnap.mode {
                                use std::os::unix::fs::PermissionsExt;
                                let _ = fs::set_permissions(path, fs::Permissions::from_mode(m));
                            }
                            report.restored.push(short_display(path, &self.cwd));
                        }
                        Err(e) => report.warnings.push(format!(
                            "failed to restore {}: {e}",
                            short_display(path, &self.cwd)
                        )),
                    }
                }
            } else if path.exists() {
                let ok = if path.is_dir() {
                    fs::remove_dir(path).is_ok()
                } else {
                    fs::remove_file(path).is_ok()
                };
                if ok {
                    report.removed.push(short_display(path, &self.cwd));
                } else {
                    report.warnings.push(format!(
                        "could not remove created {}",
                        short_display(path, &self.cwd)
                    ));
                }
            }
            handled.insert(path.clone());
        }

        // 2. Revert any newly untracked / newly modified git files missed by direct parsing
        if let Some(root) = &self.git_root {
            if self.pre_head != self.post_head {
                report
                    .warnings
                    .push("git HEAD changed (commit/reset/checkout not auto-reverted)".to_string());
            }

            // Newly created untracked files -> delete
            let mut new_untracked: Vec<PathBuf> = self
                .post_untracked
                .difference(&self.pre_untracked)
                .filter(|p| !handled.contains(*p))
                .cloned()
                .collect();
            new_untracked.sort_by_key(|p| std::cmp::Reverse(p.as_os_str().len()));
            for path in new_untracked {
                if !path.exists() {
                    continue;
                }
                let ok = if path.is_dir() {
                    fs::remove_dir_all(&path).is_ok()
                } else {
                    fs::remove_file(&path).is_ok()
                };
                if ok {
                    report.removed.push(short_display(&path, &self.cwd));
                    // Clean up empty newly-created parent dirs up to git root
                    let mut cur = path.parent();
                    while let Some(dir) = cur {
                        if dir == root || !dir.starts_with(root) {
                            break;
                        }
                        if fs::remove_dir(dir).is_err() {
                            break;
                        }
                        cur = dir.parent();
                    }
                }
            }

            // Newly modified/deleted tracked files -> restore exact bytes from pre_head
            if let Some(head) = &self.pre_head {
                for path in self.post_modified.difference(&self.pre_modified) {
                    if handled.contains(path) {
                        continue;
                    }
                    let Ok(rel) = path.strip_prefix(root) else {
                        continue;
                    };
                    if let Some(orig) = git_show_file(root, head, rel) {
                        if let Some(parent) = path.parent() {
                            let _ = fs::create_dir_all(parent);
                        }
                        if fs::write(path, orig).is_ok() {
                            report.restored.push(short_display(path, &self.cwd));
                        }
                    }
                }
            }
        }
    }
}

fn short_display(path: &Path, cwd: &Path) -> String {
    if let Ok(rel) = path.strip_prefix(cwd) {
        rel.display().to_string()
    } else if let Some(home) = dirs::home_dir() {
        if let Ok(rel) = path.strip_prefix(&home) {
            return format!("~/{}", rel.display());
        }
        path.display().to_string()
    } else {
        path.display().to_string()
    }
}

/// Conservative check: returns true ONLY when a command is clearly read-only.
pub fn is_read_only_command(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return true;
    }
    // Any redirection, command substitution that might hide writes, or tee -> NOT read-only
    let mut in_single = false;
    let mut in_double = false;
    let chars: Vec<char> = trimmed.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '>' if !in_single && !in_double => {
                // Ignore harmless `2>/dev/null`
                let rest: String = chars[i + 1..].iter().collect();
                if !rest.trim_start().starts_with("/dev/null") {
                    return false;
                }
            }
            _ => {}
        }
    }

    // Split on top-level `&&`, `||`, `;`, `|`
    for seg in split_shell_segments(trimmed) {
        let s = seg.trim();
        if s.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = s.split_whitespace().collect();
        let Some(&first) = tokens.first() else {
            continue;
        };
        let bin = Path::new(first)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(first);

        let ok = match bin {
            "ls" | "cat" | "head" | "tail" | "grep" | "egrep" | "fgrep" | "rg" | "wc"
            | "stat" | "file" | "which" | "type" | "pwd" | "whoami" | "id" | "uname"
            | "date" | "env" | "printenv" | "ps" | "df" | "du" | "free" | "echo"
            | "printf" | "true" | "false" | "test" | "[" | "basename" | "dirname"
            | "realpath" | "readlink" | "lsblk" | "lscpu" | "uptime" | "hostname"
            | "tree" | "nl" | "sort" | "uniq" | "cut" | "tr" | "less" | "more" => true,
            "sed" => !tokens.iter().any(|t| *t == "-i" || t.starts_with("-i")),
            "find" => !tokens.iter().any(|t| {
                matches!(*t, "-delete" | "-exec" | "-execdir" | "-ok" | "-okdir" | "-fprint" | "-fprintf")
            }),
            "git" => matches!(
                tokens.get(1).copied(),
                Some("status" | "log" | "diff" | "show" | "branch" | "tag" | "rev-parse" | "ls-files" | "remote" | "blame" | "grep")
            ),
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

fn split_shell_segments(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = cmd.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' if !in_double => {
                in_single = !in_single;
                cur.push(c);
            }
            '"' if !in_single => {
                in_double = !in_double;
                cur.push(c);
            }
            ';' | '|' | '\n' if !in_single && !in_double => {
                if c == '|' && chars.peek() == Some(&'|') {
                    chars.next();
                }
                out.push(std::mem::take(&mut cur));
            }
            '&' if !in_single && !in_double => {
                if chars.peek() == Some(&'&') {
                    chars.next();
                    out.push(std::mem::take(&mut cur));
                } else {
                    cur.push(c);
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

/// Extract candidate file/dir paths referenced in a shell command (redirects, args, `~`, `$HOME`).
fn extract_candidate_paths(command: &str, cwd: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut seen = BTreeSet::new();
    let home = dirs::home_dir();

    let mut add = |raw: &str| {
        let cleaned = raw
            .trim()
            .trim_matches(|c| matches!(c, '\'' | '"' | ';' | ')' | '(' | ','));
        if cleaned.is_empty()
            || cleaned == "/dev/null"
            || cleaned.starts_with('-')
            || cleaned.starts_with("http://")
            || cleaned.starts_with("https://")
            || cleaned.contains('*')
            || cleaned.contains('?')
            || cleaned.len() > 260
        {
            return;
        }
        let expanded = if cleaned == "~" {
            home.clone().unwrap_or_else(|| PathBuf::from(cleaned))
        } else if let Some(rest) = cleaned.strip_prefix("~/") {
            match &home {
                Some(h) => h.join(rest),
                None => return,
            }
        } else if let Some(rest) = cleaned.strip_prefix("$HOME/") {
            match &home {
                Some(h) => h.join(rest),
                None => return,
            }
        } else if cleaned.contains('$') {
            return;
        } else {
            let p = Path::new(cleaned);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                cwd.join(p)
            }
        };

        // Only snapshot plausible targets (existing files, or paths with slash/dot extension)
        let looks_like_file = expanded.exists()
            || cleaned.contains('/')
            || cleaned.contains('.');
        if looks_like_file && seen.insert(expanded.clone()) {
            paths.push(expanded);
        }
    };

    for seg in split_shell_segments(command) {
        let tokens: Vec<&str> = seg.split_whitespace().collect();
        let mut i = 0;
        while i < tokens.len() {
            let tok = tokens[i];
            if matches!(tok, ">" | ">>" | "1>" | "1>>" | "2>" | "2>>" | "&>") {
                if let Some(target) = tokens.get(i + 1) {
                    add(target);
                }
                i += 2;
                continue;
            }
            if let Some(target) = tok.strip_prefix(">>").or_else(|| tok.strip_prefix('>')) {
                add(target);
                i += 1;
                continue;
            }
            // Argument paths for common mutating commands
            if i > 0 && !tok.starts_with('-') {
                let head = Path::new(tokens[0])
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(tokens[0]);
                if matches!(
                    head,
                    "rm" | "mv" | "cp" | "touch" | "mkdir" | "rmdir" | "chmod" | "chown"
                        | "sed" | "tee" | "ln" | "truncate" | "python" | "python3" | "node"
                        | "sh" | "bash" | "install" | "tar" | "unzip"
                ) {
                    add(tok);
                }
            }
            i += 1;
        }
    }
    paths
}

fn git_toplevel(cwd: &Path) -> Option<PathBuf> {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(cwd)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(PathBuf::from(s))
    }
}

fn git_head(root: &Path) -> Option<String> {
    let out = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

fn git_status_paths(root: &Path) -> (BTreeSet<PathBuf>, BTreeSet<PathBuf>) {
    let mut modified = BTreeSet::new();
    let mut untracked = BTreeSet::new();
    let Ok(out) = Command::new("git")
        .args(["status", "--porcelain=v1", "-z"])
        .current_dir(root)
        .output()
    else {
        return (modified, untracked);
    };
    if !out.status.success() {
        return (modified, untracked);
    }
    let mut parts = out.stdout.split(|b| *b == 0);
    while let Some(entry) = parts.next() {
        if entry.len() < 4 {
            continue;
        }
        let xy = &entry[0..2];
        let rel = String::from_utf8_lossy(&entry[3..]);
        let full = root.join(rel.as_ref());
        if xy == b"??" {
            untracked.insert(full);
        } else {
            modified.insert(full);
            // Renamed/copied entries emit a second NUL-terminated path
            if xy[0] == b'R' || xy[0] == b'C' {
                if let Some(orig) = parts.next() {
                    if !orig.is_empty() {
                        modified.insert(root.join(String::from_utf8_lossy(orig).as_ref()));
                    }
                }
            }
        }
    }
    (modified, untracked)
}

fn git_show_file(root: &Path, rev: &str, rel: &Path) -> Option<Vec<u8>> {
    let spec = format!("{rev}:{}", rel.to_string_lossy().replace('\\', "/"));
    let out = Command::new("git")
        .args(["show", &spec])
        .current_dir(root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    if out.stdout.len() > MAX_FILE_BYTES as usize {
        return None;
    }
    Some(out.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_classification() {
        assert!(is_read_only_command("ls -la"));
        assert!(is_read_only_command("cat README.md | head -n 20"));
        assert!(is_read_only_command("git status && git log -n 5"));
        assert!(is_read_only_command("sed -n '1,10p' src/main.rs"));
        assert!(is_read_only_command("find . -name '*.rs'"));

        assert!(!is_read_only_command("echo hi > test.txt"));
        assert!(!is_read_only_command("sed -i 's/a/b/' src/main.rs"));
        assert!(!is_read_only_command("rm -f temp.txt"));
        assert!(!is_read_only_command("find . -delete"));
        assert!(!is_read_only_command("git commit -m test"));
        assert!(!is_read_only_command("python3 fix.py"));
    }

    #[test]
    fn snapshot_reverts_modify_and_create() {
        let dir = std::env::temp_dir().join(format!("pluto_undo_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let existing = dir.join("note.txt");
        let created = dir.join("new.txt");
        fs::write(&existing, b"original").unwrap();

        let cmd = format!(
            "echo modified > {} && echo hello > {}",
            existing.display(),
            created.display()
        );
        let mut snap = BashUndoSnapshot::capture_pre(&cmd);
        assert!(!snap.skipped_read_only);

        fs::write(&existing, b"modified").unwrap();
        fs::write(&created, b"hello").unwrap();
        snap.capture_post();

        let mut report = UndoReport::default();
        snap.revert(&mut report);

        assert_eq!(fs::read(&existing).unwrap(), b"original");
        assert!(!created.exists());
        assert_eq!(report.restored.len(), 1);
        assert_eq!(report.removed.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn irreversible_warning_flagged() {
        let snap = BashUndoSnapshot::capture_pre("curl -X POST https://example.com/hook");
        assert!(!snap.skipped_read_only);
        assert!(!snap.warnings.is_empty());
    }
}
