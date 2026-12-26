use std::net::IpAddr;
use std::sync::OnceLock;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::process::Command;

const MAX_OUTPUT_CHARS: usize = 8000;
const MAX_FETCH_CHARS: usize = 2000;
const MAX_FETCH_RAW_BYTES: usize = 512 * 1024;
const MAX_FETCH_REDIRECTS: usize = 5;

fn no_redirect_client() -> Option<&'static reqwest::Client> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .user_agent(concat!("plutochat/", env!("CARGO_PKG_VERSION")))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .ok()
        })
        .as_ref()
}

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

/// Validate URL scheme, literal host, and resolved DNS records against private/local IPs.
async fn validate_public_url(url: &reqwest::Url) -> Result<(), String> {
    match url.scheme() {
        "http" | "https" => {}
        other => {
            return Err(format!(
                "error: unsupported URL scheme '{other}' (only http/https allowed)"
            ));
        }
    }

    let Some(host) = url.host_str() else {
        return Err("error: URL is missing a host".to_string());
    };
    if is_blocked_host(host) {
        return Err("error: fetching local or private network addresses is blocked".to_string());
    }

    let port = url.port_or_known_default().unwrap_or(80);
    if let Ok(addrs) = tokio::net::lookup_host((host, port)).await {
        for addr in addrs {
            if is_private_ip(addr.ip()) {
                return Err(
                    "error: fetching local or private network addresses is blocked".to_string(),
                );
            }
        }
    }
    Ok(())
}

/// Fetch clean plain text from an HTTP/HTTPS URL, stripping HTML, scripts, styles,
/// images, videos, SVGs, and other non-text elements, strictly capped at 2000 chars.
pub async fn web_fetch(fallback_client: reqwest::Client, raw_url: String) -> String {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return "error: empty URL".to_string();
    }

    let mut current_url = match reqwest::Url::parse(trimmed) {
        Ok(u) => u,
        Err(_) => match reqwest::Url::parse(&format!("https://{trimmed}")) {
            Ok(u) => u,
            Err(e) => return format!("error: invalid URL ({e})"),
        },
    };

    let client = no_redirect_client().unwrap_or(&fallback_client);
    let mut hops = 0usize;

    let resp = loop {
        if let Err(err) = validate_public_url(&current_url).await {
            return err;
        }

        let r = match tokio::time::timeout(
            Duration::from_secs(20),
            client
                .get(current_url.clone())
                .header(
                    "Accept",
                    "text/html, text/plain, application/json;q=0.9, */*;q=0.1",
                )
                .send(),
        )
        .await
        {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => return format!("error: failed to fetch URL: {e}"),
            Err(_) => return "error: fetch timed out after 20s".to_string(),
        };

        if r.status().is_redirection() {
            let Some(loc) = r
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            else {
                return format!("error: redirect without Location header from {}", current_url);
            };
            if hops >= MAX_FETCH_REDIRECTS {
                return "error: too many redirects".to_string();
            }
            let next_url = match current_url.join(loc) {
                Ok(u) => u,
                Err(e) => return format!("error: invalid redirect URL ({e})"),
            };
            hops += 1;
            current_url = next_url;
            continue;
        }

        break r;
    };

    // Final safety check on response URL
    if let Err(err) = validate_public_url(resp.url()).await {
        return err;
    }

    let status = resp.status();
    if !status.is_success() {
        return format!("error: HTTP {} from {}", status.as_u16(), resp.url());
    }

    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("text/html")
        .to_lowercase();

    // Ignore binary / media responses (images, videos, audio, archives, etc.)
    if content_type.starts_with("image/")
        || content_type.starts_with("video/")
        || content_type.starts_with("audio/")
        || content_type.starts_with("font/")
        || content_type.contains("application/octet-stream")
        || content_type.contains("application/pdf")
        || content_type.contains("application/zip")
    {
        return format!("error: skipped non-text content ({content_type})");
    }

    // Stream body up to MAX_FETCH_RAW_BYTES so huge pages can't exhaust memory
    let mut raw_bytes: Vec<u8> = Vec::new();
    let mut stream = resp.bytes_stream();
    let read_res = tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(b) => {
                    let remaining = MAX_FETCH_RAW_BYTES.saturating_sub(raw_bytes.len());
                    if remaining == 0 {
                        break;
                    }
                    let take = b.len().min(remaining);
                    raw_bytes.extend_from_slice(&b[..take]);
                    if raw_bytes.len() >= MAX_FETCH_RAW_BYTES {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    })
    .await;

    if read_res.is_err() && raw_bytes.is_empty() {
        return "error: timed out while reading response body".to_string();
    }

    let body = String::from_utf8_lossy(&raw_bytes);
    let extracted = if content_type.contains("html") || content_type.contains("xml") {
        extract_text_from_html(&body)
    } else {
        normalize_whitespace(&body)
    };

    if extracted.is_empty() {
        return "No readable text content found at URL.".to_string();
    }

    cap_chars(&extracted, MAX_FETCH_CHARS)
}

fn is_blocked_host(host: &str) -> bool {
    let h = host.trim_matches(|c| c == '[' || c == ']').to_lowercase();
    if h == "localhost"
        || h.ends_with(".localhost")
        || h.ends_with(".local")
        || h.ends_with(".internal")
    {
        return true;
    }
    if let Ok(ip) = h.parse::<IpAddr>() {
        return is_private_ip(ip);
    }
    false
}

fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0b1100_0000) == 64)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private_ip(IpAddr::V4(v4));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

