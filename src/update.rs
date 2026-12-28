use std::fs::{self, File};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use futures_util::StreamExt;
use ring::digest::{Context, SHA256};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};

const LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/Wolkyen/PlutoChat-CLI/releases/latest";
const UPDATE_CACHE_TTL_SECS: u64 = 24 * 60 * 60;

#[derive(Debug, Serialize, Deserialize)]
struct UpdateCheckCache {
    checked_at_unix: u64,
    latest_tag: String,
}

fn update_cache_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        dirs::config_dir().map(|d| d.join("plutochat").join("update_check.json"))
    }
    #[cfg(not(windows))]
    {
        dirs::home_dir().map(|h| h.join(".config").join("plutochat").join("update_check.json"))
    }
}

/// Silent non-blocking startup update check, cached locally for 24h (`update_check.json`).
/// Never touches `config.json`, returns `Some("vX.Y.Z")` only if strictly newer than current.
pub async fn check_latest_version_cached() -> Option<String> {
    let current = env!("CARGO_PKG_VERSION");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    let cache_path = update_cache_path();

    if let Some(path) = &cache_path {
        if let Ok(raw) = fs::read_to_string(path) {
            if let Ok(cache) = serde_json::from_str::<UpdateCheckCache>(&raw) {
                if now.saturating_sub(cache.checked_at_unix) < UPDATE_CACHE_TTL_SECS {
                    return is_newer_version(&cache.latest_tag, current).then_some(cache.latest_tag);
                }
            }
        }
    }

    let client = reqwest::Client::builder()
        .user_agent(concat!("plutochat/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?;
    let resp = client.get(LATEST_RELEASE_API).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let info: ReleaseInfo = resp.json().await.ok()?;
    let tag = info.tag_name.trim().to_string();
    if tag.is_empty() {
        return None;
    }

    if let Some(path) = &cache_path {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let cache = UpdateCheckCache {
            checked_at_unix: now,
            latest_tag: tag.clone(),
        };
        if let Ok(json) = serde_json::to_string(&cache) {
            let tmp = path.with_extension("json.tmp");
            if fs::write(&tmp, json).is_ok() {
                let _ = fs::rename(&tmp, path);
            }
        }
    }

    is_newer_version(&tag, current).then_some(tag)
}
const ALLOWED_DOWNLOAD_PREFIX: &str =
    "https://github.com/Wolkyen/PlutoChat-CLI/releases/download/";
const MAX_BINARY_BYTES: u64 = 50 * 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 64 * 1024;

/// Pinned offline Ed25519 public key used to verify `SHA256SUMS.sig` on every release.
/// The private key is kept offline and never stored in GitHub or CI.
const RELEASE_SIGNING_PUBKEY: [u8; 32] = [
    0xf7, 0xaa, 0x94, 0xd1, 0xd1, 0x4e, 0x40, 0x9f,
    0x21, 0x16, 0x7f, 0xf2, 0xda, 0xa4, 0xd8, 0xea,
    0xde, 0xa8, 0x3e, 0x85, 0xe2, 0x8a, 0xed, 0x75,
    0xd3, 0x74, 0x6b, 0xa2, 0xe1, 0x65, 0x1b, 0x1e,
];

fn is_allowed_download_host(host: &str) -> bool {
    matches!(
        host,
        "github.com"
            | "api.github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
    )
}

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
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                return attempt.error("too many redirects");
            }
            let url = attempt.url();
            if url.scheme() != "https" {
                return attempt.error("non-HTTPS redirect rejected");
            }
            match url.host_str() {
                Some(h) if is_allowed_download_host(h) => attempt.follow(),
                _ => attempt.error("redirect to untrusted host rejected"),
            }
        }))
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

    if asset.size == 0 || asset.size > MAX_BINARY_BYTES {
        eprintln!("error: release asset size out of allowed bounds.");
        return 1;
    }

    // Require signed release manifest (SHA256SUMS + SHA256SUMS.sig) before downloading or installing.
    let Some(sums_asset) = release.assets.iter().find(|a| a.name == "SHA256SUMS") else {
        eprintln!(
            "error: release {latest_tag} is missing SHA256SUMS — refusing unverified update."
        );
        return 1;
    };
    let Some(sig_asset) = release.assets.iter().find(|a| a.name == "SHA256SUMS.sig") else {
        eprintln!(
            "error: release {latest_tag} is missing SHA256SUMS.sig — refusing unsigned update."
        );
        return 1;
    };
    if !sums_asset
        .browser_download_url
        .starts_with(ALLOWED_DOWNLOAD_PREFIX)
        || !sig_asset
            .browser_download_url
            .starts_with(ALLOWED_DOWNLOAD_PREFIX)
    {
        eprintln!("error: unexpected manifest URL rejected for safety.");
        return 1;
    }

    let expected_sha256 = match fetch_and_verify_manifest(
        &client,
        &sums_asset.browser_download_url,
        &sig_asset.browser_download_url,
        &latest_tag,
        &asset.name,
    )
    .await
    {
        Ok(digest) => digest,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };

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

    let actual_sha256 = match download_with_progress(
        &client,
        &asset.browser_download_url,
        asset.size,
        &tmp_path,
    )
    .await
    {
        Ok(digest) => digest,
        Err(e) => {
            let _ = fs::remove_file(&tmp_path);
            eprintln!("\nerror: {e}");
            return 1;
        }
    };

    if !ct_eq_32(&actual_sha256, &expected_sha256) {
        let _ = fs::remove_file(&tmp_path);
        eprintln!(
            "error: SHA-256 checksum mismatch — downloaded binary does not match signed release manifest."
        );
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

    println!("Verified signature & checksum. Updated PlutoChat CLI to {latest_tag}. Settings and API keys preserved.");
    0
}

