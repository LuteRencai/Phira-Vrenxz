//! 机器码（设备 ID）上报与封禁检查。
//!
//! 流程：
//! 1. 客户端启动时生成机器码（Windows 用注册表 MachineGuid，iOS 用 identifierForVendor，
//!    其余平台用应用私有目录里的持久 UUID），SHA-256 后取 32 位十六进制；
//! 2. 启动后向封禁服务器 `POST /device/report` 上报，服务器保存并返回是否被封禁；
//! 3. 游玩中每 `HEARTBEAT_SECS` 秒复查一次，一旦被封禁就通知主循环跳回开屏页。
//!
//! 服务器不可达时放行（离线可玩），避免服务器宕机把所有人锁在开屏页。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use arc_swap::ArcSwap;
use once_cell::sync::Lazy;
use serde_json::json;
use sha2::{Digest, Sha256};

/// 服务器地址：默认与成绩上传共用同一个本地穿透服务器（`score_upload::UPLOAD_BASE`），
/// 改服务器地址只需要改一处；留空字符串 = 关闭本功能。
pub const BAN_SERVER: &str = crate::score_upload::UPLOAD_BASE;

/// 实际使用的服务器地址：允许用环境变量 `PHIRA_BAN_SERVER` 临时覆盖（本机联调用）。
pub(crate) fn server_base() -> String {
    std::env::var("PHIRA_BAN_SERVER")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| BAN_SERVER.to_owned())
}

/// 游玩中复查间隔（秒）
const HEARTBEAT_SECS: u64 = 15;

/// 单次请求超时（秒）
const REQUEST_TIMEOUT_SECS: u64 = 6;

#[derive(Clone, Default)]
pub struct BanState {
    /// 是否已经拿到服务器结果（成功或失败都算）
    pub checked: bool,
    pub banned: bool,
    pub permanent: bool,
    pub until: i64,
    pub reason: String,
    /// 封禁来源："device" 机器码 / "ip" 网络出口 / "" 正常
    pub scope: String,
    /// 服务器不可达
    pub offline: bool,
    /// 服务器封禁状态版本（服务器每次封禁 / 解封 / 到期自动解除都会推大）。
    /// 变大了才说明管理员动过状态，本地作弊锁 `LOCAL_FORCE` 才允许被解除。
    pub state_at: i64,
}

pub static BAN_STATE: Lazy<ArcSwap<BanState>> = Lazy::new(|| ArcSwap::from_pointee(BanState::default()));

/// 本地作弊判定造成的封禁。这份封禁不接受服务器的「未封禁」响应覆盖，
/// 除非服务器状态版本（`state_at`）变新 —— 也就是管理员在后台动过这台机器
/// （解封 / 重新封禁）。这样后台解封能落到客户端，作弊机器也不会因为
/// 服务器没收到上报就自动放行。
static LOCAL_FORCE: AtomicBool = AtomicBool::new(false);

/// 主循环用的「需要强制回开屏」标志
static IN_SPLASH: AtomicBool = AtomicBool::new(true);
static MACHINE: OnceLock<String> = OnceLock::new();

// ---------------------------------------------------------------------------
// 机器码
// ---------------------------------------------------------------------------
pub fn machine_code() -> &'static str {
    MACHINE.get_or_init(|| {
        let raw = raw_machine_id();
        let mut h = Sha256::new();
        h.update(b"PhiraVrenxz|");
        h.update(raw.as_bytes());
        hex::encode(&h.finalize()[..16])
    })
}

fn raw_machine_id() -> String {
    #[cfg(windows)]
    {
        if let Some(guid) = windows_machine_guid() {
            return format!("win:{guid}");
        }
    }
    #[cfg(target_os = "ios")]
    {
        if let Some(id) = ios_vendor_id() {
            return format!("ios:{id}");
        }
    }
    format!("uuid:{}", persisted_uuid())
}

