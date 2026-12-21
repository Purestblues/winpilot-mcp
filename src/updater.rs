use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE,
};

use crate::win32::capture::{default_cache_dir, normalize_path_string, timestamp_stem};

pub const GITHUB_OWNER: &str = "Purestblues";
pub const GITHUB_REPO: &str = "winpilot-mcp";
pub const RELEASES_PAGE_URL: &str = "https://github.com/Purestblues/winpilot-mcp/releases";
pub const RELEASES_LATEST_URL: &str =
    "https://github.com/Purestblues/winpilot-mcp/releases/latest";
pub const API_LATEST_URL: &str =
    "https://api.github.com/repos/Purestblues/winpilot-mcp/releases/latest";

const CACHE_FILENAME: &str = "update_check.json";
const CACHE_TTL_SECS: u64 = 24 * 3600;
const MAX_API_BYTES: usize = 2 * 1024 * 1024;
const MAX_ZIP_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim().trim_start_matches(['v', 'V']);
        let (core, pre) = match trimmed.split_once('-') {
            Some((c, p)) => (c, Some(p.to_string())),
            None => (trimmed, None),
        };
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() != 3 {
            bail!("Invalid semantic version: '{raw}'");
        }
        let major = parts[0].parse::<u64>()?;
        let minor = parts[1].parse::<u64>()?;
        let patch = parts[2].parse::<u64>()?;
        Ok(Self {
            major,
            minor,
            patch,
            pre,
        })
    }

    pub fn is_newer_than(&self, other: &Self) -> bool {
        match (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch)) {
            std::cmp::Ordering::Greater => true,
            std::cmp::Ordering::Less => false,
            std::cmp::Ordering::Equal => match (&self.pre, &other.pre) {
                (None, Some(_)) => true, // stable > prerelease
                (Some(_), None) => false,
                (Some(a), Some(b)) => a > b,
                (None, None) => false,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub status: String,
    pub channel: String,
    pub current_version: String,
    pub latest_version: String,
    pub latest_tag: String,
    pub update_available: bool,
    pub source: String,
    pub release_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_notes: Option<String>,
    pub checked_at_epoch: u64,
    pub from_cache: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateApplyResult {
    pub status: &'static str,
    pub previous_version: String,
    pub new_version: String,
    pub exe_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_old_exe: Option<String>,
    pub zip_path: String,
    pub sha256: String,
    pub sha256_verified: bool,
    pub skills_updated: Vec<String>,
    pub restart_required: bool,
}

struct WinHttpHandle(*mut c_void);
impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

struct HttpResponse {
    status_code: u32,
    location: Option<String>,
    body: Vec<u8>,
}

struct ParsedHttpsUrl {
    host: String,
    port: u16,
    path_and_query: String,
    secure: bool,
}

fn parse_url(url: &str) -> Result<ParsedHttpsUrl> {
    let (secure, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        bail!("Unsupported URL scheme: {url}");
    };
    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_string()),
        None => (rest, "/".to_string()),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse::<u16>()?),
        None => (authority.to_string(), if secure { 443 } else { 80 }),
    };
    if host.is_empty() {
        bail!("Empty host in URL: {url}");
    }
    Ok(ParsedHttpsUrl {
        host,
        port,
        path_and_query,
        secure,
    })
}

