pub mod aggr;
pub mod audio;
pub mod chart;
pub mod config;
pub mod journal;
pub mod layout;
pub mod log;
pub mod metadata;
pub mod panel;
pub mod quant_monitor;
pub mod tickers_table;
pub mod util;

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

pub use metadata::{MarketMetadata, MetadataSource};

pub use audio::AudioStream;
#[cfg(feature = "volume-search")]
pub use chart::volume_search;
pub use config::ScaleFactor;
pub use config::bundle::{
    BundleMetadata, BundlePayload, BundleValidationError, ConfigBundle, ExportType, WorkspaceBundle,
};
pub use config::network::{Network, TradeFetchMode};
pub use config::sidebar::{self, Sidebar};
pub use config::state::{
    DEFAULT_HAWK_STATE_JSON, Layouts, State, default_hawk_layout, default_state,
};
pub use config::theme::{
    Theme, breez_theme, deeptrades_theme, default_theme, flowsurface_legacy_theme,
};
pub use config::timezone::{TimeLabelKind, UserTimezone};
pub use journal::{
    JOURNAL_IMAGES_DIR, JournalEntry, JournalMode, JournalStats, PositionAutofill, TradeSide,
    TradeStatus, delete_journal_image_files, journal_image_path, journal_images_dir,
    journal_thumb_path, load_journal, save_journal,
};

use ::log::{error, info, warn};
pub use layout::{Dashboard, Layout, Pane};

pub const SAVED_STATE_PATH: &str = "saved-state.json";
pub const ALERTS_PATH: &str = "alerts.json";
pub const EXPORTS_DIR: &str = "exports";

pub fn exports_path(file_name: Option<&str>) -> PathBuf {
    let base = data_path(Some(EXPORTS_DIR));
    if let Some(file_name) = file_name {
        base.join(file_name)
    } else {
        base
    }
}

pub fn user_downloads_dir() -> PathBuf {
    dirs_next::download_dir()
        .or_else(|| dirs_next::home_dir().map(|h| h.join("Downloads")))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn save_layout_to_downloads(json: &str, layout_name: &str) -> std::io::Result<PathBuf> {
    let downloads = user_downloads_dir();
    if !downloads.exists() {
        let _ = std::fs::create_dir_all(&downloads);
    }

    let safe_name: String = layout_name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => c,
        })
        .collect();
    let safe_name = safe_name.trim();
    let base_name = if safe_name.is_empty() {
        "layout"
    } else {
        safe_name
    };

    let mut file_path = downloads.join(format!("hawk_layout_{base_name}.json"));
    if file_path.exists() {
        let mut counter = 1;
        loop {
            let candidate = downloads.join(format!("hawk_layout_{base_name} ({counter}).json"));
            if !candidate.exists() {
                file_path = candidate;
                break;
            }
            counter += 1;
        }
    }

    let mut file = File::create(&file_path)?;
    file.write_all(json.as_bytes())?;
    Ok(file_path)
}

pub fn save_export_file(json: &str, file_name: &str) -> std::io::Result<PathBuf> {
    if file_name.is_empty() || file_name.contains('/') || file_name.contains('\\') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Invalid export file name",
        ));
    }
    let mut components = Path::new(file_name).components();
    match (components.next(), components.next()) {
        (Some(std::path::Component::Normal(_)), None) => {}
        _ => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Export file name must be a single path component",
            ));
        }
    }

    let path = exports_path(Some(file_name));
    write_file_atomic(&path, json.as_bytes())?;
    Ok(path)
}

pub use chart::alert::AlertStore;
pub use chart::drawing::{DrawingRecord, DrawingStore, DrawingTemplate, DrawingTemplateStore};

pub const DRAWINGS_PATH: &str = "drawings.json";
pub const DRAWING_TEMPLATES_PATH: &str = "drawing-templates.json";

pub fn save_drawing_templates(
    templates: &[chart::drawing::DrawingTemplate],
) -> std::io::Result<()> {
    let json = serde_json::to_string_pretty(templates)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write_json_to_file(&json, DRAWING_TEMPLATES_PATH)
}

