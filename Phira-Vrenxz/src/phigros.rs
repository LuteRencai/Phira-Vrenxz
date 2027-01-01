//! Phigros 官谱数据源（与 swordalt/phigros-chart-downloader 同源：7aGiven/Phigros_Resource）
//! - info 分支：info.tsv（id / 曲名 / 作曲 / 曲绘师 / 各难度谱师）、difficulty.tsv（各难度定数）
//! - chart 分支：`{songId}.0/{EZ|HD|IN|AT}.json`（Phigros 官方格式，prpr 原生解析）
//! - music 分支：`{songId}.ogg`
//! - illustration 分支：`{songId}.png`
//! 下载后落到本地 `charts/download/pgr_{nid}`，格式与其它本地谱面一致。
use std::{
    collections::HashMap,
    path::Path,
    sync::{OnceLock, RwLock},
};

use anyhow::{anyhow, Context, Result};
use prpr::info::{ChartFormat, ChartInfo};

pub const DIFF_NAMES: [&str; 5] = ["EZ", "HD", "IN", "AT", "SP"];
pub const REPO: &str = "7aGiven/Phigros_Resource";
/// 官方解锁 / 首次游玩演出 PV 的下载源（与官网资源站同源）
pub const PV_BASE: &str = "https://r2.phibot.dev/pv/video/";
/// 唯一带隐藏 SP 难度的曲目：Message（くるぶっこちゃん）。
pub const SP_SONG_ID: &str = "Message.くるぶっこちゃん";
/// 第九章带「玩家手动选难度」过场的曲目：Desultory Signals
pub const DS_SONG_ID: &str = "DesultorySignals.technoplanet";
/// Desultory Signals 解锁过场需要的全部片段（开场、难度选择冻结画面、EZ/HD/IN/AT 四段难度演出）
pub fn desultory_video_ids() -> [&'static str; 6] {
    [
        "ds-unlock-intro-sound",
        "ds-unlock-difficulties",
        "ds-unlock-ez",
        "ds-unlock-hd",
        "ds-unlock-in",
        "ds-unlock-at",
    ]
}

#[derive(Clone, Debug)]
pub struct PgrSong {
    pub id: String,
    pub name: String,
    pub composer: String,
    pub illustrator: String,
    pub charters: [String; 5],
    pub diffs: [Option<f32>; 5],
}

#[derive(Clone, Debug)]
pub struct PgrKey {
    pub id: String,
    pub name: String,
    pub composer: String,
    pub illustrator: String,
    pub charter: String,
    pub diff: usize,
    pub diff_val: f32,
}

impl PgrKey {
    pub fn diff_name(&self) -> &'static str {
        DIFF_NAMES.get(self.diff).copied().unwrap_or("IN")
    }
    pub fn level(&self) -> String {
        if self.diff_name() == "SP" {
            // 官方隐藏 SP 难度不公布定级/定数，界面显示 SP Lv.?
            "SP Lv.?".to_string()
        } else {
            format!("{} Lv.{}", self.diff_name(), self.diff_val.trunc() as i32)
        }
    }
}

impl PgrSong {
    pub fn key(&self, diff: usize) -> PgrKey {
        PgrKey {
            id: self.id.clone(),
            name: self.name.clone(),
            composer: self.composer.clone(),
            illustrator: self.illustrator.clone(),
            charter: self.charters.get(diff).cloned().unwrap_or_default(),
            diff,
            diff_val: self.diffs.get(diff).and_then(|it| *it).unwrap_or(0.),
        }
    }
}

fn raw_url(branch: &str, path: &str) -> String {
    format!("https://raw.githubusercontent.com/{REPO}/refs/heads/{branch}/{path}")
}

fn proxy_urls(branch: &str, path: &str) -> Vec<String> {
    let raw = raw_url(branch, path);
    // 本机实测：jsDelivr 的 fastly / quantil / originfastly 边缘节点最快（1MB 约 1.7~2.8s），
    // cdn.jsdelivr.net 次之，raw / 加速站基本连不上；排在前面的先跑到谁算谁
    vec![
        format!("https://fastly.jsdelivr.net/gh/{REPO}@{branch}/{path}"),
        format!("https://quantil.jsdelivr.net/gh/{REPO}@{branch}/{path}"),
        format!("https://originfastly.jsdelivr.net/gh/{REPO}@{branch}/{path}"),
        format!("https://cdn.jsdelivr.net/gh/{REPO}@{branch}/{path}"),
        raw.clone(),
        format!("https://ghfast.top/{raw}"),
        format!("https://gh-proxy.com/{raw}"),
        format!("https://ghproxy.net/{raw}"),
    ]
}