/// Robustly extract clean plain text from HTML while ignoring scripts, styles,
/// images, videos, audio, SVGs, canvases, iframes, templates, and comments.
fn extract_text_from_html(html: &str) -> String {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut out = String::with_capacity(len.min(8192));
    let mut skip_tag: Option<&'static str> = None;

    while i < len {
        // HTML comment <!-- ... -->
        if bytes[i] == b'<' && html[i..].starts_with("<!--") {
            if let Some(end) = html[i + 4..].find("-->") {
                i += 4 + end + 3;
                continue;
            } else {
                break;
            }
        }

        if bytes[i] == b'<' {
            // Find tag end `>` (respecting quoted attribute values)
            let mut j = i + 1;
            let mut quote: Option<u8> = None;
            while j < len {
                let b = bytes[j];
                match quote {
                    Some(q) if b == q => quote = None,
                    None if b == b'"' || b == b'\'' => quote = Some(b),
                    None if b == b'>' => break,
                    _ => {}
                }
                j += 1;
            }
            if j >= len {
                break;
            }

            let tag_inner = html[i + 1..j].trim();
            i = j + 1;

            if tag_inner.is_empty() || tag_inner.starts_with('!') || tag_inner.starts_with('?') {
                continue;
            }

            let is_closing = tag_inner.starts_with('/');
            let name_part = tag_inner.trim_start_matches('/').trim_start();
            let tag_name: String = name_part
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == ':')
                .collect::<String>()
                .to_ascii_lowercase();
            let self_closing = tag_inner.ends_with('/');

            if let Some(active_skip) = skip_tag {
                if is_closing && tag_name == active_skip {
                    skip_tag = None;
                }
                continue;
            }

            if !is_closing && !self_closing {
                if let Some(s) = ignored_container_tag(&tag_name) {
                    skip_tag = Some(s);
                    continue;
                }
            }

            // Insert spacing/newlines around block-level tags
            if is_block_tag(&tag_name) {
                out.push('\n');
            } else if tag_name == "td" || tag_name == "th" {
                out.push(' ');
            }
            continue;
        }

        if skip_tag.is_some() {
            i += 1;
            continue;
        }

        // Collect text until next `<`
        let start = i;
        while i < len && bytes[i] != b'<' {
            i += 1;
        }
        let decoded = decode_html_entities(&html[start..i]);
        out.push_str(&decoded);
    }

    normalize_whitespace(&out)
}

fn ignored_container_tag(tag: &str) -> Option<&'static str> {
    match tag {
        "script" => Some("script"),
        "style" => Some("style"),
        "noscript" => Some("noscript"),
        "svg" => Some("svg"),
        "canvas" => Some("canvas"),
        "template" => Some("template"),
        "iframe" => Some("iframe"),
        "video" => Some("video"),
        "audio" => Some("audio"),
        "picture" => Some("picture"),
        "object" => Some("object"),
        "embed" => Some("embed"),
        "head" => Some("head"),
        "nav" => Some("nav"),
        "footer" => Some("footer"),
        "aside" => Some("aside"),
        _ => None,
    }
}

fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "div"
            | "br"
            | "hr"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "li"
            | "ul"
            | "ol"
            | "tr"
            | "table"
            | "section"
            | "article"
            | "main"
            | "header"
            | "blockquote"
            | "pre"
            | "dd"
            | "dt"
    )
}

fn decode_html_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        if let Some(semi) = rest.find(';') {
            if semi <= 12 {
                let entity = &rest[..semi];
                if let Some(decoded) = resolve_entity(entity) {
                    out.push_str(&decoded);
                    rest = &rest[semi + 1..];
                    continue;
                }
            }
        }
        out.push('&');
    }
    out.push_str(rest);
    out
}

fn resolve_entity(ent: &str) -> Option<String> {
    match ent {
        "amp" => Some("&".to_string()),
        "lt" => Some("<".to_string()),
        "gt" => Some(">".to_string()),
        "quot" => Some("\"".to_string()),
        "apos" | "#39" | "#x27" => Some("'".to_string()),
        "nbsp" => Some(" ".to_string()),
        "mdash" => Some("—".to_string()),
        "ndash" => Some("–".to_string()),
        "hellip" => Some("…".to_string()),
        "copy" => Some("©".to_string()),
        _ => {
            if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
                u32::from_str_radix(hex, 16)
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string())
            } else if let Some(dec) = ent.strip_prefix('#') {
                dec.parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string())
            } else {
                None
            }
        }
    }
}

fn normalize_whitespace(s: &str) -> String {
    let mut out = String::new();
    let mut blank_run = 0usize;
    for raw_line in s.lines() {
        let mut line = String::new();
        let mut prev_space = false;
        for ch in raw_line.chars() {
            if ch.is_whitespace() {
                if !prev_space && !line.is_empty() {
                    line.push(' ');
                    prev_space = true;
                }
            } else {
                line.push(ch);
                prev_space = false;
            }
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            blank_run += 1;
            if blank_run == 1 && !out.is_empty() {
                out.push('\n');
            }
        } else {
            blank_run = 0;
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(trimmed);
        }
    }
    out.trim().to_string()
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

fn cap_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    s.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_ipv4_mapped_ipv6_private_addresses() {
        assert!(is_private_ip("::ffff:127.0.0.1".parse().unwrap()));
        assert!(is_private_ip("::ffff:169.254.169.254".parse().unwrap()));
        assert!(is_private_ip("::ffff:10.0.0.1".parse().unwrap()));
        assert!(is_private_ip("::ffff:192.168.1.5".parse().unwrap()));
        assert!(!is_private_ip("::ffff:8.8.8.8".parse().unwrap()));
        assert!(is_blocked_host("[::ffff:127.0.0.1]"));
    }
}
