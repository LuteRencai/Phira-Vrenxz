//! iOS 文件共享目录（Documents）自动导入。
//!
//! iOS 端 `Info.plist` 已开启 `UIFileSharingEnabled` / `LSSupportsOpeningDocumentsInPlace`，
//! 「文件」App 里能看到应用的 Documents 目录。启动时在这里创建：
//! - `Documents/谱面`：放入 `.pez` / `.zip` / `.osz` / `.mcz` 谱面文件，自动导入到自定义谱面；
//! - `Documents/资源包`：放入资源包 `.zip`（默认资源包是内置的，不需要也不能放这里），自动导入资源包列表。
//!
//! 文件导入成功后不会被删除，而是把（大小 + 修改时间）记到 `data/ios_shared_imported.json`，
//! 避免每次启动重复导入；同名文件被替换（指纹变化）后会重新导入。
//! 导入失败的文件留在原处，本次运行内不反复重试，重启后可再试一次。

use anyhow::{Context, Result};
use crate::get_data_mut;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tracing::{info, warn};

pub const CHARTS_FOLDER: &str = "谱面";
pub const RESPACKS_FOLDER: &str = "资源包";

const POLL_INTERVAL: Duration = Duration::from_millis(800);

fn shared_root() -> Option<PathBuf> {
    #[cfg(target_os = "ios")]
    {
        use objc2_foundation::{NSSearchPathDirectory, NSSearchPathDomainMask, NSSearchPathForDirectoriesInDomains};
        let dirs = NSSearchPathForDirectoriesInDomains(
            NSSearchPathDirectory::DocumentDirectory,
            NSSearchPathDomainMask::UserDomainMask,
            true,
        );
        return dirs.firstObject().map(|it| PathBuf::from(it.to_string()));
    }
    #[cfg(not(target_os = "ios"))]
    {
        None
    }
}

/// 启动时在 iOS 共享目录里准备好「谱面」「资源包」两个文件夹（非 iOS 平台为空操作）。
pub fn ensure_shared_dirs() {
    let Some(root) = shared_root() else {
        return;
    };
    for name in [CHARTS_FOLDER, RESPACKS_FOLDER] {
        let path = root.join(name);
        if !path.is_dir() {
            if let Err(err) = fs::create_dir_all(&path) {
                warn!(?err, path = %path.display(), "failed to create iOS shared folder");
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    size: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
}

fn file_stamp(path: &Path) -> Option<Stamp> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(Stamp {
        size: meta.len(),
        mtime_secs: modified.as_secs(),
        mtime_nanos: modified.subsec_nanos(),
    })
}

#[derive(Default, Serialize, Deserialize)]
struct ImportState {
    #[serde(default)]
    imported: HashMap<String, Stamp>,
}

fn state_path() -> Option<PathBuf> {
    let root = crate::dir::root().ok()?;
    Some(Path::new(&root).join("ios_shared_imported.json"))
}

fn state() -> &'static Mutex<ImportState> {
    static STATE: OnceLock<Mutex<ImportState>> = OnceLock::new();
    STATE.get_or_init(|| {
        let mut state = ImportState::default();
        if let Some(path) = state_path() {
            if let Ok(text) = fs::read_to_string(&path) {
                match serde_json::from_str::<ImportState>(&text) {
                    Ok(parsed) => state = parsed,
                    Err(err) => warn!(?err, "ignoring invalid iOS shared import state"),
                }
            }
        }
        Mutex::new(state)
    })
}

fn persist_state(state: &ImportState) {
    let Some(path) = state_path() else {
        return;
    };
    match serde_json::to_string(state) {
        Ok(text) => {
            if let Err(err) = fs::write(&path, text) {
                warn!(?err, path = %path.display(), "failed to save iOS shared import state");
            }
        }
        Err(err) => warn!(?err, "failed to serialize iOS shared import state"),
    }
}

fn mark_imported(key: &str, stamp: Stamp) {
    let mut guard = state().lock().unwrap();
    guard.imported.insert(key.to_owned(), stamp);
    failed().lock().unwrap().remove(key);
    persist_state(&guard);
}

fn in_progress() -> &'static Mutex<HashSet<String>> {
    static IN_PROGRESS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    IN_PROGRESS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn failed() -> &'static Mutex<HashMap<String, Stamp>> {
    static FAILED: OnceLock<Mutex<HashMap<String, Stamp>>> = OnceLock::new();
    FAILED.get_or_init(|| Mutex::new(HashMap::new()))
}

