//! GitHub release checks and verified MSI updates.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

#[cfg(windows)]
mod http;
#[cfg(windows)]
mod install;
#[cfg(windows)]
mod staging;

pub const INTERVAL_OPTIONS: &[(u32, &str)] = &[
    (0, "Every startup"),
    (720, "12h"),
    (1440, "1 day"),
    (10080, "1 week"),
];

#[derive(Debug, Clone)]
pub struct UpdaterSettings {
    pub auto_check_updates: bool,
    pub update_check_interval_mins: u32,
    pub last_check_time: Option<u64>,
    pub up_to_date_cache: Option<UpToDateCache>,
    pub skipped_version: Option<String>,
}

pub(crate) fn default_interval_mins() -> u32 {
    720
}

pub(crate) fn deserialize_interval_mins<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<u32, D::Error> {
    let minutes = u32::deserialize(de)?;
    Ok(
        if INTERVAL_OPTIONS.iter().any(|&(value, _)| value == minutes) {
            minutes
        } else {
            default_interval_mins()
        },
    )
}

impl UpdaterSettings {
    pub(crate) fn startup_check_due(&self, now_epoch: u64) -> bool {
        let interval_secs = u64::from(self.update_check_interval_mins) * 60;
        self.auto_check_updates
            && self
                .last_check_time
                .is_none_or(|last| now_epoch.saturating_sub(last) >= interval_secs)
    }
}

/// A conditional request is safe only for the installed version that was up to date.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct UpToDateCache {
    version: String,
    etag: String,
}

impl UpToDateCache {
    fn new(version: &str, etag: Option<String>) -> Option<Self> {
        Some(Self {
            version: version.to_owned(),
            etag: etag.filter(|etag| valid_etag(etag))?,
        })
    }

    pub(crate) fn etag_for(&self, version: &str) -> Option<&str> {
        (self.version == version && valid_etag(&self.etag)).then_some(&self.etag)
    }
}

fn valid_etag(tag: &str) -> bool {
    let tag = tag.strip_prefix("W/").unwrap_or(tag);
    tag.strip_prefix('"')
        .and_then(|tag| tag.strip_suffix('"'))
        .is_some_and(|tag| {
            tag.bytes()
                .all(|byte| byte == b'!' || (b'#'..=b'~').contains(&byte))
        })
}

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    pub version: String,
    pub title: String,
    pub notes: String,
    pub html_url: String,
    installer: InstallerAsset,
}

impl ReleaseInfo {
    pub fn download_size(&self) -> u64 {
        self.installer.size
    }

