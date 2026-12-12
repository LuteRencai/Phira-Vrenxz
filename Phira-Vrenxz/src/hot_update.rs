//! PV 服热更新
//!
//! 流程：
//!   1. 启动时请求 `GET {UPLOAD_BASE}/check-update?version=<当前版本>&platform=<平台>`
//!      服务端比较版本，有新版本回 `{version,date,description,url,sha256,size}`，否则回 `null`。
//!   2. 玩家点「更新」后下载更新包（整包或只含改动文件的增量包，布局与安装目录一致），
//!      校验 sha256 后落盘。
//!   3. Windows：先解压到安装目录下的 `pv_update_tmp/`，再写一个批处理等本进程退出，
//!      xcopy 覆盖安装目录并重新拉起 exe，然后本进程退出 —— 玩家只看到游戏重启一次。
//!   4. Android / iOS：系统不允许应用自替换自身，退化为打开浏览器下载安装包。
//!
//! 说明：增量包和整包走同一条代码路径，无非是包里文件多少的区别。

use crate::client::{recv_raw, Client};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use tracing::{info, warn};

/// 当前平台标识，与 PV 服 `client/version.json` 里的 platforms 键对应
pub const PLATFORM: &str = if cfg!(target_os = "windows") {
    "win64"
} else if cfg!(target_os = "android") {
    "android"
} else if cfg!(target_os = "ios") {
    "ios"
} else {
    "win64"
};

#[derive(Debug, Clone, Deserialize)]
pub struct Version {
    pub version: semver::Version,
    pub date: chrono::NaiveDate,
    pub description: String,
    pub url: String,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub size: Option<u64>,
}

thread_local! {
    /// 玩家点了「更新」后，这里放一份待处理请求，由 HomePage::update 拾起来起异步任务。
    static PENDING: RefCell<Option<(String, Option<String>)>> = const { RefCell::new(None) };
}

/// 登记一次更新请求（由对话框回调调用，不能在那里面跑异步）
pub fn request(url: String, sha256: Option<String>) {
    PENDING.with(|it| *it.borrow_mut() = Some((url, sha256)));
}

pub fn take_pending() -> Option<(String, Option<String>)> {
    PENDING.with(|it| it.borrow_mut().take())
}

/// 下载更新包并校验 sha256
pub async fn download(url: &str, sha256: Option<&str>) -> Result<Vec<u8>> {
    info!("开始下载更新包 {url}");
    let resp = recv_raw(Client::get_to(url, ""))
        .await
        .context("下载更新包失败")?;
    let bytes = resp.bytes().await.context("读取更新包失败")?.to_vec();
    if let Some(want) = sha256 {
        let got = format!("{:x}", Sha256::digest(&bytes));
        if !got.eq_ignore_ascii_case(want) {
            bail!("更新包校验失败（期望 {want}，实际 {got}），已丢弃");
        }
    }
    info!("更新包下载完成，{} 字节", bytes.len());
    Ok(bytes)
}

/// 下载 + 校验 + 应用。Windows 上成功时本函数不会返回（进程直接退出重启）。
pub async fn download_and_apply(url: &str, sha256: Option<&str>) -> Result<()> {
    let bytes = download(url, sha256).await?;
    #[cfg(windows)]
    {
        apply_windows(&bytes)?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = bytes;
        // 移动端不能自替换，交给浏览器/系统安装器
        let _ = prpr::ext::open_url(url);
        Ok(())
    }
}

#[cfg(windows)]
fn apply_windows(bytes: &[u8]) -> Result<()> {
    let exe = std::env::current_exe().context("无法定位当前程序路径")?;
    let dir = exe.parent().context("无法定位安装目录")?.to_path_buf();
    let pid = std::process::id();

    let tmp = dir.join("pv_update_tmp");
    if tmp.exists() {
        std::fs::remove_dir_all(&tmp).ok();
    }
    std::fs::create_dir_all(&tmp).context("无法创建更新临时目录")?;

    // 解压：包内布局与安装目录一致（exe / steam_api64.dll / assets/**）
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).context("更新包不是有效的 zip")?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let Some(rel) = entry.enclosed_name() else {
            warn!("更新包里跳过一个可疑路径条目");
            continue;
        };
        let out = tmp.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out).ok();
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let mut f = std::fs::File::create(&out)
            .with_context(|| format!("无法写入 {}", out.display()))?;
        std::io::copy(&mut entry, &mut f)?;
    }

    let exe_name = exe
        .file_name()
        .map(|it| it.to_string_lossy().into_owned())
        .context("无法取得程序文件名")?;
    let bat = dir.join("pv_update.bat");
    // 等本进程退出 → 覆盖文件 → 删临时目录 → 重新启动 → 删自己
    let script = format!(
        "@echo off\r\n\
         chcp 65001 >nul\r\n\
         cd /d \"%~dp0\"\r\n\
         :wait\r\n\
         tasklist /FI \"PID eq {pid}\" 2>nul | find \"{pid}\" >nul && (\r\n\
         \x20 timeout /t 1 /nobreak >nul\r\n\
         \x20 goto wait\r\n\
         )\r\n\
         xcopy /E /Y /I \"%~dp0pv_update_tmp\\*\" \"%~dp0\" >nul\r\n\
         rmdir /S /Q \"%~dp0pv_update_tmp\"\r\n\
         start \"\" \"%~dp0{exe_name}\"\r\n\
         del \"%~f0\"\r\n",
        pid = pid,
        exe_name = exe_name
    );
    std::fs::write(&bat, script).context("无法写入更新脚本")?;

    info!("更新包已解压到 {}，准备重启应用", tmp.display());
    std::process::Command::new("cmd")
        .args([
            "/C",
            "start",
            "",
            "/MIN",
            bat.to_string_lossy().as_ref(),
        ])
        .current_dir(&dir)
        .spawn()
        .context("无法启动更新脚本")?;

    // 先把玩家数据落盘，再退出，避免更新丢档
    if let Err(err) = crate::save_data() {
        warn!("退出前保存数据失败: {err:?}");
    }
    std::process::exit(0);
}