/// 全局复用的 HTTP 客户端：连接池 / keep-alive / TLS 会话复用，不再每次请求都重新握手
fn client() -> Result<reqwest::Client> {
    static CLIENT: OnceLock<std::result::Result<reqwest::Client, String>> = OnceLock::new();
    match CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(8))
            .timeout(std::time::Duration::from_secs(90))
            .pool_idle_timeout(std::time::Duration::from_secs(120))
            .user_agent("Phira-Vrenxz")
            .build()
            .map_err(|err| err.to_string())
    }) {
        Ok(c) => Ok(c.clone()),
        Err(err) => Err(anyhow!(err.clone())),
    }
}

fn parse_total_from_content_range(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let s = headers.get(reqwest::header::CONTENT_RANGE)?.to_str().ok()?;
    s.rsplit('/').next()?.trim().parse::<u64>().ok()
}

/// 并发探一下文件总大小（Range 0-0，只读 1 字节）
async fn probe_total_size(client: &reqwest::Client, urls: &[String]) -> Option<u64> {
    use futures_util::stream::{FuturesUnordered, StreamExt};
    let mut set = FuturesUnordered::new();
    for url in urls.iter().take(4) {
        let client = client.clone();
        let url = url.clone();
        set.push(async move {
            let resp = client
                .get(&url)
                .header(reqwest::header::RANGE, "bytes=0-0")
                .timeout(std::time::Duration::from_secs(6))
                .send()
                .await
                .ok()?;
            if resp.status().as_u16() != 206 {
                return None;
            }
            parse_total_from_content_range(resp.headers())
        });
    }
    while let Some(res) = set.next().await {
        if let Some(n) = res {
            return Some(n);
        }
    }
    None
}

async fn fetch_range(client: &reqwest::Client, url: &str, start: u64, end: u64) -> std::result::Result<Vec<u8>, String> {
    let resp = client
        .get(url)
        .header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
        .timeout(std::time::Duration::from_secs(20))
        .send()
        .await
        .map_err(|err| format!("{url}: {err}"))?;
    if resp.status().as_u16() != 206 {
        return Err(format!("{url}: HTTP {}", resp.status()));
    }
    let bytes = resp.bytes().await.map_err(|err| format!("{url}: {err}"))?;
    let want = (end - start + 1) as usize;
    if bytes.len() != want {
        return Err(format!("{url}: 分片长度不对 {}/{}", bytes.len(), want));
    }
    Ok(bytes.to_vec())
}

/// 大文件（音乐 ~2.3MB）分片并行下载：先探总大小，再按 256KB 切块多路并发各拉各的分片，
/// 单连接被限速时整体带宽能翻一倍多（实测 2MB 从 ~4s 降到 ~1.7s）；任何一片失败就退回整文件竞速
async fn fetch_bytes_chunked(branch: &str, path: &str) -> Result<Vec<u8>> {
    const MIN_CHUNKED: u64 = 512 * 1024;
    const CHUNK: u64 = 256 * 1024;
    let client = client()?;
    let urls = proxy_urls(branch, path);
    let Some(total) = probe_total_size(&client, &urls).await else {
        return fetch_bytes(branch, path).await;
    };
    if total < MIN_CHUNKED {
        return fetch_bytes(branch, path).await;
    }
    let mut ranges = Vec::new();
    let mut start = 0u64;
    while start < total {
        let end = (start + CHUNK - 1).min(total - 1);
        ranges.push((start, end));
        start = end + 1;
    }
    let tasks = ranges.iter().map(|&(start, end)| {
        let client = client.clone();
        let urls = urls.clone();
        async move {
            for url in &urls {
                if let Ok(bytes) = fetch_range(&client, url, start, end).await {
                    return Ok::<Vec<u8>, String>(bytes);
                }
            }
            Err(format!("{start}-{end} 所有镜像都失败"))
        }
    });
    let results = futures_util::future::join_all(tasks).await;
    let mut out = Vec::with_capacity(total as usize);
    for res in results {
        match res {
            Ok(bytes) => out.extend_from_slice(&bytes),
            Err(_) => return fetch_bytes(branch, path).await,
        }
    }
    Ok(out)
}