/// 应用私有目录里的持久 UUID：Android / 其他平台用它当设备 ID（卸载或清数据才会变）
fn persisted_uuid() -> String {
    let root = crate::dir::root().unwrap_or_else(|_| "data".to_owned());
    let path = format!("{root}/device_id");
    if let Ok(s) = std::fs::read_to_string(&path) {
        let s = s.trim().to_owned();
        if s.len() >= 16 {
            return s;
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    let _ = std::fs::write(&path, &id);
    id
}

#[cfg(windows)]
fn windows_machine_guid() -> Option<String> {
    use std::ffi::c_void;
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};

    let wide = |s: &str| -> Vec<u16> {
        let mut v: Vec<u16> = s.encode_utf16().collect();
        v.push(0);
        v
    };
    let sub = wide("SOFTWARE\\Microsoft\\Cryptography");
    let name = wide("MachineGuid");
    let mut buf = [0u16; 256];
    let mut size = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            sub.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut c_void,
            &mut size,
        )
    };
    if rc != 0 || size < 4 {
        return None;
    }
    let chars = (size as usize / 2).saturating_sub(1);
    let s = String::from_utf16_lossy(&buf[..chars]).trim().to_owned();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

#[cfg(target_os = "ios")]
fn ios_vendor_id() -> Option<String> {
    use objc2::MainThreadMarker;
    use objc2_ui_kit::UIDevice;
    unsafe {
        // UIDevice 的 currentDevice / identifierForVendor 是线程安全的（Apple 文档），
        // 这里只在冷启动取一次设备码，不碰任何 UI 对象，所以不强制要求主线程标记。
        let mtm = MainThreadMarker::new_unchecked();
        let device = UIDevice::currentDevice(mtm);
        let id = device.identifierForVendor()?;
        Some(id.UUIDString().to_string())
    }
}

// ---------------------------------------------------------------------------
// 状态查询
// ---------------------------------------------------------------------------
pub fn is_banned() -> bool {
    BAN_STATE.load().banned
}

/// 开屏页是否应该阻止进入主页（还在等服务器结果，或已被封禁）
pub fn should_block_entry() -> bool {
    let st = BAN_STATE.load();
    st.banned || !st.checked
}

pub fn set_in_splash(v: bool) {
    IN_SPLASH.store(v, Ordering::Relaxed);
}

pub fn in_splash() -> bool {
    IN_SPLASH.load(Ordering::Relaxed)
}

/// 取出「需要强制回开屏」标志（取一次就清空）
pub fn take_kick() -> bool {
    is_banned() && !in_splash()
}

fn current_player_name() -> String {
    crate::get_data()
        .me
        .as_ref()
        .map(|u| u.name.clone())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// 本地缓存：服务器关着 / 断网时也要记住封禁状态，不能直接放行
// ---------------------------------------------------------------------------
#[derive(serde::Serialize, serde::Deserialize)]
struct BanCache {
    machine: String,
    banned: bool,
    permanent: bool,
    until: i64,
    reason: String,
    /// 旧缓存没有这个字段，默认按设备封禁处理
    #[serde(default)]
    scope: String,
    /// 上次拿到的服务器状态版本；解封判断靠它
    #[serde(default)]
    state_at: i64,
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn cache_path() -> Option<std::path::PathBuf> {
    crate::dir::root()
        .ok()
        .map(|root| std::path::PathBuf::from(format!("{root}/ban_state.json")))
}

fn save_cache(st: &BanState) {
    let Some(path) = cache_path() else { return };
    let cache = BanCache {
        machine: machine_code().to_owned(),
        banned: st.banned,
        permanent: st.permanent,
        until: st.until,
        reason: st.reason.clone(),
        scope: st.scope.clone(),
        state_at: st.state_at,
    };
    match serde_json::to_string(&cache) {
        Ok(body) => {
            if let Err(err) = std::fs::write(&path, body) {
                tracing::debug!("save ban cache failed: {err:?}");
            }
        }
        Err(err) => tracing::debug!("serialize ban cache failed: {err:?}"),
    }
}

/// 读回上次的封禁状态；换过机器（机器码不同）或封禁已过期的都当未封禁。
fn load_cache() -> BanState {
    let mut st = BanState::default();
    let Some(path) = cache_path() else { return st };
    let Ok(body) = std::fs::read_to_string(&path) else { return st };
    let Ok(cache) = serde_json::from_str::<BanCache>(&body) else { return st };
    if cache.machine != machine_code() {
        return st;
    }
    st.checked = true;
    st.state_at = cache.state_at;
    if !cache.banned {
        return st;
    }
    let permanent = cache.permanent || cache.until == 0;
    let scope = if cache.scope.is_empty() {
        "device".to_owned()
    } else {
        cache.scope
    };
    if permanent {
        st.banned = true;
        st.permanent = true;
        st.until = 0;
        st.reason = cache.reason.clone();
        st.scope = scope;
        // 上次是作弊判定打进来的封禁，本次运行也要接着免疫服务器覆盖
        if st.reason == crate::anticheat::REASON {
            LOCAL_FORCE.store(true, Ordering::SeqCst);
        }
    } else if cache.until > now_secs() {
        st.banned = true;
        st.until = cache.until;
        st.reason = cache.reason;
        st.scope = scope;
    }
    st
}

/// 离线 / 服务器不可达：保留上一次（或本地缓存）的封禁结果，只标记 offline
fn carry_over(st: &mut BanState) {
    let prev = BAN_STATE.load();
    st.banned = prev.banned;
    st.permanent = prev.permanent;
    st.until = prev.until;
    st.reason = prev.reason.clone();
    st.scope = prev.scope.clone();
    st.state_at = prev.state_at;
    st.offline = true;
}

// ---------------------------------------------------------------------------
// 上报
// ---------------------------------------------------------------------------

/// 从一段文本里抠出第一个 IPv4 地址（各种「查 IP」接口返回格式都不一样）
fn extract_ipv4(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        let mut dots = 0;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
            if bytes[i] == b'.' {
                dots += 1;
            }
            i += 1;
        }
        if dots == 3 {
            let s = &text[start..i];
            let parts: Vec<&str> = s.split('.').collect();
            if parts.len() == 4 && parts.iter().all(|p| p.parse::<u8>().is_ok()) {
                return Some(s.to_owned());
            }
        }
    }
    None
}

