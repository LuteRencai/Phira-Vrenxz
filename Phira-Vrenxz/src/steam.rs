//! Steam（Steamworks）接入。
//!
//! 只在 Windows 桌面端 + 打开 `steam` feature 时真正初始化 SteamAPI；
//! 其它平台（安卓 / iOS / 鸿蒙）或者没开该 feature 时，下面所有函数都是空操作，
//! 所以不会影响移动端构建，也不会因为本机没装 Steam 就崩。
//!
//! AppID 解析顺序：
//! 1. 环境变量 `PHIRA_STEAM_APP_ID`
//! 2. 环境变量 `SteamAppId`（从 Steam 客户端启动时由 Steam 注入）
//! 3. exe 同目录 / 当前目录下的 `steam_appid.txt`
//! 4. 兜底 480（Valve 的 Spacewar，仅供开发期测试 overlay 与接口是否通）
//!
//! 正式上架时把 `steam_appid.txt` 里的数字换成自己在 Steamworks 拿到的 AppID，
//! 或者直接在 Steam 客户端里以该 App 启动即可。

#[cfg(all(target_os = "windows", feature = "steam"))]
mod platform {
    use once_cell::sync::OnceCell;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    use steamworks::Client;
    use tracing::{debug, info, warn};

    /// 开发期兜底 AppID（Spacewar）
    const DEV_APP_ID: u32 = 480;

    /// 统计项名（需要在 Steamworks 后台“统计与成就”里按同名创建）
    pub const STAT_PLAYS: &str = "stat_plays_total";
    pub const STAT_FULL_COMBOS: &str = "stat_full_combos";
    pub const STAT_ALL_PERFECT: &str = "stat_all_perfect";
    pub const STAT_BEST_SCORE: &str = "stat_best_score";
    pub const STAT_BEST_ACCURACY: &str = "stat_best_accuracy";

    /// 成就 API 名（同样需要在后台按同名创建）
    pub const ACH_FIRST_CLEAR: &str = "ACH_FIRST_CLEAR";
    pub const ACH_FULL_COMBO: &str = "ACH_FULL_COMBO";
    pub const ACH_ALL_PERFECT: &str = "ACH_ALL_PERFECT";
    pub const ACH_TEN_PLAYS: &str = "ACH_TEN_PLAYS";
    pub const ACH_HUNDRED_PLAYS: &str = "ACH_HUNDRED_PLAYS";

    static CLIENT: OnceCell<Client> = OnceCell::new();
    static TRIED: AtomicBool = AtomicBool::new(false);

