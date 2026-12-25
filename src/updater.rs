use base64::Engine as _;
use log::info;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub const VERSION_CHECK_URL: &str = "https://breeze141all.github.io/hawk-site/version.json";

/// Upper bound for the installer download; anything larger is rejected as malformed.
const MAX_INSTALLER_BYTES: u64 = 512 * 1024 * 1024;

const ALLOWED_RELEASE_HOST: &str = "github.com";
const ALLOWED_RELEASE_PATH_PREFIX: &str = "/Breeze141all/hawk-terminal/releases/download/";

/// Pinned Ed25519 public key verifying `version.json` release manifests.
pub const RELEASE_SIGNING_PUBLIC_KEY: [u8; 32] = [
    183, 24, 74, 188, 64, 116, 51, 208, 10, 40, 132, 142, 31, 55, 30, 53, 73, 116, 188, 185, 167,
    125, 33, 11, 198, 226, 30, 12, 220, 163, 224, 109,
];

/// Accepts only HTTPS URLs pointing to this project's own GitHub Releases assets,
/// rejecting credentialed URLs and path-traversal segments.
pub fn validate_download_url(raw: &str) -> Result<(), String> {
    if raw.contains('\\') || raw.contains("..") || raw.to_ascii_lowercase().contains("%2e") {
        return Err("Download URL contains forbidden path traversal characters".to_string());
    }
    let url = url::Url::parse(raw).map_err(|e| format!("Invalid download URL: {e}"))?;
    if url.scheme() != "https" {
        return Err(format!("Download URL must use https, got {}", url.scheme()));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Download URL must not contain credentials".to_string());
    }
    let host = url.host_str().unwrap_or_default();
    if host == ALLOWED_RELEASE_HOST && url.path().starts_with(ALLOWED_RELEASE_PATH_PREFIX) {
        Ok(())
    } else {
        Err(format!(
            "Download URL is not an official release location: {host}"
        ))
    }
}

/// Validates and parses a release version string, rejecting path separators or traversal.
pub fn validate_release_version(raw: &str) -> Result<Version, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        return Err(format!("Invalid release version string: {raw:?}"));
    }
    parse_version(trimmed).ok_or_else(|| format!("Invalid semver release version: {raw:?}"))
}

/// Canonical payload signed by the release CI Ed25519 key.
pub fn release_signing_payload(version: &Version, download_url: &str, sha256_hex: &str) -> String {
    format!("{version}\n{download_url}\n{sha256_hex}")
}

/// Verifies a release manifest's Ed25519 signature against the provided 32-byte public key.
pub fn verify_release_signature_with_key(
    release: &RemoteRelease,
    public_key_bytes: &[u8; 32],
) -> Result<(), String> {
    let version = validate_release_version(&release.version)?;
    validate_download_url(&release.download_url)?;
    let sha256_hex = release
        .sha256
        .as_deref()
        .and_then(normalize_sha256)
        .ok_or_else(|| "Release manifest has no valid sha256; refusing to install".to_string())?;

    let sig_b64 = release
        .signature
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Release manifest has no signature; refusing to install".to_string())?;

    let sig_bytes = base64::engine::general_purpose::STANDARD
        .decode(sig_b64)
        .map_err(|e| format!("Release signature is not valid base64: {e}"))?;

    if sig_bytes.len() != 64 {
        return Err(format!(
            "Release signature has invalid length {} (expected 64 bytes)",
            sig_bytes.len()
        ));
    }

    let payload = release_signing_payload(&version, &release.download_url, &sha256_hex);
    let public_key =
        ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, public_key_bytes);

    public_key
        .verify(payload.as_bytes(), &sig_bytes)
        .map_err(|_| "Release manifest Ed25519 signature verification failed".to_string())
}

/// Verifies a release manifest using the pinned compile-time Ed25519 public key.
pub fn verify_release_signature(release: &RemoteRelease) -> Result<(), String> {
    verify_release_signature_with_key(release, &RELEASE_SIGNING_PUBLIC_KEY)
}

/// Parses a SHA-256 hex digest (64 hex chars, case-insensitive) into canonical lowercase form.
pub fn normalize_sha256(raw: &str) -> Option<String> {
    let clean = raw.trim();
    (clean.len() == 64 && clean.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| clean.to_ascii_lowercase())
}

