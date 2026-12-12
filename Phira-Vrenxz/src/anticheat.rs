//! 反作弊：注入检测 / 代码段完整性校验 / 调试器检测。
//!
//! 任何一项命中就把机器码连同证据上报服务器（服务器直接永久封禁），
//! 同时本地立刻锁死，避免连不上服务器时被绕过。
//!
//! 想在自己机器上调试时，设置环境变量 `PHIRA_NO_ANTICHEAT=1` 即可关掉。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

/// 上报签名用的固定密钥（服务端同款），防止有人伪造别的玩家的机器码来陷害
const CHEAT_SECRET: &str = "PhiraVrenxz::anticheat::v1::2026";

/// 命中后统一使用的封禁原因
pub const REASON: &str = "使用作弊工具修改内存";

static DETECTED: AtomicBool = AtomicBool::new(false);
static EVIDENCE: OnceLock<String> = OnceLock::new();

/// 是否已经判定作弊
pub fn is_detected() -> bool {
    DETECTED.load(Ordering::Relaxed)
}

/// 判定依据（用于日志/上报）
pub fn evidence() -> &'static str {
    EVIDENCE.get().map(|s| s.as_str()).unwrap_or("")
}

/// 干跑：只记日志、不封禁不上报（真机验证判据时用）
fn dry_run() -> bool {
    std::env::var_os("PHIRA_ANTICHEAT_DRYRUN").is_some()
}

/// 命中：本地锁死 + 上报服务器（只处理第一次命中）
fn flag(kind: &str, detail: &str) {
    // 干跑模式：只落日志、不封禁不上报，用来在真机上确认新判据不会误伤
    if dry_run() {
        tracing::warn!("anti-cheat dry-run hit -> {kind}: {detail}");
        if let Ok(root) = crate::dir::root() {
            use std::io::Write as _;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(format!("{root}/anticheat_dryrun.txt"))
            {
                let _ = writeln!(f, "{kind}: {detail}");
            }
        }
        return;
    }
    if DETECTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let text = format!("{kind}: {detail}");
    let _ = EVIDENCE.set(text.clone());
    tracing::warn!("anti-cheat hit -> {text}");
    // 落一份到数据目录，方便事后排查误报
    if let Ok(root) = crate::dir::root() {
        let _ = std::fs::write(format!("{root}/anticheat_hit.txt"), &text);
    }
    crate::ban::force_ban_local(REASON);
    report(text);
}

/// 把证据发回服务器，让服务器侧也落一条封禁（本地封禁可能被删缓存绕过）
fn report(evidence: String) {
    let _ = std::thread::Builder::new()
        .name("cheat-report".to_owned())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            rt.block_on(async move {
                let base = crate::ban::server_base();
                if base.trim().is_empty() {
                    return;
                }
                let url = format!("{}/device/report", base.trim_end_matches('/'));
                let machine = crate::ban::machine_code();
                let sig = sign(machine, &evidence);
                let body = serde_json::json!({
                    "machine": machine,
                    "platform": std::env::consts::OS,
                    "version": crate::APP_VERSION,
                    "cheat": evidence,
                    "sig": sig,
                });
                let Ok(client) = reqwest::Client::builder()
                    .danger_accept_invalid_certs(true)
                    .timeout(std::time::Duration::from_secs(8))
                    .build()
                else {
                    return;
                };
                for _ in 0..3 {
                    match client.post(&url).json(&body).send().await {
                        Ok(resp) if resp.status().is_success() => {
                            tracing::info!("cheat report accepted");
                            return;
                        }
                        other => tracing::debug!("cheat report retry: {other:?}"),
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                }
            });
        });
}

/// 上报签名：sha256(secret | machine | evidence)
pub fn sign(machine: &str, evidence: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(CHEAT_SECRET.as_bytes());
    h.update(b"|");
    h.update(machine.as_bytes());
    h.update(b"|");
    h.update(evidence.as_bytes());
    hex::encode(h.finalize())
}

/// 单项检测的 panic 兜底：任何一项自己炸了都不能把整个检测线程带走
/// （线程一死，反作弊就永久哑火，看起来就像「只在启动时跑过一次」）。
fn guard<T>(name: &str, f: impl FnOnce() -> T + std::panic::UnwindSafe) -> Option<T> {
    match std::panic::catch_unwind(f) {
        Ok(v) => Some(v),
        Err(err) => {
            let msg = err
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| err.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            tracing::warn!("anti-cheat check `{name}` panicked: {msg}");
            if let Ok(root) = crate::dir::root() {
                use std::io::Write as _;
                if let Ok(mut f) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(format!("{root}/anticheat_panic.txt"))
                {
                    let _ = writeln!(f, "{name}: {msg}");
                }
            }
            None
        }
    }
}