async fn fetch_small_asset(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("failed downloading release manifest: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "failed downloading release manifest (HTTP {})",
            resp.status().as_u16()
        ));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("failed reading release manifest: {e}"))?;
    if bytes.is_empty() || bytes.len() > MAX_MANIFEST_BYTES {
        return Err("release manifest size is invalid".to_string());
    }
    Ok(bytes.to_vec())
}

async fn fetch_and_verify_manifest(
    client: &reqwest::Client,
    sums_url: &str,
    sig_url: &str,
    expected_tag: &str,
    asset_name: &str,
) -> Result<[u8; 32], String> {
    let sums_bytes = fetch_small_asset(client, sums_url).await?;
    let sig_bytes = fetch_small_asset(client, sig_url).await?;

    let sig_raw = if sig_bytes.len() == 64 {
        sig_bytes
    } else {
        let s = std::str::from_utf8(&sig_bytes)
            .map_err(|_| "invalid signature encoding".to_string())?
            .trim();
        let decoded = B64
            .decode(s)
            .map_err(|_| "invalid base64 release signature".to_string())?;
        if decoded.len() != 64 {
            return Err("invalid Ed25519 signature length".to_string());
        }
        decoded
    };

    let verifier = UnparsedPublicKey::new(&ED25519, &RELEASE_SIGNING_PUBKEY);
    verifier.verify(&sums_bytes, &sig_raw).map_err(|_| {
        "Ed25519 signature verification failed — update rejected for security.".to_string()
    })?;

    let manifest = std::str::from_utf8(&sums_bytes)
        .map_err(|_| "release manifest is not valid UTF-8".to_string())?;

    let expected_header = format!("# tag: {expected_tag}");
    let first_line = manifest.lines().next().unwrap_or("").trim();
    if first_line != expected_header {
        return Err(format!(
            "signed manifest tag mismatch (expected '{expected_header}') — update rejected."
        ));
    }

    for line in manifest.lines().skip(1) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hex_hash) = parts.next() else {
            continue;
        };
        let Some(name) = parts.next() else {
            continue;
        };
        if name == asset_name {
            return parse_sha256_hex(hex_hash);
        }
    }

    Err(format!(
        "signed manifest does not contain an entry for '{asset_name}'."
    ))
}

fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn parse_sha256_hex(hex: &str) -> Result<[u8; 32], String> {
    if hex.len() != 64 {
        return Err("invalid SHA-256 length in manifest".to_string());
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let byte_str = &hex[i * 2..i * 2 + 2];
        *slot = u8::from_str_radix(byte_str, 16)
            .map_err(|_| "invalid SHA-256 hex in manifest".to_string())?;
    }
    Ok(out)
}

async fn download_with_progress(
    client: &reqwest::Client,
    url: &str,
    expected_size: u64,
    dest: &Path,
) -> Result<[u8; 32], String> {
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("download failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("download failed (HTTP {})", resp.status().as_u16()));
    }

    let total = resp.content_length().unwrap_or(expected_size);
    if total > MAX_BINARY_BYTES {
        return Err("download exceeds maximum allowed binary size".to_string());
    }
    let mut file = File::create(dest).map_err(|e| format!("cannot create temp file: {e}"))?;
    let mut stream = resp.bytes_stream();
    let mut hasher = Context::new(&SHA256);

    let mut downloaded: u64 = 0;
    let started = Instant::now();
    let mut last_draw = Instant::now() - Duration::from_secs(1);

    draw_progress(0, total, 0.0);

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("download interrupted: {e}"))?;
        downloaded += bytes.len() as u64;
        if downloaded > MAX_BINARY_BYTES {
            return Err("download exceeded maximum allowed binary size".to_string());
        }
        hasher.update(&bytes);
        file.write_all(&bytes)
            .map_err(|e| format!("failed writing binary: {e}"))?;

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

    let digest = hasher.finish();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_ref());
    Ok(out)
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
    prompt_yes_no_from(&mut handle, prompt)
}

/// y/n prompt reading from an arbitrary buffered reader (e.g. `/dev/tty` when
/// stdin carries piped data). The prompt itself is always written to stderr.
pub fn prompt_yes_no_from(reader: &mut dyn BufRead, prompt: &str) -> io::Result<bool> {
    let mut line = String::new();
    let mut current_prompt = prompt;

    loop {
        eprint!("{current_prompt}");
        io::stderr().flush()?;
        line.clear();
        let n = reader.read_line(&mut line)?;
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