/// 依次尝试 GitHub raw / jsDelivr / 加速镜像：所有镜像同时竞速，谁先成功用谁（被墙/超时的直接丢掉）
pub async fn fetch_bytes(branch: &str, path: &str) -> Result<Vec<u8>> {
    use futures_util::stream::{FuturesUnordered, StreamExt};
    let client = client()?;
    let urls = proxy_urls(branch, path);
    let mut set = FuturesUnordered::new();
    for url in urls {
        let client = client.clone();
        set.push(async move {
            let resp = client.get(&url).send().await.map_err(|err| anyhow!("{url}: {err}"))?;
            if !resp.status().is_success() {
                return Err(anyhow!("{url}: HTTP {}", resp.status()));
            }
            let bytes = resp.bytes().await.map_err(|err| anyhow!("{url}: {err}"))?;
            Ok(bytes.to_vec())
        });
    }
    let mut last_err = None;
    while let Some(res) = set.next().await {
        match res {
            Ok(bytes) => return Ok(bytes),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("fetch failed: {branch}/{path}")))
}

fn cache_dir(kind: &str) -> Option<std::path::PathBuf> {
    let c = crate::dir::cache().ok()?;
    let p = std::path::PathBuf::from(c).join("phigros").join(kind);
    let _ = std::fs::create_dir_all(&p);
    Some(p)
}

fn cache_get(kind: &str, name: &str) -> Option<Vec<u8>> {
    let p = cache_dir(kind)?.join(name);
    let meta = std::fs::metadata(&p).ok()?;
    if meta.len() == 0 {
        return None;
    }
    std::fs::read(p).ok().filter(|b| !b.is_empty())
}