pub fn load_drawing_templates() -> Vec<chart::drawing::DrawingTemplate> {
    load_json_list(&data_path(Some(DRAWING_TEMPLATES_PATH)))
}

pub fn save_drawings(drawings: &[chart::drawing::DrawingRecord]) -> std::io::Result<()> {
    let json = serde_json::to_string_pretty(drawings)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write_json_to_file(&json, DRAWINGS_PATH)
}

pub fn load_drawings() -> Vec<chart::drawing::DrawingRecord> {
    load_json_list(&data_path(Some(DRAWINGS_PATH)))
}

pub fn save_alerts(alerts: &[chart::alert::PriceAlert]) -> std::io::Result<()> {
    let json = serde_json::to_string_pretty(alerts)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write_json_to_file(&json, ALERTS_PATH)
}

pub fn load_alerts() -> Vec<chart::alert::PriceAlert> {
    let mut alerts: Vec<chart::alert::PriceAlert> = load_json_list(&data_path(Some(ALERTS_PATH)));
    for alert in &mut alerts {
        if alert.status == chart::alert::AlertStatus::Active {
            alert.triggered_at = None;
        }
    }
    alerts
}

#[derive(thiserror::Error, Debug, Clone)]
pub enum InternalError {
    #[error("Fetch error: {0}")]
    Fetch(String),
    #[error("Layout error: {0}")]
    Layout(String),
}

/// On Windows, antivirus, backup and sync tools briefly hold files open, which shows up as
/// sharing/access-denied errors (32/5).
fn is_briefly_locked(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::PermissionDenied
        || matches!(error.raw_os_error(), Some(5) | Some(32))
}

const MAX_LOCK_RETRIES: u32 = 16;

fn lock_retry_pause(attempt: u32) -> std::time::Duration {
    std::time::Duration::from_millis(5 * u64::from(attempt))
}

/// Reads a user data file, waiting out a brief lock like `write_file_atomic` does.
fn read_user_file(path: &Path) -> std::io::Result<String> {
    let mut attempt = 0u32;
    loop {
        match std::fs::read_to_string(path) {
            Err(e) if is_briefly_locked(&e) && attempt < MAX_LOCK_RETRIES => {
                attempt += 1;
                std::thread::sleep(lock_retry_pause(attempt));
            }
            result => return result,
        }
    }
}

/// Files that exist but could not be read this session, so what they hold is not in memory.
/// The first save to one moves it aside instead of overwriting it.
static UNREAD_FILES: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// What went wrong while loading user data, for the user to see; see `take_load_problems`.
static LOAD_PROBLEMS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn report_load_problem(problem: String) {
    warn!("{problem}");
    LOAD_PROBLEMS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(problem);
}

/// The problems met while loading user data since the last call.
pub fn take_load_problems() -> Vec<String> {
    std::mem::take(&mut LOAD_PROBLEMS.lock().unwrap_or_else(|e| e.into_inner()))
}

fn mark_unread(path: &Path, error: &std::io::Error) {
    report_load_problem(format!(
        "'{}' could not be read ({error}). It is kept: the next save moves it aside.",
        path.display()
    ));
    let mut unread = UNREAD_FILES.lock().unwrap_or_else(|e| e.into_inner());
    if !unread.iter().any(|p| p == path) {
        unread.push(path.to_path_buf());
    }
}

/// Moves `path` aside if it could not be read this session; an error means it is still there
/// and must not be overwritten.
fn set_unread_file_aside(path: &Path) -> std::io::Result<()> {
    let mut unread = UNREAD_FILES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(index) = unread.iter().position(|p| p == path) else {
        return Ok(());
    };
    if path.exists() && quarantine_corrupt_file(path).is_none() {
        return Err(std::io::Error::other(format!(
            "'{}' could not be read earlier and cannot be moved aside; it is not overwritten",
            path.display()
        )));
    }
    unread.swap_remove(index);
    Ok(())
}

