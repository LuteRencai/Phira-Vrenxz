//! FNF 模组发现与资源查找。
//!
//! 模组目录：`<data>/fnf_mods/<模组名>/`（解压出来的 FNF 模组根目录，里面应有 `data/`、`songs/`、
//! `images/`、`sounds/`、`characters/`、`stages/` 等）。模组目录多套一层也能认（向下找 2 层）。
//! `fnf_mods/_base/` 是可选的原版公共素材目录（模组里缺少 UI/音符/音效贴图时从这里兜底）。

use super::chart::{self, FnfChart};
use anyhow::{anyhow, Context, Result};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
};

pub fn mods_root() -> PathBuf {
    crate::dir::root()
        .map(|r| PathBuf::from(r).join("fnf_mods"))
        .unwrap_or_else(|_| PathBuf::from("fnf_mods"))
}

pub fn base_assets_root() -> PathBuf {
    mods_root().join("_base")
}

#[derive(Clone, Debug)]
pub struct ChartFile {
    pub difficulty: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug)]
pub struct FnfSongEntry {
    /// `data/` 下的目录名（也是 `songs/` 下音频目录名）
    pub key: String,
    pub title: String,
    pub artist: String,
    pub charts: Vec<ChartFile>,
    pub meta: Option<Value>,
    pub problems: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct FnfModInfo {
    /// 模组根目录（包含 data/ 的那一层）
    pub dir: PathBuf,
    pub name: String,
    pub author: String,
    pub songs: Vec<FnfSongEntry>,
}

/// 忽略大小写查找一个已存在的路径（逐段解析，找不到再列目录比对）。
pub fn find_ci(base: &Path, rel: &str) -> Option<PathBuf> {
    let rel = rel.replace('\\', "/");
    let mut cur = base.to_path_buf();
    for comp in rel.split('/').filter(|it| !it.is_empty() && *it != ".") {
        let next = cur.join(comp);
        if next.exists() {
            cur = next;
            continue;
        }
        let want = comp.to_lowercase();
        let mut found = None;
        if let Ok(rd) = fs::read_dir(&cur) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().to_lowercase() == want {
                    found = Some(e.path());
                    break;
                }
            }
        }
        cur = found?;
    }
    Some(cur)
}

