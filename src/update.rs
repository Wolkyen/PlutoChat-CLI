use std::fs::{self, File};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;

const LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/Wolkyen/PlutoChat-CLI/releases/latest";
const ALLOWED_DOWNLOAD_PREFIX: &str =
    "https://github.com/Wolkyen/PlutoChat-CLI/releases/download/";

#[derive(Debug, Deserialize)]
struct ReleaseInfo {
    tag_name: String,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Deserialize)]
struct ReleaseAsset {
    name: String,
    size: u64,
    browser_download_url: String,
}

#[derive(Debug, Clone, Copy)]
struct TargetPlatform {
    label: &'static str,
    asset_suffix: &'static str,
}

fn detect_platform() -> Result<TargetPlatform, String> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        Ok(TargetPlatform {
            label: "Linux (64-bit x86_64)",
            asset_suffix: "linux-x86_64",
        })
    }
    #[cfg(all(target_os = "linux", target_arch = "x86"))]
    {
        Ok(TargetPlatform {
            label: "Linux (32-bit x86)",
            asset_suffix: "linux-i686",
        })
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        Ok(TargetPlatform {
            label: "Linux (64-bit ARM64)",
            asset_suffix: "linux-arm64",
        })
    }
    #[cfg(all(target_os = "linux", target_arch = "arm"))]
    {
        Ok(TargetPlatform {
            label: "Linux (32-bit ARMv7)",
            asset_suffix: "linux-armv7",
        })
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        Ok(TargetPlatform {
            label: "macOS (Apple Silicon)",
            asset_suffix: "macos-arm64",
        })
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        Ok(TargetPlatform {
            label: "Windows (64-bit x86_64)",
            asset_suffix: "windows-x86_64.exe",
        })
    }
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86"),
        all(target_os = "linux", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "arm"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64"),
    )))]
    {
        Err(format!(
            "No prebuilt binary is available for {}/{}. Build from source using ./install.sh or .\\install.ps1.",
            std::env::consts::OS,
            std::env::consts::ARCH
        ))
    }
}

pub fn cleanup_old_binary() {
    #[cfg(windows)]
    {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                for name in ["plutochat.exe.old", "pluto.exe.old", "plutocli.exe.old"] {
                    let old = dir.join(name);
                    if old.exists() {
                        let _ = fs::remove_file(old);
                    }
                }
            }
        }
    }
}