/// Loads a JSON array from `path`. A missing file yields an empty list. A file that exists but
/// cannot be read or parsed is moved aside (never silently discarded), at once or before the
/// next save, so that save cannot overwrite the user's data.
fn load_json_list<T: serde::de::DeserializeOwned>(path: &Path) -> Vec<T> {
    let contents = match read_user_file(path) {
        Ok(contents) => contents,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            mark_unread(path, &e);
            return Vec::new();
        }
    };

    match serde_json::from_str(&contents) {
        Ok(items) => items,
        Err(e) => {
            report_load_problem(match quarantine_corrupt_file(path) {
                Some(aside) => format!(
                    "'{}' is damaged ({e}). It is kept as '{}'.",
                    path.display(),
                    aside.display()
                ),
                None => format!("'{}' is damaged ({e})", path.display()),
            });
            Vec::new()
        }
    }
}

/// Renames an unreadable data file to `<stem>_corrupt_<unix-secs>.<ext>` next to the original.
fn quarantine_corrupt_file(path: &Path) -> Option<PathBuf> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    let stem = path.file_stem()?.to_string_lossy();
    let backup_name = match path.extension() {
        Some(ext) => format!("{stem}_corrupt_{secs}.{}", ext.to_string_lossy()),
        None => format!("{stem}_corrupt_{secs}"),
    };
    let backup_path = path.with_file_name(backup_name);

    match std::fs::rename(path, &backup_path) {
        Ok(()) => {
            info!(
                "Backed up corrupted file to '{}'. It can be restored manually.",
                backup_path.display()
            );
            Some(backup_path)
        }
        Err(e) => {
            warn!(
                "Failed to back up corrupted file '{}' to '{}': {}",
                path.display(),
                backup_path.display(),
                e
            );
            None
        }
    }
}

pub fn write_json_to_file(json: &str, file_name: &str) -> std::io::Result<()> {
    let path = data_path(Some(file_name));
    set_unread_file_aside(&path)?;
    write_file_atomic(&path, json.as_bytes())
}

/// Writes via a unique temp file in the same directory and persists it atomically.
/// The temp file is fsynced first so a crash or power loss cannot leave an empty or truncated
/// target behind, and `tempfile::NamedTempFile::persist` performs atomic replacement without
/// deleting the existing target first.
fn write_file_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "Invalid state file path")
    })?;

    if !parent.exists() {
        std::fs::create_dir_all(parent)?;
    }

    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("state");
    let prefix = format!(".{stem}.tmp.{}.", std::process::id());
    let mut tmp = tempfile::Builder::new()
        .prefix(&prefix)
        .tempfile_in(parent)?;
    tmp.write_all(contents)?;
    tmp.flush()?;
    tmp.as_file().sync_all()?;

    static PERSIST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _persist_guard = PERSIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let mut attempt = 0u32;
    loop {
        match tmp.persist(path) {
            Ok(_) => return Ok(()),
            Err(err) => {
                // Retry briefly with the same temp file.
                if is_briefly_locked(&err.error) && attempt < MAX_LOCK_RETRIES {
                    attempt += 1;
                    tmp = err.file;
                    std::thread::sleep(lock_retry_pause(attempt));
                    continue;
                }
                return Err(err.error);
            }
        }
    }
}

pub fn read_from_file(file_name: &str) -> Result<State, Box<dyn std::error::Error>> {
    let path = data_path(Some(file_name));

    let contents = match read_user_file(&path) {
        Ok(contents) => contents,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                mark_unread(&path, &e);
            }
            return Err(Box::new(e));
        }
    };

    match serde_json::from_str(&contents) {
        Ok(state) => Ok(state),
        Err(e) => {
            // If parsing fails, backup the file
            // Create backup file with different name to prevent overwriting it
            let backup_file_name = if let Some(pos) = file_name.rfind('.') {
                format!("{}_old{}", &file_name[..pos], &file_name[pos..])
            } else {
                format!("{}_old", file_name)
            };

            let backup_path = data_path(Some(&backup_file_name));

            if let Err(rename_err) = std::fs::rename(&path, &backup_path) {
                warn!(
                    "Failed to backup corrupted state file '{}' to '{}': {}",
                    path.display(),
                    backup_path.display(),
                    rename_err
                );
            } else {
                info!(
                    "Backed up corrupted state file to '{}'. It can be restored manually.",
                    backup_path.display()
                );
            }

            Err(Box::new(e))
        }
    }
}