/// Streams the file through SHA-256 and returns the lowercase hex digest.
pub fn sha256_file_hex(path: &Path) -> std::io::Result<String> {
    use std::io::Read;

    let mut file = std::fs::File::open(path)?;
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    let digest = ctx.finish();
    Ok(digest.as_ref().iter().map(|b| format!("{b:02x}")).collect())
}

/// Verifies the downloaded file against the expected checksum from the release manifest.
pub fn verify_installer_checksum(path: &Path, expected: &str) -> Result<(), String> {
    let expected = normalize_sha256(expected)
        .ok_or_else(|| "Release checksum is not a valid SHA-256 digest".to_string())?;
    let actual =
        sha256_file_hex(path).map_err(|e| format!("Failed to hash downloaded installer: {e}"))?;
    if actual == expected {
        Ok(())
    } else {
        Err(
            "Installer checksum mismatch: the download is corrupted or has been tampered with"
                .to_string(),
        )
    }
}

/// Verifies the temp download and, only on success, moves it to its final location.
/// A failed verification deletes the temp file so an unverified installer never survives.
fn finalize_download(
    tmp_path: &Path,
    final_path: &Path,
    expected_sha256: &str,
) -> Result<(), String> {
    if let Err(e) = verify_installer_checksum(tmp_path, expected_sha256) {
        let _ = std::fs::remove_file(tmp_path);
        return Err(e);
    }
    if final_path.exists() {
        let _ = std::fs::remove_file(final_path);
    }
    if let Err(e) = std::fs::rename(tmp_path, final_path) {
        let _ = std::fs::remove_file(tmp_path);
        return Err(format!("Failed to finalize installer file: {e}"));
    }
    Ok(())
}

/// Removes stale temporary installer downloads from the private updates directory.
pub fn cleanup_stale_updates() {
    let updates_dir = data::data_path(Some("updates"));
    let Ok(entries) = std::fs::read_dir(&updates_dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("tmp") {
            let _ = std::fs::remove_file(&path);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteRelease {
    pub version: String,
    pub release_date: Option<String>,
    pub changelog: Option<Vec<String>>,
    pub download_url: String,
    pub direct_site_url: Option<String>,
    pub sha256: Option<String>,
    #[serde(default)]
    pub signature: Option<String>,
}

#[derive(Debug, Clone)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate,
    Available(RemoteRelease),
    Downloading {
        release: RemoteRelease,
        progress: f32, // 0.0 .. 1.0
        bytes_downloaded: u64,
        total_bytes: Option<u64>,
    },
    ReadyToInstall {
        release: RemoteRelease,
        installer_path: PathBuf,
        backup: Result<PathBuf, String>,
    },
    Error(String),
}

/// Parses a version string leniently (e.g. "v0.9.6" or "0.9.6").
pub fn parse_version(raw: &str) -> Option<Version> {
    let clean = raw.trim().trim_start_matches('v').trim_start_matches('V');
    Version::parse(clean).ok()
}

/// Compares remote version with current package version.
/// Returns true if remote is strictly newer than current.
pub fn is_newer_version(current: &str, remote: &str) -> bool {
    match (parse_version(current), parse_version(remote)) {
        (Some(curr), Some(rem)) => rem > curr,
        _ => false,
    }
}

/// Asynchronously checks if a newer version is available on the remote site.
pub async fn check_for_updates() -> Result<Option<RemoteRelease>, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .user_agent(format!("HawkTerminal/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {e}"))?;

    info!("Checking for updates at {VERSION_CHECK_URL}...");
    let response = client
        .get(VERSION_CHECK_URL)
        .send()
        .await
        .map_err(|e| format!("Network request failed: {e}"))?;

    if !response.status().is_success() {
        return Err(format!("Server returned HTTP {}", response.status()));
    }

    let release: RemoteRelease = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse version.json: {e}"))?;

    let current_version = env!("CARGO_PKG_VERSION");
    if is_newer_version(current_version, &release.version) {
        verify_release_signature(&release)?;
        info!(
            "Newer version available: v{} (current is v{})",
            release.version, current_version
        );
        Ok(Some(release))
    } else {
        info!("Hawk Terminal is up to date (v{current_version})");
        Ok(None)
    }
}

/// Every JSON file the user would miss.
const USER_JSON_FILES: [&str; 5] = [
    data::SAVED_STATE_PATH,
    "alerts.json",
    data::DRAWINGS_PATH,
    data::DRAWING_TEMPLATES_PATH,
    "journal.json",
];

/// Copies the user's JSON files from `base_dir` into `backup_path`, over any copied before.
/// An error names every file that is not in the backup.
fn back_up_json_files(base_dir: &Path, backup_path: &Path) -> Result<(), String> {
    let failed: Vec<String> = USER_JSON_FILES
        .iter()
        .filter(|name| base_dir.join(name).is_file())
        .filter_map(|name| {
            let error = std::fs::copy(base_dir.join(name), backup_path.join(name)).err()?;
            Some(format!("{name}: {error}"))
        })
        .collect();
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join(", "))
    }
}