fn cache_put(kind: &str, name: &str, bytes: &[u8]) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let Some(dir) = cache_dir(kind) else { return };
    let tmp = dir.join(format!("{name}.{}.tmp", SEQ.fetch_add(1, Ordering::Relaxed)));
    if std::fs::write(&tmp, bytes).is_ok() {
        if std::fs::rename(&tmp, dir.join(name)).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

type FlightRx = tokio::sync::watch::Receiver<Option<std::result::Result<Vec<u8>, String>>>;

fn flights() -> &'static std::sync::Mutex<HashMap<String, FlightRx>> {
    static FLIGHTS: OnceLock<std::sync::Mutex<HashMap<String, FlightRx>>> = OnceLock::new();
    FLIGHTS.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

/// 取带缓存的资源：同一文件的多处请求（选中曲绘 + 邻近预取 + 下载谱面）合并成一次网络请求，
/// 其余调用方等同一份结果；音乐这种大文件走分片并发
/// `name`：缓存目录里的文件名；`repo_path`：仓库分支里的相对路径
async fn fetch_cached(kind: &str, name: &str, repo_path: &str) -> Result<Vec<u8>> {
    if let Some(bytes) = cache_get(kind, name) {
        return Ok(bytes);
    }
    let key = format!("{kind}/{name}");
    let mut rx = {
        let mut map = flights().lock().unwrap();
        match map.get(&key) {
            Some(rx) => rx.clone(),
            None => {
                let (tx, rx) = tokio::sync::watch::channel::<Option<std::result::Result<Vec<u8>, String>>>(None);
                map.insert(key.clone(), rx.clone());
                let kind = kind.to_string();
                let name = name.to_string();
                let repo_path = repo_path.to_string();
                let key2 = key.clone();
                tokio::spawn(async move {
                    let res = if kind == "music" {
                        fetch_bytes_chunked("music", &repo_path).await
                    } else {
                        fetch_bytes(&kind, &repo_path).await
                    };
                    if let Ok(bytes) = &res {
                        cache_put(&kind, &name, bytes);
                    }
                    flights().lock().unwrap().remove(&key2);
                    let _ = tx.send(Some(res.map_err(|err| format!("{err:#}"))));
                });
                rx
            }
        }
    };
    loop {
        let cur = {
            let borrowed = rx.borrow_and_update();
            borrowed.clone()
        };
        if let Some(res) = cur {
            return res.map_err(|err| anyhow!(err));
        }
        if rx.changed().await.is_err() {
            return Err(anyhow!("请求已取消"));
        }
    }
}

/// 取曲绘（带磁盘缓存 + 同文件请求合并：缓存目录 cache/phigros/illustration）
pub async fn fetch_illustration(song_id: &str) -> Result<Vec<u8>> {
    let name = format!("{song_id}.png");
    fetch_cached("illustration", &name, &name).await
}

/// 取音乐（带磁盘缓存 + 同文件请求合并 + 大文件分片并发；缓存目录 cache/phigros/music）
pub async fn fetch_music(song_id: &str) -> Result<Vec<u8>> {
    let name = format!("{song_id}.ogg");
    fetch_cached("music", &name, &name).await
}

fn chart_cache_name(song_id: &str, diff: usize) -> String {
    format!("{song_id}_{}.json", DIFF_NAMES.get(diff).copied().unwrap_or("IN"))
}

/// 取某个难度的谱面 JSON（带磁盘缓存 + 同文件请求合并：缓存目录 cache/phigros/chart）
pub async fn fetch_chart(song_id: &str, diff: usize) -> Result<Vec<u8>> {
    let diff_name = DIFF_NAMES.get(diff).copied().unwrap_or("IN");
    fetch_cached("chart", &chart_cache_name(song_id, diff), &format!("{song_id}.0/{diff_name}.json")).await
}

fn prefetch_set() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static SET: OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    SET.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

/// 后台预取曲目：曲绘 + 音乐 + 该难度的谱面 JSON（下载谱面要的三样全都提前拉好，
/// 点「开始」时 download_chart 三样全部命中缓存，只剩写盘）。
/// 已缓存或正在下的跳过；同一首重复调用不会重复发请求。
pub fn prefetch(songs: &[(String, usize)]) {
    for (sid, diff) in songs {
        if sid.is_empty() {
            continue;
        }
        let chart_name = chart_cache_name(sid, *diff);
        if cache_get("illustration", &format!("{sid}.png")).is_some()
            && cache_get("music", &format!("{sid}.ogg")).is_some()
            && cache_get("chart", &chart_name).is_some()
        {
            continue;
        }
        let job_key = format!("{sid}|{diff}");
        if !prefetch_set().lock().unwrap().insert(job_key.clone()) {
            continue;
        }
        let sid = sid.clone();
        let diff = *diff;
        tokio::spawn(async move {
            let _ = tokio::join!(fetch_illustration(&sid), fetch_music(&sid), fetch_chart(&sid, diff));
            prefetch_set().lock().unwrap().remove(&job_key);
        });
    }
}

/// Phigros 官谱的官方解锁 / 首次游玩演出 PV 列表（按播放顺序）。
/// 资源不内置进客户端：打开「异象」后由 `prefetch_official_videos` / `ensure_official_videos`
/// 从官网资源站按需下载到 `cache/phigros/video/{id}.mp4`，下载完成后才播放。
pub fn official_video_ids(song_id: &str, diff: usize) -> Vec<&'static str> {
    match song_id {
        "Spasmodic.姜米條颶風元力上人" => vec!["spas-unlock"],
        "Igallta.SeURa" => vec!["iga-loop", "iga-main"],
        "Rrharil.TeamGrimoire" => vec!["time-reverse-video", "rrharil-unlock"],
        "DESTRUCTION321.Normal1zervsBrokenNerdz" => vec!["321-unlock-final-plus"],
        "DistortedFate.Sakuzyo" => vec!["df-touch2-start", "df-unlock"],
        // Desultory Signals 走交互式选难度过场（DsUnlockScene），不在这里自动拼难度
        "DesultorySignals.technoplanet" => Vec::new(),
        "EntrancetotheChaos.打打だいずvssiromaru" => vec!["entrance-to-the-chaos-intro"],
        "ExoplanetaryMirage.かめりあ" => vec!["exoplanetary-mirage-intro"],
        // Message 在官服没有解锁动画，不要借用别的曲目的演出
        "Message.くるぶっこちゃん" => Vec::new(),
        // 《What do you want more than a Happy ending?》的首次游玩演出就是 AfterDeductionVideo
        "WhatdoyouwantmorethanaHappyending.Apo11oHALOprogramft安月名莉子大瀬良あい" => vec!["after-deduction-video"],
        "TrueHomeTrueWorldRework.816ThreeNumbers" => vec!["to-phase2"],
        "Retribution.nmyKryexe" => vec!["qd"],
        _ => Vec::new(),
    }
}