fn should_import(key: &str, stamp: Stamp) -> bool {
    if in_progress().lock().unwrap().contains(key) {
        return false;
    }
    if state().lock().unwrap().imported.get(key) == Some(&stamp) {
        return false;
    }
    if failed().lock().unwrap().get(key) == Some(&stamp) {
        return false;
    }
    true
}

fn extension_lower(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|it| it.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn is_chart_file(name: &str) -> bool {
    matches!(extension_lower(name).as_str(), "zip" | "pez" | "osz" | "mcz")
}

fn is_respack_file(name: &str) -> bool {
    extension_lower(name) == "zip"
}

/// 主循环里定期调用：扫描 iOS 共享目录，自动导入新放入的谱面和资源包。
/// 非 iOS 平台直接返回，不做任何事。
pub fn poll() {
    if shared_root().is_none() {
        return;
    }
    static LAST_POLL: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    {
        let mut last = LAST_POLL.get_or_init(|| Mutex::new(None)).lock().unwrap();
        let now = Instant::now();
        if let Some(prev) = *last {
            if now.duration_since(prev) < POLL_INTERVAL {
                return;
            }
        }
        *last = Some(now);
    }
    ensure_shared_dirs();
    scan_charts();
    scan_respacks();
}

fn scan_charts() {
    let Some(root) = shared_root() else {
        return;
    };
    let dir = root.join(CHARTS_FOLDER);
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || !is_chart_file(&name) {
            continue;
        }
        let Some(stamp) = file_stamp(&path) else {
            continue;
        };
        let key = format!("{CHARTS_FOLDER}/{name}");
        if !should_import(&key, stamp) {
            continue;
        }
        in_progress().lock().unwrap().insert(key.clone());
        tokio::spawn(async move {
            import_chart_task(key, path, stamp).await;
        });
    }
}

fn chart_import_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

async fn import_chart_task(key: String, path: PathBuf, stamp: Stamp) {
    // 多个谱面同时放进文件夹时串行导入，避免并发改 DATA / 写 data.json。
    let _guard = chart_import_lock().lock().await;
    let result: Result<()> = async {
        let file = fs::File::open(&path).with_context(|| format!("open {}", path.display()))?;
        let (charts, _warnings) = crate::scene::import_chart_any(file).await?;
        for chart in &charts {
            info!(name = %chart.info.name, path = %path.display(), "auto-imported chart from iOS shared folder");
        }
        get_data_mut().charts.extend(charts);
        crate::save_data()?;
        crate::DROPPED_IMPORT_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
    .await;
    match result {
        Ok(()) => mark_imported(&key, stamp),
        Err(err) => {
            warn!(?err, key = %key, "failed to auto-import chart from iOS shared folder");
            failed().lock().unwrap().insert(key.clone(), stamp);
        }
    }
    in_progress().lock().unwrap().remove(&key);
}

fn scan_respacks() {
    let Some(root) = shared_root() else {
        return;
    };
    let dir = root.join(RESPACKS_FOLDER);
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || !is_respack_file(&name) {
            continue;
        }
        let Some(stamp) = file_stamp(&path) else {
            continue;
        };
        let key = format!("{RESPACKS_FOLDER}/{name}");
        if !should_import(&key, stamp) {
            continue;
        }
        in_progress().lock().unwrap().insert(key.clone());
        let path_str = path.to_string_lossy().into_owned();
        match crate::scene::main::import_respack_from_file(&path_str) {
            Ok(item) => {
                mark_imported(&key, stamp);
                crate::scene::MainScene::store_imported_respack(item);
                info!(path = %path.display(), "auto-imported respack from iOS shared folder");
            }
            Err(err) => {
                warn!(?err, path = %path.display(), "failed to auto-import respack from iOS shared folder");
                failed().lock().unwrap().insert(key.clone(), stamp);
            }
        }
        in_progress().lock().unwrap().remove(&key);
    }
}