pub fn open_data_folder() -> Result<(), InternalError> {
    let pathbuf = data_path(None);

    if pathbuf.exists() {
        if let Err(err) = open::that(&pathbuf) {
            Err(InternalError::Layout(format!(
                "Failed to open data folder: {:?}, error: {}",
                pathbuf, err
            )))
        } else {
            info!("Opened data folder: {:?}", pathbuf);
            Ok(())
        }
    } else {
        Err(InternalError::Layout(format!(
            "Data folder does not exist: {:?}",
            pathbuf
        )))
    }
}

pub fn open_exports_folder() -> Result<(), InternalError> {
    let pathbuf = exports_path(None);
    if !pathbuf.exists() {
        let _ = std::fs::create_dir_all(&pathbuf);
    }

    if let Err(err) = open::that(&pathbuf) {
        Err(InternalError::Layout(format!(
            "Failed to open exports folder: {:?}, error: {}",
            pathbuf, err
        )))
    } else {
        info!("Opened exports folder: {:?}", pathbuf);
        Ok(())
    }
}

static MIGRATION_ONCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn ensure_migration_from_legacy(hawk_dir: &Path, flowsurface_dir: &Path) {
    if MIGRATION_ONCE.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    migrate_from_legacy(hawk_dir, flowsurface_dir);
}

/// Copies the user's files from the legacy folder into a data folder that is not in use yet.
///
/// The app writes a real `saved-state.json` on its first start, so once there is one the folder
/// is the user's: a list of 2 bytes in it is one they emptied (`[]`), not an installer's stub,
/// and must stay empty.
fn migrate_from_legacy(hawk_dir: &Path, flowsurface_dir: &Path) {
    let is_stub = |path: &Path| std::fs::metadata(path).map_or(true, |m| m.len() <= 2);
    if !flowsurface_dir.is_dir() || !is_stub(&hawk_dir.join(SAVED_STATE_PATH)) {
        return;
    }
    let _ = std::fs::create_dir_all(hawk_dir);

    // the state last: it marks the folder as in use, so an interrupted copy starts over
    let critical_files = [
        "drawings.json",
        "alerts.json",
        "drawing-templates.json",
        "journal.json",
        "metadata-cache.json",
        SAVED_STATE_PATH,
    ];

    let src_journal = flowsurface_dir.join("journal_images");
    let dst_journal = hawk_dir.join("journal_images");
    if src_journal.exists() && !dst_journal.exists() {
        let _ = copy_dir_all_recursive(&src_journal, &dst_journal);
    }

    for file_name in critical_files {
        let src = flowsurface_dir.join(file_name);
        let dst = hawk_dir.join(file_name);
        if src.is_file()
            && is_stub(&dst)
            && let Err(e) = std::fs::copy(&src, &dst)
        {
            warn!("Failed to migrate '{}': {e}", src.display());
        }
    }
}

fn copy_dir_all_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    if !dst.exists() {
        std::fs::create_dir_all(dst)?;
    }
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir_all_recursive(&entry.path(), &dst.join(entry.file_name()))?;
        } else {
            std::fs::copy(entry.path(), dst.join(entry.file_name()))?;
        }
    }
    Ok(())
}

/// Where `path_name` lies in a data folder chosen by the user.
fn path_in(folder: &Path, path_name: Option<&str>) -> PathBuf {
    path_name.map_or_else(|| folder.to_path_buf(), |name| folder.join(name))
}