pub async fn run_update(force: bool) -> i32 {
    let platform = match detect_platform() {
        Ok(p) => p,
        Err(msg) => {
            eprintln!("error: {msg}");
            return 1;
        }
    };

    let current_ver = env!("CARGO_PKG_VERSION");
    println!("Detected platform: {}", platform.label);
    println!("Checking for updates (current: v{current_ver})...");

    let client = match reqwest::Client::builder()
        .user_agent(concat!("plutochat/", env!("CARGO_PKG_VERSION")))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: failed to initialize HTTP client: {e}");
            return 1;
        }
    };

    let resp = match client
        .get(LATEST_RELEASE_API)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: failed to check GitHub releases: {e}");
            return 1;
        }
    };

    if !resp.status().is_success() {
        eprintln!(
            "error: GitHub release check failed (HTTP {}).",
            resp.status().as_u16()
        );
        return 1;
    }

    let release: ReleaseInfo = match resp.json().await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: failed to parse release metadata: {e}");
            return 1;
        }
    };

    let latest_tag = release.tag_name.trim().to_string();
    let latest_ver = latest_tag.trim_start_matches('v');

    if !force && !is_newer_version(latest_ver, current_ver) {
        println!("Already up to date (v{current_ver}).");
        return 0;
    }

    let expected_exact = format!("plutochat-{latest_tag}-{}", platform.asset_suffix);
    let Some(asset) = release
        .assets
        .iter()
        .find(|a| a.name == expected_exact)
        .or_else(|| {
            let suffix = format!("-{}", platform.asset_suffix);
            release.assets.iter().find(|a| a.name.ends_with(&suffix))
        })
    else {
        eprintln!(
            "error: release {latest_tag} does not include a binary for {} ({expected_exact}).",
            platform.label
        );
        return 1;
    };

    if !asset.browser_download_url.starts_with(ALLOWED_DOWNLOAD_PREFIX) {
        eprintln!("error: unexpected download URL rejected for safety.");
        return 1;
    }

    let raw_exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: could not locate current executable: {e}");
            return 1;
        }
    };
    let target_exe = fs::canonicalize(&raw_exe).unwrap_or(raw_exe);
    let current_size = fs::metadata(&target_exe).ok().map(|m| m.len());

    // On Windows, sibling copies (pluto.exe / plutochat.exe / plutocli.exe) may also be updated.
    let copy_count = count_install_copies(&target_exe);
    let download_bytes = asset.size;
    let total_disk_bytes = download_bytes.saturating_mul(copy_count as u64);

    println!();
    println!("Update available: v{current_ver} -> {latest_tag}");
    println!("Binary: {} ({})", asset.name, format_bytes(download_bytes));
    if let Some(cur) = current_size {
        let cur_total = cur.saturating_mul(copy_count as u64);
        let delta = total_disk_bytes as i64 - cur_total as i64;
        let delta_str = if delta >= 0 {
            format!("+{}", format_bytes(delta as u64))
        } else {
            format!("-{}", format_bytes(delta.unsigned_abs()))
        };
        if copy_count > 1 {
            println!(
                "Space needed: {} download · {} total across {} commands (net change: {})",
                format_bytes(download_bytes),
                format_bytes(total_disk_bytes),
                copy_count,
                delta_str
            );
        } else {
            println!(
                "Space needed: {} (net change: {})",
                format_bytes(download_bytes),
                delta_str
            );
        }
    } else {
        println!("Space needed: {}", format_bytes(total_disk_bytes));
    }
    println!("Your settings and API keys will be preserved.");
    println!();

    match prompt_yes_no("Install update? [y/n]: ") {
        Ok(true) => {}
        Ok(false) => {
            println!("Update cancelled.");
            return 0;
        }
        Err(e) => {
            eprintln!("error: failed to read input: {e}");
            return 1;
        }
    }

    let Some(parent_dir) = target_exe.parent() else {
        eprintln!("error: invalid executable path.");
        return 1;
    };

    let tmp_path = match make_temp_path(parent_dir) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };

    if let Err(e) = download_with_progress(
        &client,
        &asset.browser_download_url,
        asset.size,
        &tmp_path,
    )
    .await
    {
        let _ = fs::remove_file(&tmp_path);
        eprintln!("\nerror: {e}");
        return 1;
    }

    if let Err(e) = verify_downloaded_binary(&tmp_path, asset.size) {
        let _ = fs::remove_file(&tmp_path);
        eprintln!("error: {e}");
        return 1;
    }

    if let Err(e) = install_downloaded_binary(&tmp_path, &target_exe) {
        let _ = fs::remove_file(&tmp_path);
        eprintln!("error: failed to replace binary: {e}");
        return 1;
    }

    println!("Updated PlutoChat CLI to {latest_tag}. Settings and API keys preserved.");
    0
}

async fn download_with_progress(
    client: &reqwest::Client,
    url: &str,
    expected_size: u64,
    dest: &Path,
) -> Result<(), String> {
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("download failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("download failed (HTTP {})", resp.status().as_u16()));
    }

    let total = resp.content_length().unwrap_or(expected_size);
    let mut file = File::create(dest).map_err(|e| format!("cannot create temp file: {e}"))?;
    let mut stream = resp.bytes_stream();

    let mut downloaded: u64 = 0;
    let started = Instant::now();
    let mut last_draw = Instant::now() - Duration::from_secs(1);

    draw_progress(0, total, 0.0);

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("download interrupted: {e}"))?;
        file.write_all(&bytes)
            .map_err(|e| format!("failed writing binary: {e}"))?;
        downloaded += bytes.len() as u64;

        let now = Instant::now();
        if now.duration_since(last_draw) >= Duration::from_millis(50) || downloaded >= total {
            let elapsed = now.duration_since(started).as_secs_f64().max(0.001);
            let speed = downloaded as f64 / elapsed;
            draw_progress(downloaded, total, speed);
            last_draw = now;
        }
    }

    file.sync_all()
        .map_err(|e| format!("failed syncing downloaded binary: {e}"))?;

    let elapsed = started.elapsed().as_secs_f64().max(0.001);
    draw_progress(downloaded, total.max(downloaded), downloaded as f64 / elapsed);
    println!();
    Ok(())
}