fn winhttp_get(
    url: &str,
    follow_redirects: bool,
    timeout_ms: u64,
    accept: &str,
    max_bytes: usize,
) -> Result<HttpResponse> {
    let parsed = parse_url(url)?;
    let ua = HSTRING::from(format!("winpilot-mcp/{}", env!("CARGO_PKG_VERSION")));
    let session = unsafe {
        let h = WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if h.is_null() {
            WinHttpOpen(
                PCWSTR(ua.as_ptr()),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        } else {
            h
        }
    };
    if session.is_null() {
        bail!("WinHttpOpen failed");
    }
    let _session_guard = WinHttpHandle(session);

    let t = timeout_ms.clamp(1000, 120_000) as i32;
    unsafe {
        let _ = WinHttpSetTimeouts(session, t, t, t, t);
    }

    let host_h = HSTRING::from(parsed.host.as_str());
    let conn = unsafe { WinHttpConnect(session, PCWSTR(host_h.as_ptr()), parsed.port, 0) };
    if conn.is_null() {
        bail!("WinHttpConnect failed for {}", parsed.host);
    }
    let _conn_guard = WinHttpHandle(conn);

    let verb_h = HSTRING::from("GET");
    let path_h = HSTRING::from(parsed.path_and_query.as_str());
    let flags = if parsed.secure {
        WINHTTP_FLAG_SECURE
    } else {
        Default::default()
    };
    let req = unsafe {
        WinHttpOpenRequest(
            conn,
            PCWSTR(verb_h.as_ptr()),
            PCWSTR(path_h.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        )
    };
    if req.is_null() {
        bail!("WinHttpOpenRequest failed for {}", parsed.path_and_query);
    }
    let _req_guard = WinHttpHandle(req);

    let policy = if follow_redirects {
        WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS
    } else {
        WINHTTP_OPTION_REDIRECT_POLICY_NEVER
    };
    unsafe {
        let bytes = std::slice::from_raw_parts(&policy as *const u32 as *const u8, 4);
        let _ = WinHttpSetOption(Some(req as *const c_void), WINHTTP_OPTION_REDIRECT_POLICY, Some(bytes));
    }

    let header_str = format!("Accept: {accept}\r\n");
    let header_w: Vec<u16> = header_str.encode_utf16().collect();
    unsafe {
        WinHttpSendRequest(req, Some(&header_w), None, 0, 0, 0)
            .map_err(|e| anyhow!("WinHttpSendRequest failed: {e}"))?;
        WinHttpReceiveResponse(req, std::ptr::null_mut())
            .map_err(|e| anyhow!("WinHttpReceiveResponse failed: {e}"))?;
    }

    let mut status_code: u32 = 0;
    let mut status_len: u32 = std::mem::size_of::<u32>() as u32;
    let mut index: u32 = 0;
    unsafe {
        WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut c_void),
            &mut status_len,
            &mut index,
        )
        .map_err(|e| anyhow!("WinHttpQueryHeaders status failed: {e}"))?;
    }

    let location = query_header_string(req, WINHTTP_QUERY_LOCATION);

    let mut body = Vec::new();
    if follow_redirects || (200..300).contains(&status_code) {
        loop {
            let mut avail: u32 = 0;
            unsafe {
                WinHttpQueryDataAvailable(req, &mut avail)
                    .map_err(|e| anyhow!("WinHttpQueryDataAvailable failed: {e}"))?;
            }
            if avail == 0 {
                break;
            }
            if body.len() + (avail as usize) > max_bytes {
                bail!("HTTP response exceeded limit of {max_bytes} bytes");
            }
            let chunk_size = avail as usize;
            let prev_len = body.len();
            body.resize(prev_len + chunk_size, 0);
            let mut read: u32 = 0;
            unsafe {
                WinHttpReadData(
                    req,
                    body[prev_len..].as_mut_ptr() as *mut c_void,
                    avail,
                    &mut read,
                )
                .map_err(|e| anyhow!("WinHttpReadData failed: {e}"))?;
            }
            body.truncate(prev_len + read as usize);
        }
    }

    Ok(HttpResponse {
        status_code,
        location,
        body,
    })
}