/// 官方资源文件在本地视频目录里的原始文件名（用户本地已有的提取版）
fn local_video_filename(id: &str) -> Option<&'static str> {
    Some(match id {
        "321-unlock-final-plus" => "321_Unlock_Final_Plus.mp4",
        "after-deduction-video" => "AfterDeductionVideo.mp4",
        "df-touch2-start" => "DF_Touch2Start.mp4",
        "df-unlock" => "DF_Unlock.mp4",
        "ds-unlock-at" => "DS_Unlock_AT.mp4",
        "ds-unlock-difficulties" => "DS_Unlock_Difficulties.mp4",
        "ds-unlock-ez" => "DS_Unlock_EZ.mp4",
        "ds-unlock-hd" => "DS_Unlock_HD.mp4",
        "ds-unlock-in" => "DS_Unlock_IN.mp4",
        "ds-unlock-intro-sound" => "DS_Unlock_Intro.mp4",
        "entrance-to-the-chaos-intro" => "Entrance_to_the_Chaos_Intro_D1_Compressed.mp4",
        "exoplanetary-mirage-intro" => "Exoplanetary_Mirage_Intro_D1_Compressed.mp4",
        "iga-loop" => "Iga_Loop.mp4",
        "iga-main" => "Iga_Main.mp4",
        "qd" => "QD.mp4",
        "rrharil-unlock" => "Rrharil_Unlock.mp4",
        "spas-unlock" => "Spas_Unlock.mp4",
        "time-reverse-video" => "TimeReverse_Video.mp4",
        "to-phase2" => "ToPhase2.mp4",
        _ => return None,
    })
}

/// 本地已有演出视频时直接复用，不联网下载。
fn local_video_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    let mut push = |p: std::path::PathBuf| {
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    };
    if let Some(cache) = cache_dir("video") {
        push(cache);
    }
    if let Ok(cwd) = std::env::current_dir() {
        for rel in [
            "Phigros_Videos",
            "videos",
            "assets/Phigros_Videos",
            "assets/videos",
            "data/Phigros_Videos",
            "data/videos",
            "../Phigros_Phi_Autogros/out/Phigros_Videos",
            "../../Phigros_Phi_Autogros/out/Phigros_Videos",
        ] {
            push(cwd.join(rel));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for rel in [
                "Phigros_Videos",
                "videos",
                "assets/Phigros_Videos",
                "assets/videos",
                "../Phigros_Videos",
                "../../out/Phigros_Videos",
            ] {
                push(dir.join(rel));
            }
        }
    }
    if let Some(env_dir) = std::env::var_os("PHIRA_PGR_VIDEO_DIR") {
        push(std::path::PathBuf::from(env_dir));
    }
    // 开发机/本机已有的官方提取目录
    push(std::path::PathBuf::from(r"F:\Phigros_Phi_Autogros\out\Phigros_Videos"));
    dirs
}

fn non_empty_file(p: &std::path::Path) -> bool {
    std::fs::metadata(p).map(|m| m.len() > 0).unwrap_or(false)
}

/// 本地已缓存的官方演出视频路径（缓存 / 本地视频目录 / 旧文件名都算；没有则返回 None）
pub fn official_video_path(id: &str) -> Option<std::path::PathBuf> {
    let name = format!("{id}.mp4");
    for dir in local_video_dirs() {
        let direct = dir.join(&name);
        if non_empty_file(&direct) {
            return Some(direct);
        }
        if let Some(alias) = local_video_filename(id) {
            let p = dir.join(alias);
            if non_empty_file(&p) {
                return Some(p);
            }
        }
        // 本地目录可能再套一层同名文件夹（如 Phigros_Videos/DS_Unlock_AT.mp4 已处理）
    }
    None
}

pub fn official_videos_ready(ids: &[&str]) -> bool {
    ids.iter().all(|id| official_video_path(id).is_some())
}

fn video_flights() -> &'static std::sync::Mutex<HashMap<String, tokio::sync::watch::Receiver<Option<std::result::Result<(), String>>>>> {
    static FLIGHTS: OnceLock<std::sync::Mutex<HashMap<String, tokio::sync::watch::Receiver<Option<std::result::Result<(), String>>>>>> = OnceLock::new();
    FLIGHTS.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

/// 从官网资源站下载单个官方演出视频到缓存（同一文件并发请求合并）
pub async fn fetch_official_video(id: &str) -> Result<std::path::PathBuf> {
    if let Some(path) = official_video_path(id) {
        return Ok(path);
    }
    let key = id.to_string();
    let mut rx = {
        let mut map = video_flights().lock().unwrap();
        match map.get(&key) {
            Some(rx) => rx.clone(),
            None => {
                let (tx, rx) = tokio::sync::watch::channel::<Option<std::result::Result<(), String>>>(None);
                map.insert(key.clone(), rx.clone());
                let id2 = id.to_string();
                let key2 = key.clone();
                tokio::spawn(async move {
                    let res = download_official_video(&id2).await.map_err(|err| format!("{err:#}"));
                    video_flights().lock().unwrap().remove(&key2);
                    let _ = tx.send(Some(res));
                });
                rx
            }
        }
    };
    loop {
        let cur = {
            let borrowed = rx.borrow_and_update();
            borrowed.clone()
        };
        if let Some(res) = cur {
            res.map_err(|err| anyhow!(err))?;
            return official_video_path(id).ok_or_else(|| anyhow!("官方演出视频缓存写入失败：{id}"));
        }
        if rx.changed().await.is_err() {
            return Err(anyhow!("官方演出视频下载已取消：{id}"));
        }
    }
}

