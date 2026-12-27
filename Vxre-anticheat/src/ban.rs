//! 机器码 + 本地封禁缓存。
//!
//! 机器码算法必须与游戏 `Phira-Vrenxz/src/ban.rs` **完全一致**：
//! `sha256("PhiraVrenxz|" + "win:{MachineGuid}")` 取前 16 字节的十六进制。
//! 两边算出同一个值，写进游戏的 `ban_state.json` 里 `machine` 字段才对得上，
//! 游戏启动读缓存时才不会把它当成「换了台机器」而忽略。

use std::path::Path;

use sha2::{Digest, Sha256};

/// 与游戏一致的机器码
pub fn machine_code(data_dir: Option<&Path>) -> String {
    let raw = raw_machine_id(data_dir);
    let mut h = Sha256::new();
    h.update(b"PhiraVrenxz|");
    h.update(raw.as_bytes());
    hex::encode(&h.finalize()[..16])
}

fn raw_machine_id(data_dir: Option<&Path>) -> String {
    if let Some(guid) = windows_machine_guid() {
        return format!("win:{guid}");
    }
    format!("uuid:{}", persisted_uuid(data_dir))
}

/// 应用私有目录里的持久 UUID：拿不到 MachineGuid 时退化用它当设备 ID
fn persisted_uuid(data_dir: Option<&Path>) -> String {
    let path = data_dir
        .map(|d| d.join("device_id"))
        .unwrap_or_else(|| std::path::PathBuf::from("data/device_id"));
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

// ---------------------------------------------------------------------------
// ban_state.json
// ---------------------------------------------------------------------------

/// 与游戏 `BanCache` 字段一一对应（多出的字段游戏读不懂，少一个就会按默认值处理）
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct BanCache {
    #[serde(default)]
    machine: String,
    #[serde(default)]
    banned: bool,
    #[serde(default)]
    permanent: bool,
    #[serde(default)]
    until: i64,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    state_at: i64,
}

/// 写一份「本地作弊封禁」到游戏数据目录。
///
/// `state_at` 继承已有缓存里的服务器状态版本：游戏下一轮心跳拿到服务器响应时，
/// 只有服务器版本**变新**才允许解除本地锁（后台解封就是这样生效的）；
/// 若这里写 0，会被自己的心跳误判成「管理员解封」而冲掉。
pub fn write_ban_cache(data_dir: &Path, reason: &str) -> bool {
    let path = data_dir.join("ban_state.json");
    let state_at = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<BanCache>(&s).ok())
        .map(|c| c.state_at)
        .unwrap_or(0);

    let cache = BanCache {
        machine: machine_code(Some(data_dir)),
        banned: true,
        permanent: true,
        until: 0,
        reason: reason.to_owned(),
        scope: "device".to_owned(),
        state_at,
    };

    match serde_json::to_string(&cache) {
        Ok(body) => std::fs::write(&path, body).is_ok(),
        Err(_) => false,
    }
}