pub fn data_path(path_name: Option<&str>) -> PathBuf {
    if let Ok(path) =
        std::env::var("HAWK_DATA_PATH").or_else(|_| std::env::var("FLOWSURFACE_DATA_PATH"))
    {
        path_in(Path::new(&path), path_name)
    } else if let Some(test_dir) = cargo_test_data_dir() {
        match path_name {
            Some(path_name) => test_dir.join(path_name),
            None => test_dir,
        }
    } else {
        let data_dir = dirs_next::data_dir().unwrap_or_else(|| PathBuf::from("."));
        let hawk_dir = data_dir.join("hawk-terminal");
        let flowsurface_dir = data_dir.join("flowsurface");

        ensure_migration_from_legacy(&hawk_dir, &flowsurface_dir);

        let base_dir = if hawk_dir.exists() {
            hawk_dir
        } else if flowsurface_dir.exists() {
            flowsurface_dir
        } else {
            hawk_dir
        };
        if let Some(path_name) = path_name {
            base_dir.join(path_name)
        } else {
            base_dir
        }
    }
}

/// Whether `exe` lies where cargo puts test binaries: `target/<profile>/deps/`, and since Rust
/// 1.100 `target/<profile>/build/<package>/<hash>/out/`. The app itself (`cargo run`, installed
/// builds) runs from neither.
fn is_cargo_test_exe(exe: &Path) -> bool {
    let mut folders = exe
        .ancestors()
        .skip(1)
        .map(|folder| folder.file_name().and_then(|name| name.to_str()));
    match folders.next().flatten() {
        Some("deps") => true,
        // <hash>, <package>, then `build`
        Some("out") => folders.nth(2).flatten() == Some("build"),
        _ => false,
    }
}

/// A per-process temp dir when this is a `cargo test` binary, so tests that touch the global
/// drawing/alert/template stores never read or write the user's real data dir.
fn cargo_test_data_dir() -> Option<PathBuf> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let exe = std::env::current_exe().ok()?;
        if !is_cargo_test_exe(&exe) {
            return None;
        }
        let dir = std::env::temp_dir().join(format!("hawk-terminal-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok()?;
        Some(dir)
    })
    .clone()
}

fn cleanup_directory(data_path: &PathBuf) -> usize {
    if !data_path.exists() {
        warn!("Data path {:?} does not exist, skipping cleanup", data_path);
        return 0;
    }

    let re = regex::Regex::new(r".*-(\d{4}-\d{2}-\d{2})\.(?:zip|bin)$")
        .expect("Cleanup regex pattern is valid");
    let today = chrono::Local::now().date_naive();
    let mut deleted_files = Vec::new();

    let entries = match std::fs::read_dir(data_path) {
        Ok(entries) => entries,
        Err(e) => {
            error!("Failed to read data directory {:?}: {}", data_path, e);
            return 0;
        }
    };

    let max_days = exchange::fetcher::trade_history_lookback_days() as i64;

    for entry in entries.filter_map(Result::ok) {
        let symbol_dir = match std::fs::read_dir(entry.path()) {
            Ok(dir) => dir,
            Err(e) => {
                error!("Failed to read symbol directory {:?}: {}", entry.path(), e);
                continue;
            }
        };

        for file in symbol_dir.filter_map(Result::ok) {
            let path = file.path();
            let Some(filename) = path.to_str() else {
                continue;
            };

            if let Some(cap) = re.captures(filename)
                && let Ok(file_date) = chrono::NaiveDate::parse_from_str(&cap[1], "%Y-%m-%d")
            {
                let days_old = today.signed_duration_since(file_date).num_days();
                if days_old > max_days {
                    if let Err(e) = std::fs::remove_file(&path) {
                        error!("Failed to remove old file {}: {}", filename, e);
                    } else {
                        deleted_files.push(filename.to_string());
                        info!("Removed old file: {}", filename);
                    }
                }
            }
        }
    }

    deleted_files.len()
}

pub fn cleanup_old_market_data() -> usize {
    let paths = ["um", "cm"].map(|market_type| {
        data_path(Some(&format!(
            "market_data/binance/data/futures/{}/daily/aggTrades",
            market_type
        )))
    });

    let total_deleted: usize = paths.iter().map(cleanup_directory).sum();

    info!("File cleanup completed. Deleted {} files", total_deleted);
    total_deleted
}