/// 排障用：PHIRA_ANTICHEAT_DEBUG=1 时把每一步打到 anticheat_trace.txt
fn dbg_mark(name: &str) {
    if std::env::var_os("PHIRA_ANTICHEAT_DEBUG").is_none() {
        return;
    }
    if let Ok(root) = crate::dir::root() {
        use std::io::Write as _;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(format!("{root}/anticheat_trace.txt"))
        {
            let _ = writeln!(f, "{} {name}", chrono::Utc::now().timestamp_millis());
        }
    }
}

/// 启动后台检测线程
pub fn start() {
    if std::env::var_os("PHIRA_NO_ANTICHEAT").is_some() {
        tracing::info!("anti-cheat disabled by env");
        return;
    }
    #[cfg(not(windows))]
    {
        // 其他平台暂只依赖服务器侧判定
        tracing::info!("anti-cheat: no native checks on this platform");
    }
    #[cfg(windows)]
    {
        // 自测用：设置 PHIRA_ANTICHEAT_FORCE=1 直接触发一次命中（验证封禁链路）
        if std::env::var_os("PHIRA_ANTICHEAT_FORCE").is_some() {
            let _ = std::thread::Builder::new().spawn(|| {
                std::thread::sleep(std::time::Duration::from_secs(3));
                flag("test", "自测触发反作弊");
            });
            return;
        }
        let _ = std::thread::Builder::new()
            .name("anti-cheat".to_owned())
            .spawn(|| {
                use std::time::{Duration, Instant};
                dbg_mark("thread-start");
                // 启动阶段先让加载期的正常内存活动平静下来，再取代码段基线
                std::thread::sleep(Duration::from_secs(3));
                dbg_mark("after-sleep");
                let baseline = text_digest();
                dbg_mark("baseline");
                let started = Instant::now();
                let mut mismatches = 0u32;
                // 模块判定缓存：path -> 结论（None 表示正常）。只对「新出现的模块」做
                // WinVerifyTrust 校验，避免每轮都把所有 DLL 全签一遍把 CPU 吃满，
                // 同时后注入的 DLL 依然会在下一轮被发现。
                let mut module_cache: std::collections::HashMap<String, Option<String>> =
                    std::collections::HashMap::new();
                let mut tick: u64 = 0;
                let mut last_hb = Instant::now();
                loop {
                    if is_detected() {
                        return;
                    }
                    if tick == 0 {
                        dbg_mark("tick0");
                    }
                    // 每拍（500ms）：调试器，最便宜也最该实时
                    if guard("debugger", debugger_attached).unwrap_or(false) {
                        flag("debugger", "检测到调试器附加");
                        if !dry_run() {
                            return;
                        }
                    }
                    if tick == 0 {
                        dbg_mark("after-debugger");
                    }
                    // 每 4 拍（2s）：代码段页属性 + 自身 .text 段完整性，
                    // 连续两次不一致才判，避免扫描期抖动误报
                    if tick % 4 == 0 {
                        if let Some(what) = guard("text_writable", text_writable).flatten() {
                            flag("code", &what);
                            if !dry_run() {
                                return;
                            }
                        }
                        if tick == 0 {
                            dbg_mark("after-writable");
                        }
                        if let (Some(before), Some(now)) =
                            (baseline, guard("text_digest", text_digest).flatten())
                        {
                            if before != now {
                                mismatches += 1;
                                if mismatches >= 2 {
                                    flag("code", "可执行代码段被修改");
                                    if !dry_run() {
                                        return;
                                    }
                                }
                            } else {
                                mismatches = 0;
                            }
                        }
                        if tick == 0 {
                            dbg_mark("after-digest");
                        }
                    }
                    // 每 20 拍（10s）：线程硬件断点。
                    // 这一步会把整个进程的线程短暂挂起（实测约 70ms），太密会掉帧，
                    // 所以放 10s 一次；调试器/改内存这些更硬的信号由上面 0.5s / 2s 的检查兜着。
                    if tick % 20 == 0 {
                        if let Some(what) = guard("hwbp", hardware_breakpoints).flatten() {
                            flag("hwbp", &what);
                            if !dry_run() {
                                return;
                            }
                        }
                        if tick == 0 {
                            dbg_mark("after-hwbp");
                        }
                    }
                    // 每 10 拍（5s）：已知内存修改工具进程
                    if tick % 10 == 0 {
                        if let Some(what) = guard("tool", cheat_tool_process).flatten() {
                            flag("tool", &what);
                            if !dry_run() {
                                return;
                            }
                        }
                        if tick == 0 {
                            dbg_mark("after-tool");
                        }
                    }
                    // 每 40 拍（20s）：模块表全量复查，新注入的 DLL 最多 20s 内落网
                    if tick % 40 == 0 {
                        let verdict = guard(
                            "module",
                            std::panic::AssertUnwindSafe(|| suspicious_module_cached(&mut module_cache)),
                        )
                        .flatten();
                        if let Some(what) = verdict {
                            flag("module", &what);
                            if !dry_run() {
                                return;
                            }
                        }
                        if tick == 0 {
                            dbg_mark("after-module");
                        }
                    }
                    if std::env::var_os("PHIRA_ANTICHEAT_DEBUG").is_some()
                        && (tick == 0 || last_hb.elapsed().as_secs() >= 30)
                    {
                        last_hb = Instant::now();
                        if let Ok(root) = crate::dir::root() {
                            let _ = std::fs::write(
                                format!("{root}/anticheat_heartbeat.txt"),
                                format!(
                                    "tick={tick} uptime={}s baseline={:x} now={:x} modules={} mismatches={mismatches}\n",
                                    started.elapsed().as_secs(),
                                    baseline.unwrap_or(0),
                                    text_digest().unwrap_or(0),
                                    module_cache.len()
                                ),
                            );
                        }
                    }
                    tick += 1;
                    std::thread::sleep(Duration::from_millis(500));
                }
            });
    }
}