/// Brings the JSON files of a backup made earlier up to date.
pub fn refresh_user_data_backup(backup_path: &Path) -> Result<(), String> {
    back_up_json_files(&data::data_path(None), backup_path)
}

/// Creates a full backup of all user configuration and state in `%APPDATA%\hawk-terminal\backups\`.
pub fn create_user_data_backup() -> Result<PathBuf, String> {
    let base_dir = data::data_path(None);
    if !base_dir.exists() {
        return Err("Data directory does not exist".to_string());
    }

    let current_version = env!("CARGO_PKG_VERSION");
    let timestamp = chrono::Utc::now().format("%Y%m%d_%H%M%S");
    let backup_dir_name = format!("backup_v{}_{}", current_version, timestamp);
    let backup_path = data::data_path(Some(&format!("backups/{backup_dir_name}")));

    std::fs::create_dir_all(&backup_path)
        .map_err(|e| format!("Failed to create backup directory: {e}"))?;

    back_up_json_files(&base_dir, &backup_path)?;

    // Recursively copy journal images if present
    let journal_imgs_src = base_dir.join(data::JOURNAL_IMAGES_DIR);
    if journal_imgs_src.exists() && journal_imgs_src.is_dir() {
        let journal_imgs_dst = backup_path.join(data::JOURNAL_IMAGES_DIR);
        copy_dir_all(&journal_imgs_src, &journal_imgs_dst)
            .map_err(|e| format!("Failed to back up journal images: {e}"))?;
    }

    info!("Successfully created user data backup at {:?}", backup_path);
    Ok(backup_path)
}

fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    if !dst.exists() {
        std::fs::create_dir_all(dst)?;
    }
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &dst.join(entry.file_name()))?;
        } else {
            std::fs::copy(entry.path(), dst.join(entry.file_name()))?;
        }
    }
    Ok(())
}