fn query_header_string(req: *mut c_void, query_flag: u32) -> Option<String> {
    let mut len: u32 = 0;
    let mut index: u32 = 0;
    unsafe {
        let _ = WinHttpQueryHeaders(req, query_flag, PCWSTR::null(), None, &mut len, &mut index);
    }
    if len < 2 {
        return None;
    }
    let mut buf = vec![0u16; (len as usize) / 2 + 1];
    let mut buf_bytes = (buf.len() * 2) as u32;
    let mut idx2: u32 = 0;
    let ok = unsafe {
        WinHttpQueryHeaders(
            req,
            query_flag,
            PCWSTR::null(),
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut buf_bytes,
            &mut idx2,
        )
        .is_ok()
    };
    if !ok {
        return None;
    }
    let wlen = (buf_bytes as usize) / 2;
    let s = String::from_utf16_lossy(&buf[..wlen.min(buf.len())]);
    let trimmed = s.trim_end_matches('\0').trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn cache_file_path() -> PathBuf {
    default_cache_dir().join(CACHE_FILENAME)
}

pub fn read_cached_update() -> Option<UpdateCheckResult> {
    let raw = fs::read_to_string(cache_file_path()).ok()?;
    let mut res: UpdateCheckResult = serde_json::from_str(&raw).ok()?;
    // Re-evaluate against running binary version in case exe was upgraded
    let cur = env!("CARGO_PKG_VERSION").to_string();
    if res.current_version != cur {
        res.current_version = cur.clone();
        if let (Ok(l), Ok(c)) = (SemVer::parse(&res.latest_version), SemVer::parse(&cur)) {
            res.update_available = l.is_newer_than(&c);
        }
    }
    res.from_cache = true;
    Some(res)
}

fn write_cached_update(res: &UpdateCheckResult) {
    let path = cache_file_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(res) {
        let _ = fs::write(path, json);
    }
}

/// Non-blocking check triggered on MCP `initialize`:
/// returns cached update notice immediately if available, and refreshes cache in background if stale (>24h).
pub fn trigger_background_check_and_get_cached() -> Option<UpdateCheckResult> {
    if std::env::var("WINPILOT_DISABLE_UPDATE_CHECK").as_deref() == Ok("1") {
        return None;
    }
    let cached = read_cached_update();
    let now = now_epoch_secs();
    let is_fresh = cached
        .as_ref()
        .is_some_and(|c| now.saturating_sub(c.checked_at_epoch) < CACHE_TTL_SECS);

    if !is_fresh {
        static BG_STARTED: OnceLock<AtomicBool> = OnceLock::new();
        let flag = BG_STARTED.get_or_init(|| AtomicBool::new(false));
        if !flag.swap(true, Ordering::AcqRel) {
            let _ = std::thread::Builder::new()
                .name("winpilot-update-bg".into())
                .spawn(|| {
                    let _ = check_for_updates(true, 5000);
                });
        }
    }

    cached.filter(|c| c.update_available)
}

fn parse_github_api_release(json: &Value, current_str: &str, now: u64) -> Result<UpdateCheckResult> {
    let tag_name = json
        .get("tag_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("GitHub API response missing tag_name"))?
        .to_string();
    let latest_ver = SemVer::parse(&tag_name)?;
    let cur_ver = SemVer::parse(current_str)?;

    let html_url = json
        .get("html_url")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("{RELEASES_PAGE_URL}/tag/{tag_name}"));
    let published_at = json
        .get("published_at")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let release_notes = json.get("body").and_then(|v| v.as_str()).map(|s| {
        let trimmed = s.trim();
        if trimmed.chars().count() > 1200 {
            let head: String = trimmed.chars().take(1200).collect();
            format!("{head}...")
        } else {
            trimmed.to_string()
        }
    });

    let mut download_url = None;
    let mut asset_name = None;
    let mut asset_size_bytes = None;
    let mut sha256_url = None;

    if let Some(assets) = json.get("assets").and_then(|v| v.as_array()) {
        for asset in assets {
            let Some(name) = asset.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(url) = asset.get("browser_download_url").and_then(|v| v.as_str()) else {
                continue;
            };
            if name.eq_ignore_ascii_case("SHA256SUMS.txt") {
                sha256_url = Some(url.to_string());
            } else if name.to_ascii_lowercase().ends_with("-win-x64.zip")
                || (download_url.is_none() && name.to_ascii_lowercase().ends_with(".zip"))
            {
                download_url = Some(url.to_string());
                asset_name = Some(name.to_string());
                asset_size_bytes = asset.get("size").and_then(|v| v.as_u64());
            }
        }
    }

    if download_url.is_none() {
        let fallback_name = format!("winpilot-mcp-{tag_name}-win-x64.zip");
        download_url = Some(format!(
            "https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/download/{tag_name}/{fallback_name}"
        ));
        asset_name = Some(fallback_name);
    }

    Ok(UpdateCheckResult {
        status: "ok".into(),
        channel: "stable".into(),
        current_version: current_str.to_string(),
        latest_version: format!("{}.{}.{}", latest_ver.major, latest_ver.minor, latest_ver.patch),
        latest_tag: tag_name,
        update_available: latest_ver.is_newer_than(&cur_ver),
        source: "github_api".into(),
        release_url: html_url,
        download_url,
        asset_name,
        asset_size_bytes,
        sha256_url,
        published_at,
        release_notes,
        checked_at_epoch: now,
        from_cache: false,
    })
}

fn extract_tag_from_location(location: &str) -> Option<String> {
    let idx = location.rfind("/releases/tag/")?;
    let rest = &location[idx + "/releases/tag/".len()..];
    let tag = rest.split(['?', '#']).next()?.trim();
    if tag.is_empty() {
        None
    } else {
        Some(tag.to_string())
    }
}

/// Check GitHub Releases (stable channel) for `Purestblues/winpilot-mcp`.
/// Uses GitHub Releases API first, falling back to `/releases/latest` HTTP redirect if rate-limited.
pub fn check_for_updates(force_refresh: bool, timeout_ms: u64) -> Result<UpdateCheckResult> {
    let now = now_epoch_secs();
    if !force_refresh {
        if let Some(cached) = read_cached_update() {
            if now.saturating_sub(cached.checked_at_epoch) < CACHE_TTL_SECS {
                return Ok(cached);
            }
        }
    }

    let current_str = env!("CARGO_PKG_VERSION");

    // 1. Primary: GitHub Releases API (stable latest)
    if let Ok(resp) = winhttp_get(
        API_LATEST_URL,
        true,
        timeout_ms,
        "application/vnd.github+json",
        MAX_API_BYTES,
    ) {
        if resp.status_code == 200 {
            if let Ok(json) = serde_json::from_slice::<Value>(&resp.body) {
                if let Ok(res) = parse_github_api_release(&json, current_str, now) {
                    write_cached_update(&res);
                    return Ok(res);
                }
            }
        }
    }

    // 2. Fallback (zero API rate limit): GitHub releases/latest 302 Location redirect
    let resp = winhttp_get(
        RELEASES_LATEST_URL,
        false,
        timeout_ms,
        "text/html",
        64 * 1024,
    )
    .context("Failed to reach GitHub releases page")?;

    let location = resp.location.ok_or_else(|| {
        anyhow!(
            "GitHub releases/latest returned status {} without Location header",
            resp.status_code
        )
    })?;
    let tag_name = extract_tag_from_location(&location)
        .ok_or_else(|| anyhow!("Could not parse release tag from redirect Location: {location}"))?;
    let latest_ver = SemVer::parse(&tag_name)?;
    let cur_ver = SemVer::parse(current_str)?;
    let asset_name = format!("winpilot-mcp-{tag_name}-win-x64.zip");

    let res = UpdateCheckResult {
        status: "ok".into(),
        channel: "stable".into(),
        current_version: current_str.to_string(),
        latest_version: format!("{}.{}.{}", latest_ver.major, latest_ver.minor, latest_ver.patch),
        latest_tag: tag_name.clone(),
        update_available: latest_ver.is_newer_than(&cur_ver),
        source: "github_redirect".into(),
        release_url: format!("{RELEASES_PAGE_URL}/tag/{tag_name}"),
        download_url: Some(format!(
            "https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/download/{tag_name}/{asset_name}"
        )),
        asset_name: Some(asset_name),
        asset_size_bytes: None,
        sha256_url: Some(format!(
            "https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/download/{tag_name}/SHA256SUMS.txt"
        )),
        published_at: None,
        release_notes: None,
        checked_at_epoch: now,
        from_cache: false,
    };

    write_cached_update(&res);
    Ok(res)
}

/// Download the latest release zip, verify SHA-256, extract, and hot-swap `current_exe()`.
pub fn download_and_apply_update(
    info: &UpdateCheckResult,
    timeout_ms: u64,
) -> Result<UpdateApplyResult> {
    let download_url = info
        .download_url
        .as_deref()
        .ok_or_else(|| anyhow!("No release .zip download URL found for {}", info.latest_tag))?;

    let updates_dir = default_cache_dir().join("updates");
    fs::create_dir_all(&updates_dir)?;
    let asset_name = info
        .asset_name
        .as_deref()
        .unwrap_or("winpilot-mcp-update.zip");
    let zip_path = updates_dir.join(asset_name);

    let zip_resp = winhttp_get(
        download_url,
        true,
        timeout_ms.max(30_000),
        "application/octet-stream",
        MAX_ZIP_BYTES,
    )?;
    if !(200..300).contains(&zip_resp.status_code) {
        bail!(
            "Failed to download release archive from {download_url}: HTTP {}",
            zip_resp.status_code
        );
    }
    if zip_resp.body.len() < 4 || &zip_resp.body[..4] != b"PK\x03\x04" {
        bail!("Downloaded file from {download_url} is not a valid ZIP archive");
    }
    fs::write(&zip_path, &zip_resp.body)?;

    let staging_dir = updates_dir.join(format!("staging_{}", info.latest_tag));
    if staging_dir.exists() {
        let _ = fs::remove_dir_all(&staging_dir);
    }
    fs::create_dir_all(&staging_dir)?;
    extract_zip(&zip_path, &staging_dir)?;

    let extracted_exe = staging_dir.join("winpilot-mcp.exe");
    if !extracted_exe.is_file() {
        bail!(
            "Extracted archive {} does not contain winpilot-mcp.exe",
            zip_path.display()
        );
    }

    let exe_bytes = fs::read(&extracted_exe)?;
    let actual_sha256 = sha256_hex(&exe_bytes);
    let mut sha256_verified = false;

    let sums_local = staging_dir.join("SHA256SUMS.txt");
    let sums_text = if sums_local.is_file() {
        fs::read_to_string(&sums_local).ok()
    } else if let Some(ref sum_url) = info.sha256_url {
        winhttp_get(sum_url, true, 10_000, "text/plain", 64 * 1024)
            .ok()
            .filter(|r| (200..300).contains(&r.status_code))
            .and_then(|r| String::from_utf8(r.body).ok())
    } else {
        None
    };

    if let Some(sums) = sums_text {
        if let Some(expected) = parse_sha256_for_exe(&sums) {
            if !expected.eq_ignore_ascii_case(&actual_sha256) {
                bail!("SHA256 mismatch! expected={expected}, actual={actual_sha256}");
            }
            sha256_verified = true;
        }
    }

    let current_exe = std::env::current_exe()?;
    let exe_dir = current_exe
        .parent()
        .ok_or_else(|| anyhow!("Cannot determine parent directory of current_exe"))?;

    // Best-effort cleanup of unlocked .old.* backups from earlier updates
    if let Ok(entries) = fs::read_dir(exe_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if s.starts_with("winpilot-mcp.exe.old.") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    let old_exe_path = exe_dir.join(format!("winpilot-mcp.exe.old.{}", timestamp_stem()));
    let mut backup_old_exe = None;

    if current_exe.exists() {
        fs::rename(&current_exe, &old_exe_path).with_context(|| {
            format!(
                "Failed to rename running executable {} -> {}",
                current_exe.display(),
                old_exe_path.display()
            )
        })?;
        backup_old_exe = Some(normalize_path_string(&old_exe_path));
    }

    if let Err(e) = fs::copy(&extracted_exe, &current_exe) {
        // Rollback so the user is never left without a binary
        if old_exe_path.exists() {
            let _ = fs::rename(&old_exe_path, &current_exe);
        }
        bail!("Failed to copy new binary into {}: {e}", current_exe.display());
    }

    // Best-effort sync of SKILL.md to already-installed host skill directories
    let skills_updated = sync_installed_skills(&staging_dir.join("skills").join("gui-verify").join("SKILL.md"));
    update_winpilot_version_json(&info.latest_version, &current_exe, &actual_sha256);

    Ok(UpdateApplyResult {
        status: "updated",
        previous_version: info.current_version.clone(),
        new_version: info.latest_version.clone(),
        exe_path: normalize_path_string(&current_exe),
        backup_old_exe,
        zip_path: normalize_path_string(&zip_path),
        sha256: actual_sha256,
        sha256_verified,
        skills_updated,
        restart_required: true,
    })
}

fn extract_zip(zip_path: &Path, dest_dir: &Path) -> Result<()> {
    // Windows 10/11 built-in bsdtar handles .zip reliably and fast
    let tar_ok = Command::new("tar.exe")
        .arg("-xf")
        .arg(zip_path)
        .arg("-C")
        .arg(dest_dir)
        .status()
        .is_ok_and(|s| s.success());
    if tar_ok && dest_dir.join("winpilot-mcp.exe").is_file() {
        return Ok(());
    }

    let zip_escaped = zip_path.to_string_lossy().replace('\'', "''");
    let dest_escaped = dest_dir.to_string_lossy().replace('\'', "''");
    let script = format!(
        "Expand-Archive -LiteralPath '{zip_escaped}' -DestinationPath '{dest_escaped}' -Force"
    );
    let ps_status = Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .status()
        .context("Failed to run PowerShell Expand-Archive")?;
    if !ps_status.success() {
        bail!("Failed to extract update archive {}", zip_path.display());
    }
    Ok(())
}

fn parse_sha256_for_exe(sums: &str) -> Option<String> {
    for line in sums.lines() {
        let trimmed = line.trim();
        if trimmed.contains("winpilot-mcp.exe") {
            if let Some(hash) = trimmed.split_whitespace().next() {
                if hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Some(hash.to_ascii_lowercase());
                }
            }
        }
    }
    None
}

fn sync_installed_skills(new_skill: &Path) -> Vec<String> {
    let mut updated = Vec::new();
    if !new_skill.is_file() {
        return updated;
    }
    let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) else {
        return updated;
    };
    let candidates = [
        home.join(".codex/skills/gui-verify/SKILL.md"),
        home.join(".gemini/antigravity/skills/gui-verify/SKILL.md"),
        home.join(".gemini/config/skills/gui-verify/SKILL.md"),
        home.join(".agents/skills/gui-verify/SKILL.md"),
    ];
    for target in candidates {
        if target.is_file() && fs::copy(new_skill, &target).is_ok() {
            updated.push(normalize_path_string(&target));
        }
    }
    updated
}