    fn read_appid_file() -> Option<u32> {
        let mut candidates = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("steam_appid.txt"));
            }
        }
        candidates.push(std::path::PathBuf::from("steam_appid.txt"));
        for path in candidates {
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Ok(id) = text.trim().parse::<u32>() {
                    return Some(id);
                }
            }
        }
        None
    }

    fn write_appid_file(app_id: u32) {
        if read_appid_file().is_none() {
            if let Ok(exe) = std::env::current_exe() {
                if let Some(dir) = exe.parent() {
                    let _ = std::fs::write(dir.join("steam_appid.txt"), app_id.to_string());
                }
            }
        }
    }

    fn resolve_app_id() -> u32 {
        for key in ["PHIRA_STEAM_APP_ID", "SteamAppId"] {
            if let Ok(v) = std::env::var(key) {
                if let Ok(id) = v.trim().parse::<u32>() {
                    return id;
                }
            }
        }
        read_appid_file().unwrap_or(DEV_APP_ID)
    }

    pub fn init() {
        if TRIED.swap(true, Ordering::SeqCst) {
            return;
        }
        let app_id = resolve_app_id();
        let client = match Client::init_app(app_id) {
            Ok(client) => client,
            Err(err) => {
                warn!(?err, app_id, "Steam 初始化失败，按无 Steam 模式继续运行");
                return;
            }
        };
        write_appid_file(app_id);
        info!(app_id, "Steam 初始化成功");

        // 回调泵：Steam 的成就/统计/overlay 事件都要靠它驱动
        let pump = client.clone();
        let _ = std::thread::Builder::new()
            .name("steam-callbacks".into())
            .spawn(move || loop {
                pump.run_callbacks();
                std::thread::sleep(Duration::from_millis(120));
            });

        let _ = client
            .friends()
            .set_rich_presence("steam_display", Some("#Status_MainMenu"));
        let _ = CLIENT.set(client);
    }

    pub fn available() -> bool {
        CLIENT.get().is_some()
    }

    pub fn steam_name() -> Option<String> {
        CLIENT.get().map(|c| c.friends().name())
    }

    /// 设置富状态：需要 Steamworks 后台配一条 `#Status_Playing` 的本地化文本，
    /// 文本里引用 `{#chart}` 就会显示成“正在游玩 xxx”。
    pub fn set_playing(chart: &str) {
        let Some(client) = CLIENT.get() else { return };
        let friends = client.friends();
        let _ = friends.set_rich_presence("steam_display", Some("#Status_Playing"));
        let _ = friends.set_rich_presence("chart", Some(chart));
    }

    pub fn clear_playing() {
        let Some(client) = CLIENT.get() else { return };
        let friends = client.friends();
        let _ = friends.set_rich_presence("steam_display", Some("#Status_MainMenu"));
        let _ = friends.set_rich_presence("chart", None);
    }

    /// 打开 Steam overlay（默认 Shift+Tab 也能开，这里是代码入口）
    pub fn open_overlay() {
        if let Some(client) = CLIENT.get() {
            client.friends().activate_game_overlay("achievements");
        }
    }

    pub fn unlock(api_name: &str) {
        let Some(client) = CLIENT.get() else { return };
        let stats = client.user_stats();
        if let Err(err) = stats.achievement(api_name).set() {
            debug!(?err, api_name, "解锁成就失败");
            return;
        }
        if let Err(err) = stats.store_stats() {
            debug!(?err, api_name, "提交成就失败");
        } else {
            info!(api_name, "Steam 成就已解锁");
        }
    }

    fn add_stat_i32(name: &str, delta: i32) -> i32 {
        let Some(client) = CLIENT.get() else { return 0 };
        let stats = client.user_stats();
        let now = stats.get_stat_i32(name).unwrap_or(0) + delta;
        let _ = stats.set_stat_i32(name, now);
        now
    }

    /// 一局结束（含失败/退出）时上报：局数、最好成绩、全连/全完美成就
    pub fn on_song_result(score: u32, accuracy: f32, full_combo: bool, chart: &str) {
        let Some(client) = CLIENT.get() else { return };
        let stats = client.user_stats();

        let plays = stats.get_stat_i32(STAT_PLAYS).unwrap_or(0) + 1;
        let _ = stats.set_stat_i32(STAT_PLAYS, plays);
        let best_score = stats.get_stat_i32(STAT_BEST_SCORE).unwrap_or(0);
        if score as i32 > best_score {
            let _ = stats.set_stat_i32(STAT_BEST_SCORE, score as i32);
        }
        let best_acc = stats.get_stat_f32(STAT_BEST_ACCURACY).unwrap_or(0.);
        if accuracy > best_acc {
            let _ = stats.set_stat_f32(STAT_BEST_ACCURACY, accuracy);
        }

        let mut unlock_list: Vec<&str> = vec![ACH_FIRST_CLEAR];
        if full_combo {
            add_stat_i32(STAT_FULL_COMBOS, 1);
            unlock_list.push(ACH_FULL_COMBO);
        }
        if accuracy >= 0.9999 {
            add_stat_i32(STAT_ALL_PERFECT, 1);
            unlock_list.push(ACH_ALL_PERFECT);
        }
        if plays >= 10 {
            unlock_list.push(ACH_TEN_PLAYS);
        }
        if plays >= 100 {
            unlock_list.push(ACH_HUNDRED_PLAYS);
        }

        for name in unlock_list {
            let _ = stats.achievement(name).set();
        }
        if let Err(err) = stats.store_stats() {
            debug!(?err, "提交 Steam 统计失败");
        }
        clear_playing();
        info!(chart, score, accuracy, full_combo, "Steam 上报完成");
    }

    pub fn shutdown() {
        // steamworks 0.12 不暴露 SteamAPI_Shutdown，进程退出时由 Steam 侧回收即可
    }
}

#[cfg(not(all(target_os = "windows", feature = "steam")))]
mod platform {
    pub fn init() {}
    pub fn available() -> bool {
        false
    }
    pub fn steam_name() -> Option<String> {
        None
    }
    pub fn set_playing(_chart: &str) {}
    pub fn clear_playing() {}
    pub fn open_overlay() {}
    pub fn unlock(_api_name: &str) {}
    pub fn on_song_result(_score: u32, _accuracy: f32, _full_combo: bool, _chart: &str) {}
    pub fn shutdown() {}
}

pub use platform::*;