async fn download_official_video(id: &str) -> Result<()> {
    use std::io::Write;
    let client = client()?;
    let url = format!("{PV_BASE}{id}.mp4");
    let mut resp = client
        .get(&url)
        .timeout(std::time::Duration::from_secs(1800))
        .send()
        .await
        .with_context(|| format!("请求官方演出资源失败：{url}"))?;
    if !resp.status().is_success() {
        return Err(anyhow!("官方演出资源返回 HTTP {}：{url}", resp.status()));
    }
    let dir = cache_dir("video").ok_or_else(|| anyhow!("无法创建演出视频缓存目录"))?;
    let name = format!("{id}.mp4");
    let tmp = dir.join(format!("{name}.tmp"));
    let mut file = std::fs::File::create(&tmp)?;
    while let Some(chunk) = resp.chunk().await? {
        file.write_all(&chunk)?;
    }
    file.flush()?;
    drop(file);
    let final_path = dir.join(&name);
    if final_path.exists() {
        let _ = std::fs::remove_file(&final_path);
    }
    std::fs::rename(&tmp, &final_path)?;
    Ok(())
}

/// 开始下载一组官方演出视频（已缓存 / 正在下载的跳过，不阻塞界面）
pub fn prefetch_official_videos(ids: &[&str]) {
    if std::env::var_os("PHIRA_RENDER_MODE").is_some() {
        return;
    }
    for id in ids {
        if official_video_path(id).is_some() {
            continue;
        }
        let id = id.to_string();
        let key = format!("video/{id}");
        if !prefetch_set().lock().unwrap().insert(key.clone()) {
            continue;
        }
        tokio::spawn(async move {
            let _ = fetch_official_video(&id).await;
            prefetch_set().lock().unwrap().remove(&key);
        });
    }
}

/// 等待一组官方演出视频全部下载完成（点「开始」时资源还没下完就走这里）
pub async fn ensure_official_videos(ids: &[String]) -> Result<()> {
    for id in ids {
        fetch_official_video(id).await?;
    }
    Ok(())
}

/// 应用启动后后台预热 Phigros 曲目表，进栏时不用再等网络
pub fn warmup() {
    // 离线渲染进程没有 tokio runtime，且谱面库预览用不到 Phigros 在线曲目表
    if std::env::var_os("PHIRA_RENDER_MODE").is_some() {
        return;
    }
    tokio::spawn(async {
        let _ = fetch_songs(false).await;
    });
}

fn parse_f32(s: &str) -> Option<f32> {
    let s = s.trim();
    if s.is_empty() {
        None
    } else {
        s.parse().ok()
    }
}

/// 给定难度槽位，返回该曲目实际可用的难度：有该难度用它，没有就退到已有最高难度（如没有 AT 的曲目退到 IN）
pub fn effective_diff(diffs: &[Option<f32>; 5], want: usize) -> usize {
    if want < 5 && diffs[want].is_some() {
        want
    } else {
        (0..4).rev().find(|&i| diffs[i].is_some()).unwrap_or(0)
    }
}

pub fn parse_songs(info: &[u8], difficulty: &[u8]) -> Result<Vec<PgrSong>> {
    let info = String::from_utf8_lossy(info).replace('\u{feff}', "");
    let difficulty = String::from_utf8_lossy(difficulty).replace('\u{feff}', "");
    let mut diff_map: HashMap<String, [Option<f32>; 5]> = HashMap::new();
    for line in difficulty.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        let id = cols.first().copied().unwrap_or_default().trim().to_string();
        if id.is_empty() {
            continue;
        }
        let mut d = [None; 5];
        for i in 0..4 {
            d[i] = cols.get(i + 1).and_then(|it| parse_f32(it));
        }
        diff_map.insert(id, d);
    }
    let mut songs = Vec::new();
    for line in info.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 4 {
            continue;
        }
        let id = cols[0].trim().to_string();
        let mut diffs = diff_map.get(&id).copied().unwrap_or([None; 5]);
        if id == SP_SONG_ID {
            // Message 的隐藏 SP 谱面（chart 分支：{id}.0/SP.json）；定数不公开
            diffs[4] = Some(0.0);
        }
        if diffs.iter().all(|it| it.is_none()) {
            continue;
        }
        let charter = |i: usize| cols.get(i).map(|it| it.trim().to_string()).unwrap_or_default();
        let at_charter = charter(7);
        songs.push(PgrSong {
            id,
            name: cols[1].trim().to_string(),
            composer: cols[2].trim().to_string(),
            illustrator: cols[3].trim().to_string(),
            charters: [charter(4), charter(5), charter(6), at_charter.clone(), at_charter],
            diffs,
        });
    }
    if songs.is_empty() {
        return Err(anyhow!("Phigros 曲目列表为空"));
    }
    Ok(songs)
}