/// Downloads the release installer asynchronously into a private user-owned updates directory.
/// Emits progress callback updates.
pub async fn download_installer_file<F>(
    release: RemoteRelease,
    on_progress: F,
    cancel_flag: Arc<AtomicBool>,
) -> Result<PathBuf, String>
where
    F: Fn(f32, u64, Option<u64>) + Send + Sync + 'static,
{
    use tokio::io::AsyncWriteExt;

    let canonical_version = validate_release_version(&release.version)?;
    verify_release_signature(&release)?;

    let expected_sha256 = release
        .sha256
        .as_deref()
        .and_then(normalize_sha256)
        .ok_or_else(|| "Release manifest has no valid sha256; refusing to install".to_string())?;
    validate_download_url(&release.download_url)?;

    let client = reqwest::Client::builder()
        .user_agent(format!("HawkTerminal/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {e}"))?;

    let mut response = client
        .get(&release.download_url)
        .send()
        .await
        .map_err(|e| format!("Download request failed: {e}"))?;

    if !response.status().is_success() {
        return Err(format!("Download failed with HTTP {}", response.status()));
    }

    let total_bytes = response.content_length();
    if total_bytes.is_some_and(|total| total > MAX_INSTALLER_BYTES) {
        return Err("Installer is unexpectedly large; refusing to download".to_string());
    }

    let updates_dir = data::data_path(Some("updates"));
    tokio::fs::create_dir_all(&updates_dir)
        .await
        .map_err(|e| format!("Failed to create updates directory: {e}"))?;

    let file_name = format!("hawk-terminal-setup-v{canonical_version}.exe");
    let final_path = updates_dir.join(file_name);
    let tmp_path = updates_dir.join(format!("hawk-setup-{}.tmp", uuid::Uuid::new_v4()));

    let mut file = tokio::fs::File::create(&tmp_path)
        .await
        .map_err(|e| format!("Failed to create temp installer file: {e}"))?;

    let mut downloaded: u64 = 0;
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if cancel_flag.load(Ordering::Relaxed) {
                    drop(file);
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    return Err("Download cancelled by user".to_string());
                }

                if let Err(e) = file.write_all(&chunk).await {
                    drop(file);
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    return Err(format!("Failed writing to installer file: {e}"));
                }

                downloaded += chunk.len() as u64;
                if downloaded > MAX_INSTALLER_BYTES {
                    drop(file);
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    return Err("Installer exceeded the maximum allowed size".to_string());
                }
                let progress = match total_bytes {
                    Some(total) if total > 0 => (downloaded as f32 / total as f32).min(1.0),
                    _ => 0.0,
                };
                on_progress(progress, downloaded, total_bytes);
            }
            Ok(None) => break,
            Err(e) => {
                drop(file);
                let _ = tokio::fs::remove_file(&tmp_path).await;
                return Err(format!("Error downloading chunk: {e}"));
            }
        }
    }

    if let Err(e) = file.flush().await {
        drop(file);
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Err(format!("Failed to flush installer file: {e}"));
    }
    drop(file);

    {
        let (tmp, fin) = (tmp_path.clone(), final_path.clone());
        tokio::task::spawn_blocking(move || finalize_download(&tmp, &fin, &expected_sha256))
            .await
            .map_err(|e| format!("Checksum task failed: {e}"))??;
    }

    info!("Installer saved to {:?}", final_path);
    Ok(final_path)
}