fn draw_progress(downloaded: u64, total: u64, bytes_per_sec: f64) {
    const BAR_W: usize = 24;
    let speed_str = format!("{}/s", format_bytes(bytes_per_sec as u64));

    if total > 0 {
        let ratio = (downloaded as f64 / total as f64).clamp(0.0, 1.0);
        let filled = ((ratio * BAR_W as f64).round() as usize).min(BAR_W);
        let pct = (ratio * 100.0).round() as u64;
        let bar = if filled >= BAR_W {
            "=".repeat(BAR_W)
        } else if filled == 0 {
            " ".repeat(BAR_W)
        } else {
            format!(
                "{}>{}",
                "=".repeat(filled - 1),
                " ".repeat(BAR_W - filled)
            )
        };
        print!(
            "\rDownloading [{bar}] {pct:>3}%  {} / {}  ({speed_str})   ",
            format_bytes(downloaded),
            format_bytes(total)
        );
    } else {
        print!(
            "\rDownloading {}  ({speed_str})   ",
            format_bytes(downloaded)
        );
    }
    let _ = io::stdout().flush();
}

fn verify_downloaded_binary(path: &Path, expected_size: u64) -> Result<(), String> {
    let meta = fs::metadata(path).map_err(|e| format!("could not inspect download: {e}"))?;
    let actual_size = meta.len();
    if actual_size == 0 {
        return Err("downloaded file is empty".to_string());
    }
    if expected_size > 0 && actual_size != expected_size {
        return Err(format!(
            "download size mismatch (expected {} bytes, got {} bytes)",
            expected_size, actual_size
        ));
    }

    let mut header = [0u8; 4];
    {
        use std::io::Read;
        let mut f = File::open(path).map_err(|e| format!("could not read download: {e}"))?;
        f.read_exact(&mut header)
            .map_err(|_| "downloaded file is too small to be a valid binary".to_string())?;
    }

    #[cfg(target_os = "linux")]
    {
        if &header != b"\x7fELF" {
            return Err("downloaded file is not a valid Linux ELF binary".to_string());
        }
    }
    #[cfg(target_os = "macos")]
    {
        let valid_macho = header == [0xcf, 0xfa, 0xed, 0xfe]
            || header == [0xfe, 0xed, 0xfa, 0xcf]
            || header == [0xca, 0xfe, 0xba, 0xbe]
            || header == [0xbe, 0xba, 0xfe, 0xca];
        if !valid_macho {
            return Err("downloaded file is not a valid macOS Mach-O binary".to_string());
        }
    }
    #[cfg(target_os = "windows")]
    {
        if &header[..2] != b"MZ" {
            return Err("downloaded file is not a valid Windows executable".to_string());
        }
    }

    Ok(())
}