static SONG_CACHE: OnceLock<RwLock<Option<Vec<PgrSong>>>> = OnceLock::new();
static REGISTRY: OnceLock<RwLock<HashMap<i32, PgrKey>>> = OnceLock::new();

fn song_cache() -> &'static RwLock<Option<Vec<PgrSong>>> {
    SONG_CACHE.get_or_init(|| RwLock::new(None))
}
fn registry() -> &'static RwLock<HashMap<i32, PgrKey>> {
    REGISTRY.get_or_init(|| RwLock::new(HashMap::new()))
}

pub fn cached_songs() -> Option<Vec<PgrSong>> {
    song_cache().read().unwrap().clone()
}

/// 取曲目列表：有缓存直接返回；`force` 则忽略缓存重新拉取
/// 另有一份 24 小时有效的磁盘缓存（cache/phigros/meta），重启后不用再等网络就能进列表
pub async fn fetch_songs(force: bool) -> Result<Vec<PgrSong>> {
    if !force {
        if let Some(songs) = cached_songs() {
            return Ok(songs);
        }
        if let Some(dir) = cache_dir("meta") {
            let ip = dir.join("info.tsv");
            let dp = dir.join("difficulty.tsv");
            let fresh = |p: &Path| {
                std::fs::metadata(p)
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|d| d.as_secs() < 24 * 3600)
            };
            if fresh(&ip) && fresh(&dp) {
                if let (Ok(info), Ok(diff)) = (std::fs::read(&ip), std::fs::read(&dp)) {
                    if let Ok(songs) = parse_songs(&info, &diff) {
                        *song_cache().write().unwrap() = Some(songs.clone());
                        register(&songs);
                        return Ok(songs);
                    }
                }
            }
        }
    }
    let (info, difficulty) = tokio::join!(fetch_bytes("info", "info.tsv"), fetch_bytes("info", "difficulty.tsv"));
    let info = info.context("拉取 Phigros info.tsv 失败")?;
    let difficulty = difficulty.unwrap_or_default();
    let songs = parse_songs(&info, &difficulty)?;
    if let Some(dir) = cache_dir("meta") {
        let _ = std::fs::write(dir.join("info.tsv"), &info);
        let _ = std::fs::write(dir.join("difficulty.tsv"), &difficulty);
    }
    *song_cache().write().unwrap() = Some(songs.clone());
    register(&songs);
    Ok(songs)
}