// ---------------------------------------------------------------------------
// Windows 实现
// ---------------------------------------------------------------------------
#[cfg(windows)]
fn debugger_attached() -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::{
        CheckRemoteDebuggerPresent, IsDebuggerPresent,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        if IsDebuggerPresent() != 0 {
            return true;
        }
        let mut present = 0i32;
        let _ = CheckRemoteDebuggerPresent(GetCurrentProcess(), &mut present);
        present != 0
    }
}

#[cfg(windows)]
fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// 枚举自身进程加载的模块，找出不在系统目录、也不在游戏目录的可疑 DLL
///
/// 带判定缓存：`cache` 里已经有结论的模块不再重算（数字签名校验很贵），
/// 每轮只处理「第一次见到」的模块，所以后注入的 DLL 会在下一轮被查出来，
/// 而每轮的耗时基本恒定。
#[cfg(windows)]
fn suspicious_module_cached(
    cache: &mut std::collections::HashMap<String, Option<String>>,
) -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, MODULEENTRY32W,
        TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
    };

    let mut exe_dir = String::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            exe_dir = dir.to_string_lossy().to_ascii_lowercase();
        }
    }

    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, 0);
        if snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: MODULEENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
        let mut found = None;
        let mut ok = Module32FirstW(snap, &mut entry);
        while ok != 0 {
            let name = wide_to_string(&entry.szModule);
            let path = wide_to_string(&entry.szExePath);
            // 模块大小变化 = 同一路径被换成了别的东西，重新判定
            let key = format!("{}|{}", path.to_ascii_lowercase(), entry.modBaseSize);
            let verdict = match cache.get(&key) {
                Some(v) => v.clone(),
                None => {
                    let v = module_verdict(&path, &name, &exe_dir);
                    cache.insert(key, v.clone());
                    v
                }
            };
            if let Some(reason) = verdict {
                found = Some(reason);
                break;
            }
            ok = Module32NextW(snap, &mut entry);
        }
        CloseHandle(snap);
        found
    }
}

/// 单次全量扫描（不缓存），保留给自测/命令行用
#[cfg(windows)]
#[allow(dead_code)]
fn suspicious_module() -> Option<String> {
    suspicious_module_cached(&mut std::collections::HashMap::new())
}

#[cfg(windows)]
fn module_verdict(path: &str, name: &str, exe_dir: &str) -> Option<String> {
    let p = path.to_ascii_lowercase();
    if p.is_empty() {
        // 反射式注入的模块没有磁盘路径
        return Some(format!("无路径模块 {name}"));
    }
    if p.contains("\\windows\\system32\\")
        || p.contains("\\windows\\syswow64\\")
        || p.contains("\\windows\\winsxs\\")
        || p.contains("\\windows\\systemapps\\")
    {
        return None;
    }
    if !exe_dir.is_empty() && p.starts_with(exe_dir) {
        return None;
    }
    // 常见的平台组件 / overlay（Steam、Discord、MSI Afterburner 之类都会往游戏里挂 DLL）
    const ALLOW: [&str; 18] = [
        "webview2",
        "edgewebview",
        "msedge",
        "vcruntime",
        "msvcp",
        "ucrtbase",
        "windowsapps",
        "steam",
        "gameoverlayrenderer",
        "discord",
        "rtss",
        "rivatuner",
        "obs-studio",
        "overwolf",
        "nahimic",
        "fraps",
        "medal",
        "gamebar",
    ];
    if ALLOW.iter().any(|k| p.contains(k)) {
        return None;
    }
    // 带正规数字签名的第三方模块视作正常（驱动面板、平台运行库、安全软件监控等）
    if module_signed(path) {
        return None;
    }
    Some(format!("可疑模块 {name} @ {path}"))
}