    pub fn same_installer(&self, other: &Self) -> bool {
        self.installer == other.installer
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct InstallerAsset {
    name: String,
    download_path: String,
    size: u64,
    sha256: String,
}

#[derive(Debug, Clone)]
pub struct PreparedUpdate {
    path: PathBuf,
    sha256: String,
}

#[derive(Debug, Clone, Copy)]
pub struct DownloadProgress {
    pub received_bytes: u64,
    pub total_bytes: u64,
    pub percent: f32,
}

pub enum UpdateCheckResult {
    UpdateAvailable(ReleaseInfo),
    UpToDate { cache: Option<UpToDateCache> },
    RateLimited { reset_epoch: u64 },
    Offline,
    Error(String),
}

#[cfg(windows)]
const RELEASES_PATH: &str = "/repos/mirpri/atlas-terminal/releases/latest";

#[cfg(windows)]
pub fn check_for_updates(current_version: &str, etag: Option<&str>) -> UpdateCheckResult {
    use http::Response;
    use std::io::Read as _;

    let etag = etag.filter(|value| valid_etag(value));
    let headers = if let Some(etag) = etag {
        format!("Accept: application/vnd.github+json\r\nIf-None-Match: {etag}\r\n")
    } else {
        "Accept: application/vnd.github+json\r\n".to_owned()
    };
    let mut response = match Response::get("api.github.com", RELEASES_PATH, &headers) {
        Ok(response) => response,
        Err(error) => {
            return match error.raw_os_error() {
                Some(12002 | 12007 | 12029) => UpdateCheckResult::Offline,
                _ => UpdateCheckResult::Error(format!("Could not check GitHub releases: {error}")),
            };
        }
    };

    match response.status {
        200 => {}
        304 => {
            return match UpToDateCache::new(current_version, etag.map(str::to_owned)) {
                Some(cache) => UpdateCheckResult::UpToDate { cache: Some(cache) },
                None => {
                    UpdateCheckResult::Error("Unexpected HTTP 304 without a cached result.".into())
                }
            };
        }
        status @ (403 | 429) => {
            if status == 429
                || response.header("X-RateLimit-Remaining").as_deref() == Some("0")
                || response.header("Retry-After").is_some()
            {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                let retry_after: Option<u64> =
                    response.header("Retry-After").and_then(|s| s.parse().ok());
                let reset_epoch = retry_after
                    .map(|s| now.saturating_add(s))
                    .or_else(|| {
                        response
                            .header("X-RateLimit-Reset")
                            .and_then(|s| s.parse().ok())
                    })
                    .unwrap_or(now + 3600);
                return UpdateCheckResult::RateLimited { reset_epoch };
            }
            return UpdateCheckResult::Error(format!("GitHub releases returned HTTP {status}."));
        }
        status => {
            return UpdateCheckResult::Error(format!("GitHub releases returned HTTP {status}."));
        }
    }

    const MAX_RELEASE_BYTES: u64 = 4 * 1024 * 1024;
    let mut body = Vec::new();
    if let Err(error) = (&mut response)
        .take(MAX_RELEASE_BYTES + 1)
        .read_to_end(&mut body)
    {
        return UpdateCheckResult::Error(format!("Could not read GitHub release: {error}"));
    }
    if body.len() as u64 > MAX_RELEASE_BYTES {
        return UpdateCheckResult::Error("GitHub release metadata is too large.".into());
    }
    parse_github_release(
        &body,
        current_version,
        architecture(),
        response.header("ETag"),
    )
    .unwrap_or_else(UpdateCheckResult::Error)
}

#[cfg(not(windows))]
pub fn check_for_updates(_current_version: &str, _etag: Option<&str>) -> UpdateCheckResult {
    UpdateCheckResult::UpToDate { cache: None }
}

#[cfg(windows)]
fn architecture() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    }
}

fn parse_version(version: &str) -> Option<[u16; 3]> {
    let mut fields = version.split('.');
    let mut version = [0; 3];
    for part in &mut version {
        let text = fields.next()?;
        if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        *part = text.parse().ok()?;
    }
    fields.next().is_none().then_some(version)
}

fn parse_github_release(
    body: &[u8],
    current_version: &str,
    arch: &str,
    etag: Option<String>,
) -> Result<UpdateCheckResult, String> {
    #[derive(Deserialize)]
    struct GhRelease {
        tag_name: String,
        name: Option<String>,
        body: Option<String>,
        assets: Vec<GhAsset>,
    }

    #[derive(Deserialize)]
    struct GhAsset {
        name: String,
        size: u64,
        state: String,
        digest: Option<String>,
    }

    let release: GhRelease = serde_json::from_slice(body)
        .map_err(|error| format!("Invalid GitHub release response: {error}"))?;
    let tag = release.tag_name;
    let version = tag
        .strip_prefix('v')
        .ok_or("Release tag must begin with v.")?;
    let remote = parse_version(version).ok_or("Release tag does not contain a valid version.")?;
    let local = parse_version(current_version).ok_or("Installed version is invalid.")?;
    if remote <= local {
        return Ok(UpdateCheckResult::UpToDate {
            cache: UpToDateCache::new(current_version, etag),
        });
    }

    let name = format!("AtlasTerminal-Setup-{version}-{arch}.msi");
    let asset = release
        .assets
        .into_iter()
        .find(|asset| asset.name == name)
        .filter(|asset| asset.state == "uploaded" && asset.size > 0)
        .ok_or_else(|| format!("Release {tag} is missing the {arch} MSI."))?;
    let sha256 = asset
        .digest
        .as_deref()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .filter(|digest| digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| format!("{name} is missing a valid SHA-256 digest."))?
        .to_ascii_lowercase();
    let download_path = format!("/mirpri/atlas-terminal/releases/download/{tag}/{name}");

    Ok(UpdateCheckResult::UpdateAvailable(ReleaseInfo {
        version: version.to_owned(),
        title: release.name.unwrap_or_else(|| tag.clone()),
        notes: release.body.unwrap_or_default(),
        html_url: format!("https://github.com/mirpri/atlas-terminal/releases/tag/{tag}"),
        installer: InstallerAsset {
            name,
            download_path,
            size: asset.size,
            sha256,
        },
    }))
}