/// 探测本机公网出口 IP。
///
/// 走 TCP 隧道（frp / SakuraFrp 的 TCP 类型）时服务端看到的永远是隧道出口，
/// 拿不到真实来源，只能靠客户端自己报一个；10 分钟内复用结果，失败就返回 None。
async fn public_ip(client: &reqwest::Client) -> Option<String> {
    use std::sync::Mutex;
    static CACHE: OnceLock<Mutex<Option<(String, i64)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(g) = cache.lock() {
        if let Some((ip, at)) = g.as_ref() {
            if now_secs() - at < 600 {
                return Some(ip.clone());
            }
        }
    }
    for url in [
        "https://www.taobao.com/help/getip.php",
        "https://api.ipify.org",
        "https://ipv4.icanhazip.com",
    ] {
        let Ok(resp) = client.get(url).timeout(Duration::from_secs(2)).send().await else {
            continue;
        };
        let Ok(text) = resp.text().await else { continue };
        if let Some(ip) = extract_ipv4(&text) {
            if let Ok(mut g) = cache.lock() {
                *g = Some((ip.clone(), now_secs()));
            }
            return Some(ip);
        }
    }
    None
}

async fn check_once() {
    // 自建 client：本地穿透服务器是自签证书，且这一步早于用户配置生效，
    // 不能依赖全局 reqwest client / accept_invalid_cert 设置。
    let base = server_base();
    let url = format!("{}/device/report", base.trim_end_matches('/'));
    let client = match reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
        .build()
    {
        Ok(c) => c,
        Err(err) => {
            tracing::debug!("device report client: {err:?}");
            let mut st = BanState::default();
            carry_over(&mut st);
            BAN_STATE.store(std::sync::Arc::new(st));
            return;
        }
    };
    let pub_ip = public_ip(&client).await;
    // 带上登录 token：服务器据此把设备和账号绑起来，账号被封也能在这里直接踢回开屏
    let token = crate::client::CLIENT_TOKEN
        .load()
        .as_ref()
        .clone()
        .unwrap_or_default();
    let body = json!({
        "machine": machine_code(),
        "platform": std::env::consts::OS,
        "version": crate::APP_VERSION,
        "player": current_player_name(),
        "token": token,
        // 隧道转发时服务端拿不到真实来源，带上自报的公网 IP 供封 IP 使用
        "public_ip": pub_ip,
    });
    let mut st = BanState {
        checked: true,
        ..Default::default()
    };
    match client.post(url).json(&body).send().await {
        Ok(resp) => match resp.json::<serde_json::Value>().await {
            Ok(v) => {
                st.banned = v.get("banned").and_then(|x| x.as_bool()).unwrap_or(false);
                st.permanent = v.get("permanent").and_then(|x| x.as_bool()).unwrap_or(false);
                st.until = v.get("until").and_then(|x| x.as_i64()).unwrap_or(0);
                st.state_at = v.get("state_at").and_then(|x| x.as_i64()).unwrap_or(0);
                st.reason = v
                    .get("reason")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_owned();
                st.scope = v
                    .get("scope")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_owned();
                if st.banned && st.scope.is_empty() {
                    st.scope = "device".to_owned();
                }
                // 服务器状态版本变新 = 管理员在后台封过 / 解封过这台机器：
                // 以服务器为准，放开本地作弊锁（后台解封就是这样落到客户端的）。
                let prev_state_at = BAN_STATE.load().state_at;
                if st.state_at > prev_state_at {
                    if LOCAL_FORCE.swap(false, Ordering::SeqCst) {
                        tracing::info!("server state_at={} > local {}, local force ban cleared", st.state_at, prev_state_at);
                    }
                }
            }
            Err(err) => {
                tracing::debug!("device report: bad response: {err:?}");
                carry_over(&mut st);
            }
        },
        Err(err) => {
            tracing::debug!("device report failed: {err:?}");
            carry_over(&mut st);
        }
    }

    {
        // 本地作弊判定一旦成立，服务器的「未封禁」不能把它冲掉
        if LOCAL_FORCE.load(Ordering::SeqCst) && !st.banned {
            st.banned = true;
            st.permanent = true;
            st.until = 0;
            st.reason = crate::anticheat::REASON.to_owned();
            st.scope = "device".to_owned();
        }
        let prev = BAN_STATE.load();
        if st.banned && !prev.banned {
            tracing::info!("device banned: {}", st.reason);
        }
        let changed = !prev.checked
            || prev.banned != st.banned
            || prev.permanent != st.permanent
            || prev.until != st.until
            || prev.reason != st.reason
            || prev.scope != st.scope;
        drop(prev);
        // 只有服务器明确给了结果、且状态有变化时才落盘（解封也靠它清掉缓存）
        if changed && !st.offline {
            save_cache(&st);
        }
    }
    BAN_STATE.store(std::sync::Arc::new(st));
}