/// 用 WinVerifyTrust 校验模块的数字签名；有有效签名返回 true
#[cfg(windows)]
fn module_signed(path: &str) -> bool {
    use std::ffi::c_void;
    use windows_sys::Win32::Security::WinTrust::{
        WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_FILE_INFO,
        WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY,
        WTD_UI_NONE,
    };

    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut file: WINTRUST_FILE_INFO = std::mem::zeroed();
        file.cbStruct = std::mem::size_of::<WINTRUST_FILE_INFO>() as u32;
        file.pcwszFilePath = wide.as_ptr();

        let mut data: WINTRUST_DATA = std::mem::zeroed();
        data.cbStruct = std::mem::size_of::<WINTRUST_DATA>() as u32;
        data.dwUIChoice = WTD_UI_NONE;
        data.fdwRevocationChecks = WTD_REVOKE_NONE;
        data.dwUnionChoice = WTD_CHOICE_FILE;
        data.dwStateAction = WTD_STATEACTION_VERIFY;
        data.Anonymous.pFile = &mut file;

        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let status = WinVerifyTrust(
            std::ptr::null_mut(),
            &mut action,
            &mut data as *mut WINTRUST_DATA as *mut c_void,
        );

        // 释放 WinVerifyTrust 内部状态
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        let _ = WinVerifyTrust(
            std::ptr::null_mut(),
            &mut action,
            &mut data as *mut WINTRUST_DATA as *mut c_void,
        );

        status == 0
    }
}

/// 已知的内存修改工具进程名（不含调试器，避免开发者自己开着 IDE 被误伤）
#[cfg(windows)]
fn cheat_tool_process() -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    const TOOLS: [&str; 8] = [
        "cheatengine",
        "cheat engine",
        "artmoney",
        "mhs",
        "tsearch",
        "memoryhacker",
        "memory hacker",
        "processhacker",
    ];

    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = None;
        let mut ok = Process32FirstW(snap, &mut entry);
        while ok != 0 {
            let name = wide_to_string(&entry.szExeFile).to_ascii_lowercase();
            if TOOLS.iter().any(|t| name.contains(t)) {
                found = Some(format!("正在运行 {}", name));
                break;
            }
            ok = Process32NextW(snap, &mut entry);
        }
        CloseHandle(snap);
        found
    }
}