fn fnv1a(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

fn nid_of(song_id: &str, diff: usize) -> i32 {
    let h = fnv1a(&format!("{song_id}|{}", DIFF_NAMES.get(diff).copied().unwrap_or("IN")));
    ((h & 0x7fff_ffff) as i32).max(1)
}

/// 把曲目列表登记到「数字 id → 谱面信息」表（下载 / 曲绘 / 试听都靠它反查曲目 id 与难度）
pub fn register(songs: &[PgrSong]) {
    let mut reg = registry().write().unwrap();
    for song in songs {
        for diff in 0..5 {
            if song.diffs[diff].is_none() {
                continue;
            }
            let mut nid = nid_of(&song.id, diff);
            while let Some(existing) = reg.get(&nid) {
                if existing.id == song.id && existing.diff == diff {
                    break;
                }
                nid = nid.wrapping_add(1).max(1);
            }
            reg.insert(nid, song.key(diff));
        }
    }
}

pub fn lookup(nid: i32) -> Option<PgrKey> {
    registry().read().unwrap().get(&nid).cloned()
}

/// 该曲目当前是否登记了隐藏 SP 难度。
pub fn has_sp(song_id: &str) -> bool {
    registry().read().unwrap().contains_key(&nid_of(song_id, 4))
}

pub fn num_id(song_id: &str, diff: usize) -> i32 {
    nid_of(song_id, diff)
}

/// 已下载谱面在 charts/ 下的相对路径
pub fn local_path(nid: i32) -> String {
    format!("download/pgr_{nid}")
}

pub fn music_url(song_id: &str) -> String {
    raw_url("music", &format!("{song_id}.ogg"))
}

pub fn illustration_url(song_id: &str) -> String {
    raw_url("illustration", &format!("{song_id}.png"))
}

/// 把某个谱面下载进 `dir`：chart.json（Phigros 格式）+ music.ogg + background.png + info.yml
/// 谱面 / 音乐 / 曲绘三路并发拉取；音乐与曲绘走磁盘缓存（预览试听过、看过曲绘的直接命中缓存）
pub async fn download_chart(nid: i32, dir: &Path) -> Result<PgrKey> {
    let key = lookup(nid).ok_or_else(|| anyhow!("Phigros 谱面未在列表中登记：{nid}"))?;
    let diff_name = key.diff_name();
    let (chart, music, illustration) = tokio::join!(
        fetch_chart(&key.id, key.diff),
        fetch_music(&key.id),
        fetch_illustration(&key.id),
    );
    let chart = chart.with_context(|| format!("下载谱面失败：{} {diff_name}", key.name))?;
    let music = music.with_context(|| format!("下载音乐失败：{}", key.name))?;
    let illustration = illustration.ok();

    tokio::fs::create_dir_all(dir).await?;
    tokio::fs::write(dir.join("chart.json"), &chart).await?;
    tokio::fs::write(dir.join("music.ogg"), &music).await?;
    let illu_path = dir.join("background.png");
    match illustration {
        Some(bytes) if !bytes.is_empty() => tokio::fs::write(&illu_path, &bytes).await?,
        _ => {
            // 个别曲目没有曲绘：给一张纯黑 16:9 占位
            let img = image::RgbaImage::from_pixel(640, 360, image::Rgba([16, 16, 20, 255]));
            img.save_with_format(&illu_path, image::ImageFormat::Png)?;
        }
    }
    let info = ChartInfo {
        name: key.name.clone(),
        difficulty: key.diff_val,
        level: key.level(),
        charter: key.charter.clone(),
        composer: key.composer.clone(),
        illustrator: key.illustrator.clone(),
        chart: "chart.json".to_string(),
        format: Some(ChartFormat::Pgr),
        music: "music.ogg".to_string(),
        illustration: "background.png".to_string(),
        ..Default::default()
    };
    let file = std::fs::File::create(dir.join("info.yml"))?;
    serde_yaml::to_writer(file, &info)?;
    Ok(key)
}
#[cfg(test)]
mod tests {
    use super::*;

    /// 联网冒烟测试：拉取曲目表并按数字 id 反查，覆盖 info / difficulty 两个分支的解析
    #[test]
    fn fetch_songs_and_lookup() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let songs = fetch_songs(true).await.expect("fetch songs");
            println!("songs = {}", songs.len());
            assert!(songs.len() > 300);
            let first = songs.iter().find(|s| s.diffs[2].is_some()).unwrap();
            let nid = num_id(&first.id, 2);
            let key = lookup(nid).expect("lookup registered chart");
            assert_eq!(key.id, first.id);
            assert_eq!(key.diff_name(), "IN");
            println!("sample: {} {} {} ({})", key.id, key.name, key.level(), key.charter);
        });
    }

    /// 联网冒烟测试：完整下载一首到临时目录，验证 4 个文件与 info.yml 可反序列化
    #[test]
    fn download_one_small_chart() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let songs = fetch_songs(true).await.expect("fetch songs");
            let first = songs.iter().find(|s| s.diffs[0].is_some()).unwrap();
            let nid = num_id(&first.id, 0);
            let dir = std::env::temp_dir().join("phira_pgr_smoke");
            let _ = std::fs::remove_dir_all(&dir);
            let key = download_chart(nid, &dir).await.expect("download chart");
            println!("downloaded {} {} -> {:?}", key.name, key.diff_name(), dir);
            for f in ["chart.json", "music.ogg", "background.png", "info.yml"] {
                let meta = std::fs::metadata(dir.join(f)).expect(f);
                println!("  {f}: {} bytes", meta.len());
                assert!(meta.len() > 100, "{f} too small");
            }
            let info: prpr::info::ChartInfo = serde_yaml::from_reader(std::fs::File::open(dir.join("info.yml")).unwrap()).unwrap();
            assert_eq!(info.format, Some(ChartFormat::Pgr));
            assert_eq!(info.name, key.name);
            println!("  info.yml: {} / {} / {}", info.name, info.level, info.difficulty);
        });
    }
}