fn update_winpilot_version_json(new_version: &str, exe_path: &Path, sha256: &str) {
    let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) else {
        return;
    };
    let ver_path = home.join(".winpilot/version.json");
    if !ver_path.is_file() {
        return;
    }
    let Ok(raw) = fs::read_to_string(&ver_path) else {
        return;
    };
    let Ok(mut val) = serde_json::from_str::<Value>(&raw) else {
        return;
    };
    if let Some(obj) = val.as_object_mut() {
        obj.insert("version".into(), Value::String(new_version.to_string()));
        obj.insert(
            "exe_path".into(),
            Value::String(normalize_path_string(exe_path)),
        );
        obj.insert("sha256".into(), Value::String(sha256.to_string()));
        obj.insert(
            "updated_at_epoch".into(),
            Value::Number(now_epoch_secs().into()),
        );
    }
    if let Ok(out) = serde_json::to_string_pretty(&val) {
        let _ = fs::write(ver_path, out);
    }
}

/// Zero-dependency pure-Rust SHA-256 (FIPS 180-4) for verifying downloaded release binaries.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64) * 8;
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        out.push_str(&format!("{word:08x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_semver_comparison() {
        let v040 = SemVer::parse("v0.4.0").unwrap();
        let v050 = SemVer::parse("0.5.0").unwrap();
        let v051 = SemVer::parse("v0.5.1").unwrap();
        let v050_rc = SemVer::parse("v0.5.0-rc.1").unwrap();

        assert!(v050.is_newer_than(&v040));
        assert!(v051.is_newer_than(&v050));
        assert!(v050.is_newer_than(&v050_rc));
        assert!(!v040.is_newer_than(&v050));
        assert!(!v050.is_newer_than(&v050));
    }

    #[test]
    fn test_sha256_vector_and_tag_extraction() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            extract_tag_from_location("https://github.com/Purestblues/winpilot-mcp/releases/tag/v0.5.0"),
            Some("v0.5.0".to_string())
        );
        assert_eq!(
            parse_sha256_for_exe("0c0034a7c633fecb6a2c107dddddb4ed696a9182296be23d1c5a6f830a4b887c  winpilot-mcp.exe\n"),
            Some("0c0034a7c633fecb6a2c107dddddb4ed696a9182296be23d1c5a6f830a4b887c".to_string())
        );
    }
}