#[cfg(windows)]
pub fn prepare_update(
    info: &ReleaseInfo,
    cancel_token: Arc<AtomicBool>,
    on_progress: impl Fn(DownloadProgress),
) -> Result<PreparedUpdate, String> {
    let dir = std::path::absolute(crate::user_data_dir().join("updates"))
        .map_err(|error| format!("Could not resolve the update directory: {error}"))?;
    staging::prepare_update(&dir, &info.installer, &cancel_token, on_progress)
        .map_err(|error| error.to_string())
}

#[cfg(not(windows))]
pub fn prepare_update(
    _info: &ReleaseInfo,
    _cancel_token: Arc<AtomicBool>,
    _on_progress: impl Fn(DownloadProgress),
) -> Result<PreparedUpdate, String> {
    Err("Automatic updates are available on Windows.".into())
}

pub fn launch_update_helper(prepared: &PreparedUpdate) -> Result<(), String> {
    #[cfg(windows)]
    return install::launch_helper(prepared).map_err(|error| error.to_string());

    #[cfg(not(windows))]
    {
        let _ = prepared;
        Err("Automatic updates are available on Windows.".into())
    }
}

pub fn format_epoch_time(epoch: u64) -> String {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
        use windows_sys::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
        use windows_sys::Win32::System::Time::FileTimeToSystemTime;
        let ticks = epoch
            .saturating_add(11_644_473_600)
            .saturating_mul(10_000_000);
        let ft = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        let mut local = FILETIME::default();
        let mut time = SYSTEMTIME::default();
        // Both calls write into initialized, correctly aligned structures.
        if unsafe {
            FileTimeToLocalFileTime(&ft, &mut local) != 0
                && FileTimeToSystemTime(&local, &mut time) != 0
        } {
            return format!("{:02}:{:02}", time.wHour, time.wMinute);
        }
    }
    let secs_of_day = epoch % 86400;
    format!("{:02}:{:02} UTC", secs_of_day / 3600, secs_of_day / 60 % 60)
}

pub fn format_time_ago(epoch: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let elapsed = now.saturating_sub(epoch);
    for (seconds, unit) in [(86_400, "day"), (3_600, "hour"), (60, "minute")] {
        let count = elapsed / seconds;
        if count > 0 {
            let plural = if count == 1 { "" } else { "s" };
            return format!("{count} {unit}{plural} ago");
        }
    }
    "Just now".into()
}