/// 启动后台轮询：先把本地缓存的封禁状态读回来（服务器关着也照样封），再开始上报/心跳
pub fn start() {
    // 读回上次的封禁状态：服务器关闭或断网时不能直接放行
    BAN_STATE.store(std::sync::Arc::new(load_cache()));
    if server_base().trim().is_empty() {
        tracing::info!("ban server disabled");
        // 关闭状态下不阻塞进入，但已有封禁仍然生效
        let mut st = BAN_STATE.load().as_ref().clone();
        st.checked = true;
        BAN_STATE.store(std::sync::Arc::new(st));
        return;
    }
    std::thread::Builder::new()
        .name("device-ban".to_owned())
        .spawn(|| {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    tracing::error!("device-ban runtime: {err:?}");
                    let mut st = BanState::default();
                    carry_over(&mut st);
                    BAN_STATE.store(std::sync::Arc::new(st));
                    return;
                }
            };
            rt.block_on(async {
                loop {
                    check_once().await;
                    tokio::time::sleep(Duration::from_secs(HEARTBEAT_SECS)).await;
                }
            });
        })
        .ok();
}

/// 反作弊命中：本地立刻锁死（不等服务器返回），并写入缓存。
///
/// 缓存里存的是永久封禁，删掉 `ban_state.json` 也没用 —— 只要作弊检测还在跑，
/// 下一轮会再次命中并重新写回来。
pub fn force_ban_local(reason: &str) {
    LOCAL_FORCE.store(true, Ordering::SeqCst);
    let st = BanState {
        checked: true,
        banned: true,
        permanent: true,
        until: 0,
        reason: reason.to_owned(),
        scope: "device".to_owned(),
        offline: false,
        // 继承已确认的服务器版本：否则下一轮心跳会把「服务器版本更大」误判成
        // 管理员解封，本地作弊封禁会被自己的心跳冲掉。
        state_at: BAN_STATE.load().state_at,
    };
    save_cache(&st);
    BAN_STATE.store(std::sync::Arc::new(st));
}