/// 在一组根目录里按相对路径找文件（前面的根优先）。
pub fn find_in_roots(roots: &[PathBuf], rel: &str) -> Option<PathBuf> {
    for r in roots {
        if let Some(p) = find_ci(r, rel) {
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// 某个模组（+ 可选公共素材目录）的资源查找器。
#[derive(Clone, Debug)]
pub struct AssetRoots {
    pub roots: Vec<PathBuf>,
}

impl AssetRoots {
    pub fn new(mod_root: &Path) -> Self {
        let mut roots = vec![mod_root.to_path_buf()];
        let base = base_assets_root();
        if base.is_dir() {
            roots.push(base);
        }
        Self { roots }
    }

    pub fn find_image(&self, name: &str) -> Option<PathBuf> {
        find_in_roots(&self.roots, &format!("images/{name}"))
    }

    /// 按扩展名候选找图片：`foo` → `images/foo.png` / `.jpg`
    pub fn find_image_any(&self, stem: &str) -> Option<PathBuf> {
        for ext in ["png", "jpg", "jpeg"] {
            if let Some(p) = self.find_image(&format!("{stem}.{ext}")) {
                return Some(p);
            }
        }
        None
    }

    /// 找 Sparrow 图集：给定贴图名（不带扩展名，如 `NOTE_assets`），返回 (png, xml 可选)。
    pub fn find_sparrow(&self, name: &str) -> Option<(PathBuf, Option<PathBuf>)> {
        let png = self.find_image(&format!("{name}.png")).or_else(|| self.find_image(&format!("{name}.PNG")))?;
        let xml = {
            let p = self.find_image(&format!("{name}.xml"));
            p.filter(|x| x.is_file())
        };
        Some((png, xml))
    }

    /// 找音效：`sounds/<name>.ogg|mp3|wav`
    pub fn find_sound(&self, name: &str) -> Option<PathBuf> {
        for ext in ["ogg", "mp3", "wav"] {
            if let Some(p) = find_in_roots(&self.roots, &format!("sounds/{name}.{ext}")) {
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        None
    }

    /// 找角色 / 舞台 json：`<folder>/<name>.json`
    pub fn find_data_json(&self, folder: &str, name: &str) -> Option<PathBuf> {
        find_in_roots(&self.roots, &format!("{folder}/{name}.json")).filter(|p| p.is_file())
    }
}

fn read_polymod_meta(dir: &Path) -> (Option<String>, Option<String>) {
    let meta = ["_polymod_meta.json", "polymod_meta.json", "pack.json"]
        .iter()
        .filter_map(|f| find_ci(dir, f))
        .next()
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let Some(v) = meta else { return (None, None) };
    let title = v.get("title").and_then(|x| x.as_str()).map(|x| x.to_string());
    let author = v.get("author").and_then(|x| x.as_str()).map(|x| x.to_string());
    (title, author)
}

/// 模组根：优先自己就有 data/ 或 songs/，否则向下找 1~2 层。
fn locate_mod_root(dir: &Path) -> Option<PathBuf> {
    let has = |d: &Path| {
        find_ci(d, "data").map(|p| p.is_dir()).unwrap_or(false)
            || find_ci(d, "songs").map(|p| p.is_dir()).unwrap_or(false)
    };
    if has(dir) {
        return Some(dir.to_path_buf());
    }
    let mut level = vec![dir.to_path_buf()];
    for _ in 0..2 {
        let mut next = Vec::new();
        for d in &level {
            let Ok(rd) = fs::read_dir(d) else { continue };
            let mut kids: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_dir()
                        && !p
                            .file_name()
                            .map(|n| {
                                let s = n.to_string_lossy();
                                s.starts_with('.') || s.starts_with('_')
                            })
                            .unwrap_or(true)
                })
                .collect();
            kids.sort();
            for k in kids {
                if has(&k) {
                    return Some(k);
                }
                next.push(k);
            }
        }
        if next.is_empty() {
            break;
        }
        level = next;
    }
    None
}

fn parse_metadata_value(song_dir: &Path, key: &str) -> Option<Value> {
    let candidates = ["metadata.json", &format!("{key}-metadata.json")];
    for c in candidates {
        if let Some(p) = find_ci(song_dir, c) {
            if let Ok(s) = fs::read_to_string(p) {
                if let Ok(v) = serde_json::from_str::<Value>(&s) {
                    if v.is_object() {
                        return Some(v);
                    }
                }
            }
        }
    }
    // 任意 *metadata*.json
    if let Ok(rd) = fs::read_dir(song_dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_lowercase();
            if n.ends_with(".json") && n.contains("metadata") {
                if let Ok(s) = fs::read_to_string(e.path()) {
                    if let Ok(v) = serde_json::from_str::<Value>(&s) {
                        if v.is_object() {
                            return Some(v);
                        }
                    }
                }
            }
        }
    }
    None
}

fn chart_looks_valid(v: &Value) -> Option<(&'static str, String)> {
    if let Some(song) = v.get("song").filter(|it| it.is_object()) {
        if song.get("notes").is_some() {
            let title = song.get("song").and_then(|x| x.as_str()).unwrap_or("").to_string();
            return Some(("legacy", title));
        }
    }
    if let Some(notes) = v.get("notes").filter(|it| it.is_object()) {
        if v.get("version").is_some() || v.get("scrollSpeed").is_some() {
            let title = v.get("songName").and_then(|x| x.as_str()).unwrap_or("").to_string();
            return Some(("v2", title));
        }
    }
    None
}

fn scan_song(data_dir: &Path, key: &str) -> Option<FnfSongEntry> {
    let song_dir = find_ci(data_dir, key)?;
    let rd = fs::read_dir(&song_dir).ok()?;
    let mut charts: Vec<ChartFile> = Vec::new();
    let mut title = String::new();
    let mut problems = Vec::new();
    let mut files: Vec<(String, PathBuf)> = rd
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            if name.to_lowercase().ends_with(".json") {
                Some((name, e.path()))
            } else {
                None
            }
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, path) in &files {
        let lower = name.to_lowercase();
        if lower.contains("metadata") {
            continue;
        }
        let Ok(text) = fs::read_to_string(path) else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
        if let Some((_kind, t)) = chart_looks_valid(&v) {
            let diff = chart::difficulty_from_filename(name);
            if title.is_empty() && !t.is_empty() {
                title = t;
            }
            charts.push(ChartFile {
                difficulty: diff,
                path: path.clone(),
            });
        }
    }
    if charts.is_empty() {
        // 没有合法谱面：不算一首歌
        if problems.is_empty() {
            return None;
        }
    }
    let meta = parse_metadata_value(&song_dir, key);
    let mut artist = String::new();
    if let Some(m) = &meta {
        let src = m.get("songData").unwrap_or(m);
        if let Some(t) = src.get("songName").and_then(|x| x.as_str()) {
            if !t.is_empty() {
                title = t.to_string();
            }
        }
        if let Some(a) = src.get("artist").and_then(|x| x.as_str()) {
            artist = a.to_string();
        }
    }
    if title.is_empty() {
        title = key.to_string();
    }
    Some(FnfSongEntry {
        key: key.to_string(),
        title,
        artist,
        charts,
        meta,
        problems,
    })
}

pub fn scan_mod_at(root: &Path, dir_name: &str) -> FnfModInfo {
    let (t, a) = read_polymod_meta(root);
    let name = t.unwrap_or_else(|| dir_name.to_string());
    let author = a.unwrap_or_default();
    let mut songs = Vec::new();
    let data_root = find_ci(root, "data");
    let songs_root = find_ci(root, "songs");
    // 1) data/<key>/ 里的谱面
    let mut keys: Vec<String> = Vec::new();
    if let Some(d) = &data_root {
        if let Ok(rd) = fs::read_dir(d) {
            for e in rd.flatten() {
                if e.path().is_dir() {
                    let k = e.file_name().to_string_lossy().to_string();
                    if k.starts_with('.') {
                        continue;
                    }
                    keys.push(k);
                }
            }
        }
    }
    keys.sort();
    if let Some(d) = &data_root {
        for k in &keys {
            if let Some(s) = scan_song(d, k) {
                songs.push(s);
            }
        }
    }
    // 2) 有些模组只有 songs/<key>/Inst.ogg 没有 data/ 谱面：不列（无法游玩）。
    let _ = songs_root;
    FnfModInfo {
        dir: root.to_path_buf(),
        name,
        author,
        songs,
    }
}

/// 扫描 `fnf_mods/` 下全部模组。
pub fn scan_mods() -> Vec<FnfModInfo> {
    let root = mods_root();
    let _ = fs::create_dir_all(&root);
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(&root) else { return out };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let path = e.path();
        if !path.is_dir() {
            continue;
        }
        let dir_name = e.file_name().to_string_lossy().to_string();
        if dir_name.starts_with('_') || dir_name.starts_with('.') {
            continue;
        }
        if let Some(root) = locate_mod_root(&path) {
            let info = scan_mod_at(&root, &dir_name);
            out.push(info);
        }
    }
    out
}