fn install_downloaded_binary(tmp_path: &Path, target_exe: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(tmp_path, fs::Permissions::from_mode(0o755))?;
        fs::rename(tmp_path, target_exe)?;

        // If any sibling aliases exist as separate non-symlink files, keep them in sync too
        if let Some(dir) = target_exe.parent() {
            for name in ["plutochat", "pluto", "plutocli"] {
                let sibling = dir.join(name);
                if sibling == target_exe {
                    continue;
                }
                if let Ok(meta) = fs::symlink_metadata(&sibling) {
                    if meta.file_type().is_file() {
                        if let Ok(copy_tmp) = make_temp_path(dir) {
                            if fs::copy(target_exe, &copy_tmp).is_ok() {
                                let _ = fs::set_permissions(
                                    &copy_tmp,
                                    fs::Permissions::from_mode(0o755),
                                );
                                if fs::rename(&copy_tmp, &sibling).is_err() {
                                    let _ = fs::remove_file(&copy_tmp);
                                }
                            } else {
                                let _ = fs::remove_file(&copy_tmp);
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[cfg(windows)]
    {
        // Windows locks running executables against overwrite, but allows renaming them.
        let backup = target_exe.with_extension("exe.old");
        let _ = fs::remove_file(&backup);
        fs::rename(target_exe, &backup)?;
        if let Err(e) = fs::rename(tmp_path, target_exe) {
            let _ = fs::rename(&backup, target_exe);
            return Err(e);
        }
        let _ = fs::remove_file(&backup);

        // Also update sibling alias copies created by install.ps1
        if let Some(dir) = target_exe.parent() {
            for name in ["plutochat.exe", "pluto.exe", "plutocli.exe"] {
                let sibling = dir.join(name);
                if sibling == target_exe || !sibling.exists() {
                    continue;
                }
                let sib_backup = sibling.with_extension("exe.old");
                let _ = fs::remove_file(&sib_backup);
                let _ = fs::rename(&sibling, &sib_backup);
                if fs::copy(target_exe, &sibling).is_err() {
                    let _ = fs::rename(&sib_backup, &sibling);
                } else {
                    let _ = fs::remove_file(&sib_backup);
                }
            }
        }
        Ok(())
    }
}

fn count_install_copies(target_exe: &Path) -> usize {
    let Some(dir) = target_exe.parent() else {
        return 1;
    };
    let mut count = 1usize;

    #[cfg(windows)]
    let names = ["plutochat.exe", "pluto.exe", "plutocli.exe"];
    #[cfg(not(windows))]
    let names = ["plutochat", "pluto", "plutocli"];

    for name in names {
        let sibling = dir.join(name);
        if sibling == target_exe {
            continue;
        }
        if let Ok(meta) = fs::symlink_metadata(&sibling) {
            if meta.file_type().is_file() {
                count += 1;
            }
        }
    }
    count
}

fn make_temp_path(dir: &Path) -> io::Result<PathBuf> {
    let mut rand_suffix = [0u8; 8];
    SystemRandom::new()
        .fill(&mut rand_suffix)
        .map_err(|_| io::Error::new(io::ErrorKind::Other, "failed to generate random suffix"))?;
    let hex: String = rand_suffix.iter().map(|b| format!("{b:02x}")).collect();
    Ok(dir.join(format!(".plutochat.update.{hex}.tmp")))
}

fn is_newer_version(latest: &str, current: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        s.trim_start_matches('v')
            .split(['.', '-'])
            .take_while(|p| p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty())
            .filter_map(|p| p.parse::<u64>().ok())
            .collect()
    };
    let l = parse(latest);
    let c = parse(current);
    if l.is_empty() || c.is_empty() {
        return latest != current;
    }
    let max_len = l.len().max(c.len());
    for i in 0..max_len {
        let lv = l.get(i).copied().unwrap_or(0);
        let cv = c.get(i).copied().unwrap_or(0);
        if lv != cv {
            return lv > cv;
        }
    }
    false
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn prompt_yes_no(prompt: &str) -> io::Result<bool> {
    let stdin = io::stdin();
    let mut handle = stdin.lock();
    let mut line = String::new();
    let mut current_prompt = prompt;

    loop {
        eprint!("{current_prompt}");
        io::stderr().flush()?;
        line.clear();
        let n = handle.read_line(&mut line)?;
        if n == 0 {
            return Ok(false);
        }
        match line.trim().to_ascii_lowercase().as_str() {
            "y" => return Ok(true),
            "n" => return Ok(false),
            _ => {
                current_prompt = "Please enter y or n: ";
            }
        }
    }
}