/// Re-verifies the installer checksum immediately before launching, closing the TOCTOU window,
/// then spawns the installer executable and exits the current process.
pub fn execute_installer_and_exit(
    installer_path: &Path,
    expected_sha256: &str,
) -> Result<(), String> {
    verify_installer_checksum(installer_path, expected_sha256)?;

    #[cfg(target_os = "windows")]
    {
        info!("Spawning installer at {:?}", installer_path);
        std::process::Command::new(installer_path)
            .spawn()
            .map_err(|e| format!("Failed to launch installer executable: {e}"))?;

        std::process::exit(0);
    }

    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg(installer_path)
            .spawn();
        Ok(())
    }

    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open")
            .arg(installer_path)
            .spawn();
        Ok(())
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    #[test]
    fn test_version_parsing_and_comparison() {
        assert!(is_newer_version("0.9.6", "0.9.7"));
        assert!(is_newer_version("0.9.6", "v0.9.7"));
        assert!(is_newer_version("v0.9.6", "0.10.0"));
        assert!(is_newer_version("0.9.6", "1.0.0"));
        assert!(!is_newer_version("0.9.6", "0.9.6"));
        assert!(!is_newer_version("0.9.7", "0.9.6"));
        assert!(!is_newer_version("1.0.0", "0.9.9"));
    }

    #[test]
    fn test_backup_holds_every_user_file_and_says_what_it_lacks() {
        let (base, backup) = (scratch_dir(), scratch_dir());
        for name in USER_JSON_FILES {
            std::fs::write(base.join(name), format!("first {name}")).unwrap();
        }
        assert!(USER_JSON_FILES.contains(&"journal.json"));
        back_up_json_files(&base, &backup).unwrap();

        // the state saved right before the installer starts replaces the older copy
        std::fs::write(base.join(data::SAVED_STATE_PATH), "second").unwrap();
        std::fs::remove_file(base.join("alerts.json")).unwrap();
        back_up_json_files(&base, &backup).unwrap();
        let copied = |name: &str| std::fs::read_to_string(backup.join(name)).unwrap();
        assert_eq!(copied(data::SAVED_STATE_PATH), "second");
        assert_eq!(copied("journal.json"), "first journal.json");

        let error = back_up_json_files(&base, &backup.join("missing")).unwrap_err();
        assert!(error.contains("journal.json"), "{error}");
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&backup);
    }

    const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn scratch_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hawk-updater-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_keypair() -> (Ed25519KeyPair, [u8; 32]) {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let pub_bytes: [u8; 32] = kp.public_key().as_ref().try_into().unwrap();
        (kp, pub_bytes)
    }

    fn sign_release(kp: &Ed25519KeyPair, release: &mut RemoteRelease) {
        let ver = validate_release_version(&release.version).unwrap();
        let sha = normalize_sha256(release.sha256.as_deref().unwrap()).unwrap();
        let payload = release_signing_payload(&ver, &release.download_url, &sha);
        let sig = kp.sign(payload.as_bytes());
        release.signature = Some(base64::engine::general_purpose::STANDARD.encode(sig.as_ref()));
    }

    #[test]
    fn test_download_url_accepts_official_locations() {
        assert!(
            validate_download_url(
                "https://github.com/Breeze141all/hawk-terminal/releases/download/v0.9.8/hawk-terminal-x86_64-setup.exe"
            )
            .is_ok()
        );
    }

    #[test]
    fn test_download_url_rejects_untrusted_locations() {
        for bad in [
            "https://breeze141all.github.io/hawk-site/hawk-terminal-setup.exe",
            "http://github.com/Breeze141all/hawk-terminal/releases/download/v1/x.exe",
            "https://evil.example.com/hawk.exe",
            "https://github.com.evil.com/Breeze141all/hawk-terminal/releases/download/v1/x.exe",
            "https://github.com@evil.com/Breeze141all/hawk-terminal/releases/download/v1/x.exe",
            "https://user:pw@github.com/Breeze141all/hawk-terminal/releases/download/v1/x.exe",
            "https://github.com/attacker/hawk-terminal/releases/download/v1/x.exe",
            "https://github.com/Breeze141all/hawk-terminal/releases/download/../../evil/x.exe",
            "https://github.com/Breeze141all/hawk-terminal/releases/download/%2e%2e/evil/x.exe",
            "https://breeze141all.github.io/other-site/x.exe",
            "file:///C:/Windows/System32/calc.exe",
            "not a url",
            "",
        ] {
            assert!(validate_download_url(bad).is_err(), "must reject {bad:?}");
        }
    }

    #[test]
    fn test_normalize_sha256() {
        assert_eq!(normalize_sha256(ABC_SHA256).as_deref(), Some(ABC_SHA256));
        assert_eq!(
            normalize_sha256(&format!("  {}\n", ABC_SHA256.to_uppercase())).as_deref(),
            Some(ABC_SHA256)
        );
        assert_eq!(normalize_sha256(""), None);
        assert_eq!(normalize_sha256("abc"), None);
        assert_eq!(normalize_sha256(&"g".repeat(64)), None);
        assert_eq!(normalize_sha256(&format!("{ABC_SHA256}00")), None);
    }

    #[test]
    fn test_sha256_file_matches_known_vector() {
        let dir = scratch_dir();
        let path = dir.join("abc.bin");
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(sha256_file_hex(&path).unwrap(), ABC_SHA256);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn test_verify_installer_checksum_rejects_mismatch_and_garbage() {
        let dir = scratch_dir();
        let path = dir.join("setup.exe");
        std::fs::write(&path, b"abc").unwrap();

        assert!(verify_installer_checksum(&path, ABC_SHA256).is_ok());
        assert!(verify_installer_checksum(&path, &ABC_SHA256.to_uppercase()).is_ok());
        assert!(verify_installer_checksum(&path, &"0".repeat(64)).is_err());
        assert!(verify_installer_checksum(&path, "not-a-hash").is_err());
        assert!(verify_installer_checksum(&dir.join("missing.exe"), ABC_SHA256).is_err());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn test_finalize_download_installs_only_verified_file() {
        let dir = scratch_dir();
        let tmp = dir.join("setup.tmp");
        let fin = dir.join("setup.exe");

        std::fs::write(&tmp, b"abc").unwrap();
        finalize_download(&tmp, &fin, ABC_SHA256).unwrap();
        assert!(!tmp.exists());
        assert_eq!(std::fs::read(&fin).unwrap(), b"abc");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn test_finalize_download_deletes_tampered_file_and_keeps_old_installer() {
        let dir = scratch_dir();
        let tmp = dir.join("setup.tmp");
        let fin = dir.join("setup.exe");
        std::fs::write(&fin, b"previous-good-installer").unwrap();
        std::fs::write(&tmp, b"tampered").unwrap();

        let err = finalize_download(&tmp, &fin, ABC_SHA256).unwrap_err();
        assert!(err.contains("mismatch"));
        assert!(!tmp.exists(), "tampered download must be deleted");
        assert_eq!(std::fs::read(&fin).unwrap(), b"previous-good-installer");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn test_ed25519_release_signature_verification() {
        let (kp, pub_key) = test_keypair();
        let (_, other_pub_key) = test_keypair();

        let mut release = release_with(
            Some(ABC_SHA256),
            "https://github.com/Breeze141all/hawk-terminal/releases/download/v9.9.9/hawk-terminal-x86_64-setup.exe",
        );
        sign_release(&kp, &mut release);

        assert!(verify_release_signature_with_key(&release, &pub_key).is_ok());

        // Wrong public key must fail
        assert!(verify_release_signature_with_key(&release, &other_pub_key).is_err());

        // Tampered version must fail
        let mut tampered_ver = release.clone();
        tampered_ver.version = "9.9.10".into();
        assert!(verify_release_signature_with_key(&tampered_ver, &pub_key).is_err());

        // Tampered download URL must fail
        let mut tampered_url = release.clone();
        tampered_url.download_url =
            "https://github.com/Breeze141all/hawk-terminal/releases/download/v9.9.9/other.exe"
                .into();
        assert!(verify_release_signature_with_key(&tampered_url, &pub_key).is_err());

        // Tampered sha256 must fail
        let mut tampered_sha = release.clone();
        tampered_sha.sha256 = Some("0".repeat(64));
        assert!(verify_release_signature_with_key(&tampered_sha, &pub_key).is_err());

        // Missing signature must fail
        let mut missing_sig = release.clone();
        missing_sig.signature = None;
        assert!(verify_release_signature_with_key(&missing_sig, &pub_key).is_err());

        // Invalid base64 signature must fail
        let mut bad_b64 = release;
        bad_b64.signature = Some("not!valid!b64".into());
        assert!(verify_release_signature_with_key(&bad_b64, &pub_key).is_err());
    }

    fn release_with(sha256: Option<&str>, url: &str) -> RemoteRelease {
        RemoteRelease {
            version: "9.9.9".into(),
            release_date: None,
            changelog: None,
            download_url: url.into(),
            direct_site_url: None,
            sha256: sha256.map(String::from),
            signature: None,
        }
    }

    #[tokio::test]
    async fn test_download_refuses_release_without_checksum_or_signature() {
        let release = release_with(
            None,
            "https://github.com/Breeze141all/hawk-terminal/releases/download/v9.9.9/x.exe",
        );
        let err = download_installer_file(release, |_, _, _| {}, Arc::new(AtomicBool::new(false)))
            .await
            .unwrap_err();
        assert!(err.contains("sha256") || err.contains("signature"));
    }

    #[tokio::test]
    async fn test_download_refuses_untrusted_url_before_any_request() {
        let release = release_with(Some(ABC_SHA256), "https://evil.example.com/x.exe");
        let err = download_installer_file(release, |_, _, _| {}, Arc::new(AtomicBool::new(false)))
            .await
            .unwrap_err();
        assert!(err.contains("official release location"));
    }

    #[tokio::test]
    async fn test_download_refuses_malicious_release_versions() {
        for bad_ver in ["../evil", "0.9.9\\..\\evil", "1.0.0/evil", ""] {
            let mut release = release_with(
                Some(ABC_SHA256),
                "https://github.com/Breeze141all/hawk-terminal/releases/download/v9.9.9/x.exe",
            );
            release.version = bad_ver.into();
            let err =
                download_installer_file(release, |_, _, _| {}, Arc::new(AtomicBool::new(false)))
                    .await
                    .unwrap_err();
            assert!(
                err.contains("version"),
                "unexpected error for {bad_ver:?}: {err}"
            );
        }
    }
}