/// 检测本进程线程上是否挂着硬件断点（DR0–DR3）。
///
/// Cheat Engine 的「找出是什么改写了这个地址」就是靠给目标线程设 DR 寄存器实现的，
/// 正常程序不会用到这四个寄存器。启动器持有进程句柄那种做法误伤太大，不能当判据。
#[cfg(windows)]
fn hardware_breakpoints() -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        GetThreadContext, CONTEXT, CONTEXT_DEBUG_REGISTERS_AMD64, CONTEXT_DEBUG_REGISTERS_ARM64,
        CONTEXT_DEBUG_REGISTERS_X86,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, THREADENTRY32, TH32CS_SNAPTHREAD,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread,
        THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME,
    };

    #[cfg(target_arch = "x86_64")]
    const DBG_REG_FLAGS: u32 = CONTEXT_DEBUG_REGISTERS_AMD64;
    #[cfg(target_arch = "x86")]
    const DBG_REG_FLAGS: u32 = CONTEXT_DEBUG_REGISTERS_X86;
    #[cfg(target_arch = "aarch64")]
    const DBG_REG_FLAGS: u32 = CONTEXT_DEBUG_REGISTERS_ARM64;

    unsafe {
        let self_pid = GetCurrentProcessId();
        // 绝不能挂起自己：SuspendThread(自身) 会把检测线程永久冻住，
        // 表现就是「反作弊只在启动时跑过一次」，之后再无任何检测。
        let self_tid = GetCurrentThreadId();
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut found = None;
        // 排障用计数（只有设置了 PHIRA_HWBP_DEBUG 才落盘）
        let mut seen = 0u32;
        let mut open_fail = 0u32;
        let mut get_fail = 0u32;
        let mut max_dr = 0u64;
        let mut ok = Thread32First(snap, &mut entry);
        while ok != 0 {
            if entry.th32OwnerProcessID == self_pid && entry.th32ThreadID != self_tid {
                seen += 1;
                let ht = OpenThread(
                    THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION | THREAD_SUSPEND_RESUME,
                    0,
                    entry.th32ThreadID,
                );
                if !ht.is_null() {
                    // 线程正在跑的时候 GetThreadContext 拿不到可靠快照，必须先挂起
                    let suspended = SuspendThread(ht) != u32::MAX;
                    let mut ctx: CONTEXT = std::mem::zeroed();
                    ctx.ContextFlags = DBG_REG_FLAGS;
                    if GetThreadContext(ht, &mut ctx) != 0 {
                        let m = ctx.Dr0 | ctx.Dr1 | ctx.Dr2 | ctx.Dr3;
                        if m > max_dr {
                            max_dr = m;
                        }
                        if m != 0 {
                            found = Some("线程上挂着未清除的硬件断点".to_string());
                        }
                    } else {
                        get_fail += 1;
                    }
                    if suspended {
                        ResumeThread(ht);
                    }
                    CloseHandle(ht);
                } else {
                    open_fail += 1;
                }
                if found.is_some() {
                    break;
                }
            }
            ok = Thread32Next(snap, &mut entry);
        }
        CloseHandle(snap);
        if std::env::var_os("PHIRA_HWBP_DEBUG").is_some() {
            if let Ok(root) = crate::dir::root() {
                let _ = std::fs::write(
                    format!("{root}/hwbp_probe.txt"),
                    format!(
                        "threads={seen} open_fail={open_fail} get_fail={get_fail} max_dr={max_dr:x} hit={}\n",
                        found.is_some()
                    ),
                );
            }
        }
        found
    }
}

/// 取自身 exe 的 `.text` 段在内存里的 (起始地址, 长度)；解析失败返回 None
#[cfg(windows)]
fn text_range() -> Option<(usize, usize)> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

    unsafe {
        let base = GetModuleHandleW(std::ptr::null()) as usize;
        if base == 0 {
            return None;
        }
        let dos = base as *const u8;
        let e_lfanew = *(dos.add(0x3C) as *const u32) as usize;
        if e_lfanew == 0 || e_lfanew > 0x1000 {
            return None;
        }
        let nt = (base + e_lfanew) as *const u8;
        let num_sections = *(nt.add(6) as *const u16) as usize;
        let opt_size = *(nt.add(20) as *const u16) as usize;
        if num_sections == 0 || num_sections > 96 {
            return None;
        }
        let sec_base = nt.add(24 + opt_size) as usize;
        for i in 0..num_sections {
            let sec = (sec_base + i * 40) as *const u8;
            let name = std::slice::from_raw_parts(sec, 8);
            if !name.starts_with(b".text") {
                continue;
            }
            let vsize = *(sec.add(8) as *const u32) as usize;
            let vaddr = *(sec.add(12) as *const u32) as usize;
            if vsize == 0 || vsize > 256 * 1024 * 1024 {
                return None;
            }
            return Some((base + vaddr, vsize));
        }
    }
    None
}

/// 计算自身 exe 的 `.text` 段哈希；解析失败返回 None（不参与判定）
#[cfg(windows)]
fn text_digest() -> Option<u64> {
    let (ptr, len) = text_range()?;
    unsafe { Some(fnv1a(std::slice::from_raw_parts(ptr as *const u8, len))) }
}

/// `.text` 段是否被改成可写（Cheat Engine 打补丁前必须改页属性）。
///
/// 正常情况代码段一直是 `PAGE_EXECUTE_READ`；只要出现 RW / RWX 页就说明有人
/// 正在往上写东西，哪怕补丁后来被还原也留得下痕迹。
#[cfg(windows)]
fn text_writable() -> Option<String> {
    use windows_sys::Win32::System::Memory::{
        VirtualQuery, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY,
        PAGE_READWRITE, PAGE_WRITECOPY,
    };

    let (start, len) = text_range()?;
    unsafe {
        let mut addr = start;
        let end = start + len;
        while addr < end {
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            let got = VirtualQuery(
                addr as *const _,
                &mut info,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            );
            if got == 0 {
                return None;
            }
            let prot = info.Protect;
            let writable = prot & (PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY) != 0;
            if writable {
                return Some(format!("代码段页属性被改成可写 {prot:#x} @ {addr:#x}"));
            }
            let region = info.RegionSize.max(0x1000);
            addr = addr.saturating_add(region);
        }
    }
    None
}

#[cfg(windows)]
fn fnv1a(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    h
}