/// 一首歌的音频文件。
#[derive(Clone, Debug, Default)]
pub struct SongAudio {
    pub inst: Option<PathBuf>,
    pub voices: Option<PathBuf>,
}

fn find_audio_in(dir: &Path, stem: &str) -> Option<PathBuf> {
    let rd = fs::read_dir(dir).ok()?;
    let want = stem.to_lowercase();
    let mut cands: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            let (base, ext) = n.rsplit_once('.')?;
            let ext = ext.to_lowercase();
            if base.to_lowercase() == want && matches!(ext.as_str(), "ogg" | "mp3" | "wav" | "flac") {
                Some(e.path())
            } else {
                None
            }
        })
        .collect();
    cands.sort();
    cands.into_iter().next()
}

impl FnfSongEntry {
    /// 找 `songs/<key>/`（也尝试歌名目录）里的 Inst / Voices。
    pub fn audio(&self, mod_root: &Path) -> SongAudio {
        let mut audio = SongAudio::default();
        let Some(songs_root) = find_ci(mod_root, "songs") else { return audio };
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(d) = find_ci(&songs_root, &self.key) {
            if d.is_dir() {
                dirs.push(d);
            }
        }
        if let Some(d) = find_ci(&songs_root, &self.title.to_lowercase()) {
            if d.is_dir() && !dirs.contains(&d) {
                dirs.push(d);
            }
        }
        // 也允许 songs/ 下直接堆着 Inst.ogg
        dirs.push(songs_root);
        for d in dirs {
            if audio.inst.is_none() {
                audio.inst = find_audio_in(&d, "inst");
            }
            if audio.voices.is_none() {
                audio.voices = find_audio_in(&d, "voices");
            }
            if audio.inst.is_some() && audio.voices.is_some() {
                break;
            }
        }
        audio
    }
}

impl FnfModInfo {
    pub fn assets(&self) -> AssetRoots {
        AssetRoots::new(&self.dir)
    }
}

/// 读取某个难度谱面并套上元数据。
pub fn load_song_chart(entry: &FnfSongEntry, difficulty: &str) -> Result<FnfChart> {
    let file = entry
        .charts
        .iter()
        .find(|c| c.difficulty == difficulty)
        .or_else(|| entry.charts.first())
        .ok_or_else(|| anyhow!("没有找到可用的谱面文件"))?;
    let text = fs::read_to_string(&file.path).with_context(|| format!("读取谱面失败: {}", file.path.display()))?;
    let mut charts = chart::parse_chart_json(&text, &file.difficulty)?;
    let mut c = if let Some(i) = charts.iter().position(|it| it.difficulty == file.difficulty) {
        charts.swap_remove(i)
    } else {
        charts.remove(0)
    };
    if let Some(meta) = &entry.meta {
        chart::apply_metadata(&mut c, meta);
    }
    if c.song_name.is_empty() {
        c.song_name = entry.title.clone();
    }
    Ok(c)
}