/// Wall-clock budget for a performance test. Shared CI runners are ~3x slower than a
/// dev machine, so the budget is widened there (`CI` is set by GitHub Actions); locally
/// it stays strict. Still catches complexity regressions, which cost far more than 4x.
#[cfg(test)]
pub(crate) fn perf_budget_ms(local_ms: u128) -> u128 {
    if std::env::var_os("CI").is_some() {
        local_ms * 4
    } else {
        local_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_data_path_stays_out_of_the_user_dir_under_cargo_test() {
        if std::env::var_os("HAWK_DATA_PATH").is_some()
            || std::env::var_os("FLOWSURFACE_DATA_PATH").is_some()
        {
            return; // an explicit override wins, by design
        }
        // Tests used to load and save the user's real drawings.json/alerts.json.
        let path = data_path(Some(DRAWINGS_PATH));
        assert!(path.starts_with(std::env::temp_dir()), "{}", path.display());
    }

    #[test]
    fn test_cargo_test_binaries_are_told_from_the_app() {
        for exe in [
            "/w/target/debug/deps/hawk_data-0a1b",
            "/w/target/debug/build/hawk-data/0a1b/out/hawk_data-0a1b",
            "/w/target/x86_64-unknown-linux-gnu/release/build/hawk-data/0a1b/out/hawk_data",
        ] {
            assert!(is_cargo_test_exe(Path::new(exe)), "{exe}");
        }
        for exe in [
            "/w/target/debug/hawk-terminal",
            "/w/target/release/hawk-terminal",
            "/home/me/out/hawk-terminal",
            "/home/me/build/hawk/out/hawk-terminal",
            "hawk-terminal",
        ] {
            assert!(!is_cargo_test_exe(Path::new(exe)), "{exe}");
        }
    }

    #[test]
    fn test_migration_fills_a_new_folder_and_leaves_one_in_use_alone() {
        let root = tempfile::tempdir().unwrap();
        let (hawk, legacy) = (root.path().join("hawk"), root.path().join("legacy"));
        std::fs::create_dir_all(legacy.join("journal_images")).unwrap();
        let old = r#"[{"old":true}]"#;
        for name in [SAVED_STATE_PATH, "journal.json", "alerts.json"] {
            std::fs::write(legacy.join(name), old).unwrap();
        }
        let read = |name: &str| std::fs::read_to_string(hawk.join(name)).unwrap();

        // an installer's empty stubs are filled
        std::fs::create_dir_all(&hawk).unwrap();
        std::fs::write(hawk.join("journal.json"), "[]").unwrap();
        std::fs::write(hawk.join(SAVED_STATE_PATH), "{}").unwrap();
        migrate_from_legacy(&hawk, &legacy);
        for name in [SAVED_STATE_PATH, "journal.json", "alerts.json"] {
            assert_eq!(read(name), old, "{name}");
        }
        assert!(hawk.join("journal_images").is_dir());

        // the user deleted the last entry of a list: it stays deleted
        std::fs::write(hawk.join("journal.json"), "[]").unwrap();
        std::fs::remove_file(hawk.join("alerts.json")).unwrap();
        migrate_from_legacy(&hawk, &legacy);
        assert_eq!(read("journal.json"), "[]");
        assert!(!hawk.join("alerts.json").exists());
    }

    #[test]
    fn test_a_file_that_could_not_be_read_is_never_overwritten() {
        // a folder in the file's place: it exists and cannot be read as a file
        let name = "unreadable_list_test.json";
        let path = data_path(Some(name));
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("inside"), "the user's data").unwrap();

        assert!(load_json_list::<u32>(&path).is_empty());
        assert!(
            take_load_problems()
                .iter()
                .any(|p| p.contains("unreadable_list_test")),
            "the user is told"
        );

        write_json_to_file("[1]", name).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[1]");
        let aside = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| Some(e.ok()?.path()))
            .find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("unreadable_list_test_corrupt_"))
            })
            .expect("the original is kept");
        assert_eq!(
            std::fs::read_to_string(aside.join("inside")).unwrap(),
            "the user's data"
        );

        // from now on the file is ours again
        write_json_to_file("[1,2]", name).unwrap();
        assert_eq!(load_json_list::<u32>(&path), [1, 2]);
    }

    #[test]
    fn test_files_keep_their_names_in_a_chosen_data_folder() {
        let folder = Path::new("hawk-data");
        assert_eq!(path_in(folder, None), folder);
        assert_eq!(
            path_in(folder, Some(DRAWINGS_PATH)),
            folder.join(DRAWINGS_PATH)
        );
    }

    #[test]
    fn test_cleanup_directory_recognizes_bin_and_zip() {
        let temp_dir = std::env::temp_dir().join(format!(
            "test_cleanup_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let btc_dir = temp_dir.join("BTCUSDT");
        let eth_dir = temp_dir.join("ETHUSDT");
        std::fs::create_dir_all(&btc_dir).unwrap();
        std::fs::create_dir_all(&eth_dir).unwrap();

        let old_date = "2020-01-01";
        let recent_date = chrono::Local::now()
            .date_naive()
            .format("%Y-%m-%d")
            .to_string();

        let btc_old_zip = btc_dir.join(format!("BTCUSDT-aggTrades-{old_date}.zip"));
        let btc_old_bin = btc_dir.join(format!("BTCUSDT-aggTrades-{old_date}.bin"));
        let btc_recent_bin = btc_dir.join(format!("BTCUSDT-aggTrades-{recent_date}.bin"));
        std::fs::write(&btc_old_zip, b"test").unwrap();
        std::fs::write(&btc_old_bin, b"test").unwrap();
        std::fs::write(&btc_recent_bin, b"test").unwrap();

        let eth_old_zip = eth_dir.join(format!("ETHUSDT-aggTrades-{old_date}.zip"));
        let eth_old_bin = eth_dir.join(format!("ETHUSDT-aggTrades-{old_date}.bin"));
        let eth_recent_bin = eth_dir.join(format!("ETHUSDT-aggTrades-{recent_date}.bin"));
        std::fs::write(&eth_old_zip, b"test").unwrap();
        std::fs::write(&eth_old_bin, b"test").unwrap();
        std::fs::write(&eth_recent_bin, b"test").unwrap();

        let deleted = cleanup_directory(&temp_dir);
        assert_eq!(deleted, 4);

        assert!(!btc_old_zip.exists());
        assert!(!btc_old_bin.exists());
        assert!(btc_recent_bin.exists());

        assert!(!eth_old_zip.exists());
        assert!(!eth_old_bin.exists());
        assert!(eth_recent_bin.exists());

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_save_layout_to_downloads() {
        let dummy_json = r#"{"test": true}"#;
        let layout_name = "Test/Special:Layout*";
        let saved =
            save_layout_to_downloads(dummy_json, layout_name).expect("Must save to downloads");
        assert!(saved.exists());
        let file_name = saved.file_name().unwrap().to_string_lossy();
        assert!(file_name.starts_with("hawk_layout_Test_Special_Layout_"));
        assert!(file_name.ends_with(".json"));

        let content = std::fs::read_to_string(&saved).unwrap();
        assert_eq!(content, dummy_json);

        let _ = std::fs::remove_file(saved);
    }

    #[test]
    fn test_write_json_to_file_atomic() {
        let test_file = format!("test_atomic_{}.json", uuid::Uuid::new_v4());
        let data1 = r#"{"version": 1}"#;
        let data2 = r#"{"version": 2}"#;

        assert!(write_json_to_file(data1, &test_file).is_ok());
        let read1 = std::fs::read_to_string(data_path(Some(&test_file))).unwrap();
        assert_eq!(read1, data1);

        assert!(write_json_to_file(data2, &test_file).is_ok());
        let read2 = std::fs::read_to_string(data_path(Some(&test_file))).unwrap();
        assert_eq!(read2, data2);

        let _ = std::fs::remove_file(data_path(Some(&test_file)));
    }

    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct Item {
        id: u32,
    }

    fn scratch_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hawk-data-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn corrupt_backups(dir: &Path, prefix: &str) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(prefix) && n.contains("_corrupt_"))
            })
            .collect()
    }

    #[test]
    fn test_load_json_list_missing_file_is_empty_without_side_effects() {
        let dir = scratch_dir();
        let items: Vec<Item> = load_json_list(&dir.join("drawings.json"));
        assert!(items.is_empty());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn test_load_json_list_reads_valid_file_and_keeps_it() {
        let dir = scratch_dir();
        let path = dir.join("drawings.json");
        std::fs::write(&path, r#"[{"id":1},{"id":2}]"#).unwrap();

        let items: Vec<Item> = load_json_list(&path);
        assert_eq!(items, vec![Item { id: 1 }, Item { id: 2 }]);
        assert!(path.exists());
        assert!(corrupt_backups(&dir, "drawings").is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn test_load_json_list_corrupt_file_is_quarantined_not_lost() {
        let dir = scratch_dir();
        let path = dir.join("drawings.json");
        let corrupt = r#"[{"id":1},{"id":"#;
        std::fs::write(&path, corrupt).unwrap();

        let items: Vec<Item> = load_json_list(&path);
        assert!(items.is_empty());
        assert!(!path.exists(), "corrupt file must be moved away");

        let backups = corrupt_backups(&dir, "drawings");
        assert_eq!(backups.len(), 1);
        assert_eq!(std::fs::read_to_string(&backups[0]).unwrap(), corrupt);
        assert_eq!(backups[0].extension().unwrap(), "json");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn test_save_after_corrupt_load_cannot_destroy_original_data() {
        let dir = scratch_dir();
        let path = dir.join("alerts.json");
        std::fs::write(&path, "not json at all").unwrap();

        let items: Vec<Item> = load_json_list(&path);
        assert!(items.is_empty());
        write_file_atomic(&path, b"[]").unwrap();

        let backups = corrupt_backups(&dir, "alerts");
        assert_eq!(backups.len(), 1);
        assert_eq!(
            std::fs::read_to_string(&backups[0]).unwrap(),
            "not json at all"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[]");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn test_quarantine_handles_names_without_extension() {
        let dir = scratch_dir();
        let path = dir.join("state");
        std::fs::write(&path, "x").unwrap();

        let backup = quarantine_corrupt_file(&path).unwrap();
        assert!(!path.exists());
        assert!(
            backup
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("state_corrupt_")
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn test_write_file_atomic_creates_dirs_replaces_and_leaves_no_temp_files() {
        let dir = scratch_dir();
        let path = dir.join("nested").join("saved.json");

        write_file_atomic(&path, b"first").unwrap();
        write_file_atomic(&path, b"second").unwrap();

        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
        let leftovers = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(leftovers, 1, "temp file must not remain after rename");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn test_write_file_atomic_concurrent_16_threads() {
        let dir = scratch_dir();
        let path = std::sync::Arc::new(dir.join("concurrent.json"));

        std::thread::scope(|s| {
            for tid in 0..16 {
                let p = path.clone();
                s.spawn(move || {
                    for iter in 0..10 {
                        let payload = format!(r#"{{"thread":{tid},"iter":{iter},"pad":"abcdef"}}"#);
                        write_file_atomic(&p, payload.as_bytes()).expect("atomic write must pass");
                        let read_back = std::fs::read_to_string(&*p).expect("read back must pass");
                        let parsed: serde_json::Value = serde_json::from_str(&read_back)
                            .expect("target must always be valid JSON");
                        assert!(parsed.get("thread").is_some());
                    }
                });
            }
        });

        let entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert_eq!(entries.len(), 1, "zero leftover .tmp.* files may remain");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn test_save_export_file_rejects_traversal() {
        for bad in [
            "../../escaped.json",
            "sub/file.json",
            "sub\\file.json",
            "..\\escaped.json",
            "..",
            ".",
            "",
        ] {
            let err = save_export_file("{}", bad).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput, "bad={bad:?}");
        }
    }
}