pub fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * 1024;
    const GIB: u64 = MIB * 1024;
    if bytes < KIB {
        format!("{bytes} B")
    } else if bytes < MIB {
        format!("{:.1} KB", bytes as f64 / KIB as f64)
    } else if bytes < GIB {
        format!("{:.1} MB", bytes as f64 / MIB as f64)
    } else {
        format!("{:.2} GB", bytes as f64 / GIB as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn asset(arch: &str) -> Value {
        json!({
            "name": format!("AtlasTerminal-Setup-0.2.54-{arch}.msi"),
            "state": "uploaded", "size": 7_671_808,
            "digest": format!("sha256:{}", "aB".repeat(32))
        })
    }

    fn release(assets: Vec<Value>) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "tag_name": "v0.2.54", "name": "Atlas+ build 999.0.0",
            "assets": assets,
        }))
        .unwrap()
    }

    #[test]
    fn startup_update_check_respects_the_interval_and_opt_out() {
        let now = 100_000;
        let mut settings = UpdaterSettings {
            auto_check_updates: true,
            update_check_interval_mins: default_interval_mins(),
            last_check_time: None,
            up_to_date_cache: None,
            skipped_version: None,
        };
        assert!(settings.startup_check_due(now));
        for &(minutes, _) in INTERVAL_OPTIONS {
            let elapsed = u64::from(minutes) * 60;
            settings.update_check_interval_mins = minutes;
            settings.last_check_time = Some(now);
            assert!(settings.startup_check_due(now + elapsed));
            if elapsed > 0 {
                assert!(!settings.startup_check_due(now + elapsed - 1));
            }
        }
        settings.auto_check_updates = false;
        settings.last_check_time = None;
        assert!(!settings.startup_check_due(now));
    }

    #[test]
    fn release_uses_tag_version_and_exact_architecture() {
        let body = release(vec![asset("arm64"), asset("x64")]);
        for arch in ["x64", "arm64"] {
            let UpdateCheckResult::UpdateAvailable(info) =
                parse_github_release(&body, "0.2.53", arch, Some("\"1\"".into())).unwrap()
            else {
                panic!("Expected an update")
            };
            assert_eq!(info.version, "0.2.54");
            assert_eq!(
                info.installer.name,
                format!("AtlasTerminal-Setup-0.2.54-{arch}.msi")
            );
            assert_eq!(info.installer.sha256, "ab".repeat(32));
        }
    }

    #[test]
    fn rejects_missing_incomplete_and_unverifiable_assets() {
        assert!(
            parse_github_release(&release(vec![asset("arm64")]), "0.2.53", "x64", None).is_err()
        );
        for digest in [
            Value::Null,
            json!("sha256:123"),
            json!(format!("sha256:{}", "z".repeat(64))),
        ] {
            let mut invalid = asset("x64");
            invalid["digest"] = digest;
            assert!(parse_github_release(&release(vec![invalid]), "0.2.53", "x64", None).is_err());
        }
        let mut incomplete = asset("x64");
        incomplete["state"] = json!("starter");
        assert!(parse_github_release(&release(vec![incomplete]), "0.2.53", "x64", None).is_err());
    }

    #[test]
    fn cache_is_bound_to_confirmed_local_version_and_rejects_invalid_tags() {
        let UpdateCheckResult::UpToDate { cache: Some(cache) } =
            parse_github_release(&release(vec![]), "0.2.54", "x64", Some("W/\"123\"".into()))
                .unwrap()
        else {
            panic!("Expected a cacheable result")
        };
        assert_eq!(cache.etag_for("0.2.54"), Some("W/\"123\""));
        assert_eq!(cache.etag_for("0.2.53"), None);
        assert!(UpToDateCache::new("0.2.54", Some("\"1\"\r\nInjected: 1".into())).is_none());
    }

    #[test]
    fn legacy_settings_keep_preferences_without_reusing_the_old_etag() {
        let settings: crate::config::AppSettingsFile = serde_json::from_value(json!({
            "auto_check_updates": false,
            "update_check_interval_mins": 1440,
            "update_channel": "stable",
            "etag": "\"etag-for-an-uninstalled-release\"",
            "last_seen_version": "0.2.54",
            "skipped_version": "0.2.54"
        }))
        .unwrap();
        assert!(!settings.auto_check_updates);
        assert_eq!(settings.update_check_interval_mins, 1440);
        assert_eq!(settings.skipped_version.as_deref(), Some("0.2.54"));
        assert!(settings.update_check_cache.is_none());
    }
}
