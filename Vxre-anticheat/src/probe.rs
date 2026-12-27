//! 跨进程检测判据，移植自 `Phira-Vrenxz/src/anticheat.rs` 的 Windows 实现。
//!
//! 唯一的区别是作用对象：进程内版查的是自己，这里查的是**目标游戏进程**
//! （句柄 + ReadProcessMemory / VirtualQueryEx / 目标线程上下文）。

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CheckRemoteDebuggerPresent, GetThreadContext, ReadProcessMemory, CONTEXT,
};
#[cfg(target_arch = "x86_64")]
use windows_sys::Win32::System::Diagnostics::Debug::CONTEXT_DEBUG_REGISTERS_AMD64;
#[cfg(target_arch = "x86")]
use windows_sys::Win32::System::Diagnostics::Debug::CONTEXT_DEBUG_REGISTERS_X86;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Process32FirstW, Process32NextW,
    Thread32First, Thread32Next, MODULEENTRY32W, PROCESSENTRY32W, TH32CS_SNAPMODULE,
    TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows_sys::Win32::System::Memory::{
    VirtualQueryEx, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY,
    PAGE_READWRITE, PAGE_WRITECOPY,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, OpenThread, ResumeThread, SuspendThread, TerminateProcess, WaitForSingleObject,
    PROCESS_QUERY_INFORMATION, PROCESS_TERMINATE, PROCESS_VM_READ,
    THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME,
};

const WAIT_TIMEOUT: u32 = 0x102;
/// SYNCHRONIZE 访问位（windows-sys 里没有导出该常量，这里直接用原始值）
const SYNCHRONIZE: u32 = 0x0010_0000;

/// 目标游戏进程的句柄与关键地址信息
pub struct Target {
    pid: u32,
    handle: HANDLE,
    exe_path: String,
    exe_dir: String,
    text_start: usize,
    text_len: usize,
}

impl Target {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn exe_path(&self) -> &str {
        &self.exe_path
    }

    pub fn exe_dir(&self) -> &str {
        &self.exe_dir
    }

    /// 目标进程是否还活着
    pub fn alive(&self) -> bool {
        unsafe { WaitForSingleObject(self.handle, 0) == WAIT_TIMEOUT }
    }

    /// 目标 exe 的 `.text` 段（内存里的起始地址与长度）
    pub fn text_range(&self) -> (usize, usize) {
        (self.text_start, self.text_len)
    }

    /// 计算目标 `.text` 段哈希；读不到返回 None（不参与判定）
    pub fn text_digest(&self) -> Option<u64> {
        if self.text_len == 0 {
            return None;
        }
        const CHUNK: usize = 1 << 20;
        let mut h = FNV_OFFSET;
        let mut buf = vec![0u8; CHUNK.min(self.text_len)];
        let mut off = 0usize;
        while off < self.text_len {
            let n = CHUNK.min(self.text_len - off);
            buf.resize(n, 0);
            if !read_mem(self.handle, self.text_start + off, &mut buf) {
                return None;
            }
            h = fnv1a_update(h, &buf);
            off += n;
        }
        Some(h)
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

/// 附着到目标进程：拿到句柄、主模块路径、`.text` 段范围
pub fn attach(pid: u32) -> Option<Target> {
    unsafe {
        let handle = OpenProcess(
            PROCESS_QUERY_INFORMATION | PROCESS_VM_READ | PROCESS_TERMINATE | SYNCHRONIZE,
            0,
            pid,
        );
        if handle.is_null() {
            return None;
        }
        let Some((exe_path, base)) = main_module(pid) else {
            CloseHandle(handle);
            return None;
        };
        let exe_dir = Path::new(&exe_path)
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let Some((start, len)) = text_range_remote(handle, base) else {
            CloseHandle(handle);
            return None;
        };
        Some(Target {
            pid,
            handle,
            exe_path,
            exe_dir,
            text_start: start,
            text_len: len,
        })
    }
}

/// 结束目标进程（命中后本地锁死的一部分）
pub fn terminate(t: &Target) {
    unsafe {
        TerminateProcess(t.handle, 0xC0DE_0001);
    }
}

/// 单项检测的 panic 兜底：任何一项炸了都不能把整个检测循环带走
pub fn guard<T>(name: &str, f: impl FnOnce() -> T) -> Option<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(v) => Some(v),
        Err(err) => {
            let msg = err
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| err.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            crate::log(&format!("检测项 `{name}` 异常: {msg}"));
            None
        }
    }
}

// ---------------------------------------------------------------------------
// 基础工具
// ---------------------------------------------------------------------------
pub fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn read_mem(handle: HANDLE, addr: usize, buf: &mut [u8]) -> bool {
    let mut read = 0usize;
    unsafe {
        ReadProcessMemory(
            handle,
            addr as *const c_void,
            buf.as_mut_ptr() as *mut c_void,
            buf.len(),
            &mut read,
        ) != 0
    }
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

fn fnv1a_update(mut h: u64, data: &[u8]) -> u64 {
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    h
}

/// 按进程名（不含 .exe，大小写不敏感）找进程，跳过自己
pub fn find_process(names: &[String]) -> Option<u32> {
    let self_pid = std::process::id();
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
            if entry.th32ProcessID != self_pid {
                let file = wide_to_string(&entry.szExeFile);
                let lower = file.to_ascii_lowercase();
                let stem = lower
                    .strip_suffix(".exe")
                    .unwrap_or(lower.as_str())
                    .to_owned();
                if names.iter().any(|n| n.eq_ignore_ascii_case(&stem)) {
                    found = Some(entry.th32ProcessID);
                    break;
                }
            }
            ok = Process32NextW(snap, &mut entry);
        }
        CloseHandle(snap);
        found
    }
}

/// 目标进程的主模块：返回 (exe 完整路径, 模块基址)
fn main_module(pid: u32) -> Option<(String, usize)> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid);
        if snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: MODULEENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
        let mut out = None;
        if Module32FirstW(snap, &mut entry) != 0 {
            out = Some((
                wide_to_string(&entry.szExePath),
                entry.modBaseAddr as usize,
            ));
        }
        CloseHandle(snap);
        out
    }
}

/// 从目标进程内存里解析 PE，找 `.text` 段
fn text_range_remote(handle: HANDLE, base: usize) -> Option<(usize, usize)> {
    let mut hdr = vec![0u8; 0x4000];
    if !read_mem(handle, base, &mut hdr) {
        return None;
    }
    let e_lfanew = u32::from_le_bytes(hdr.get(0x3C..0x40)?.try_into().ok()?) as usize;
    if e_lfanew == 0 || e_lfanew > 0x1000 {
        return None;
    }
    let nt = e_lfanew;
    let num_sections = u16::from_le_bytes(hdr.get(nt + 6..nt + 8)?.try_into().ok()?) as usize;
    let opt_size = u16::from_le_bytes(hdr.get(nt + 20..nt + 22)?.try_into().ok()?) as usize;
    if num_sections == 0 || num_sections > 96 {
        return None;
    }
    let sec_base = nt + 24 + opt_size;
    for i in 0..num_sections {
        let sec = sec_base + i * 40;
        let name = hdr.get(sec..sec + 8)?;
        if !name.starts_with(b".text") {
            continue;
        }
        let vsize = u32::from_le_bytes(hdr.get(sec + 8..sec + 12)?.try_into().ok()?) as usize;
        let vaddr = u32::from_le_bytes(hdr.get(sec + 12..sec + 16)?.try_into().ok()?) as usize;
        if vsize == 0 || vsize > 256 * 1024 * 1024 {
            return None;
        }
        return Some((base + vaddr, vsize));
    }
    None
}

// ---------------------------------------------------------------------------
// 判据 1：调试器附加
// ---------------------------------------------------------------------------
pub fn debugger_attached(t: &Target) -> bool {
    let mut present = 0i32;
    unsafe {
        CheckRemoteDebuggerPresent(t.handle, &mut present);
    }
    present != 0
}

// ---------------------------------------------------------------------------
// 判据 2：代码段页属性被改成可写
// ---------------------------------------------------------------------------
/// Cheat Engine 打补丁前必须把代码段改成 RW / RWX；哪怕补丁后来被还原，
/// 页属性也会留下痕迹。
pub fn text_writable(t: &Target) -> Option<String> {
    let (start, len) = t.text_range();
    if len == 0 {
        return None;
    }
    unsafe {
        let mut addr = start;
        let end = start.saturating_add(len);
        while addr < end {
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            let got = VirtualQueryEx(
                t.handle,
                addr as *const c_void,
                &mut info,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            );
            if got == 0 {
                return None;
            }
            let prot = info.Protect;
            let writable = prot
                & (PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY)
                != 0;
            if writable {
                return Some(format!("代码段页属性被改成可写 {prot:#x} @ {addr:#x}"));
            }
            let region = if info.RegionSize == 0 {
                0x1000
            } else {
                info.RegionSize
            };
            addr = addr.saturating_add(region);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 判据 3：目标线程上的硬件断点（DR0–DR3）
// ---------------------------------------------------------------------------
/// Cheat Engine 的「找出是什么改写了这个地址」就是靠给目标线程设 DR 寄存器实现的，
/// 正常程序不会用到这四个寄存器。
#[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
pub fn hardware_breakpoints(t: &Target) -> Option<String> {
    unsafe { hwbp_scan(t) }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "x86")))]
pub fn hardware_breakpoints(_t: &Target) -> Option<String> {
    // ARM64 上调试寄存器模型不同，本版不做该判据
    None
}

#[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
unsafe fn hwbp_scan(t: &Target) -> Option<String> {
    #[cfg(target_arch = "x86_64")]
    const DBG_REG_FLAGS: u32 = CONTEXT_DEBUG_REGISTERS_AMD64;
    #[cfg(target_arch = "x86")]
    const DBG_REG_FLAGS: u32 = CONTEXT_DEBUG_REGISTERS_X86;

    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
    if snap == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut entry: THREADENTRY32 = std::mem::zeroed();
    entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
    let mut found = None;
    let mut ok = Thread32First(snap, &mut entry);
    while ok != 0 {
        if entry.th32OwnerProcessID == t.pid {
            let ht = OpenThread(
                THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION | THREAD_SUSPEND_RESUME,
                0,
                entry.th32ThreadID,
            );
            if !ht.is_null() {
                // 线程在跑的时候 GetThreadContext 拿不到可靠快照，必须先挂起
                let suspended = SuspendThread(ht) != u32::MAX;
                let mut ctx: CONTEXT = std::mem::zeroed();
                ctx.ContextFlags = DBG_REG_FLAGS;
                if GetThreadContext(ht, &mut ctx) != 0 {
                    let mask = dr_mask(&ctx);
                    if mask != 0 {
                        found = Some(format!(
                            "线程 {} 上挂着未清除的硬件断点 DR={mask:x}",
                            entry.th32ThreadID
                        ));
                    }
                }
                if suspended {
                    ResumeThread(ht);
                }
                CloseHandle(ht);
            }
            if found.is_some() {
                break;
            }
        }
        ok = Thread32Next(snap, &mut entry);
    }
    CloseHandle(snap);
    found
}

#[cfg(target_arch = "x86_64")]
fn dr_mask(ctx: &CONTEXT) -> u64 {
    ctx.Dr0 | ctx.Dr1 | ctx.Dr2 | ctx.Dr3
}

#[cfg(target_arch = "x86")]
fn dr_mask(ctx: &CONTEXT) -> u64 {
    (ctx.Dr0 | ctx.Dr1 | ctx.Dr2 | ctx.Dr3) as u64
}

// ---------------------------------------------------------------------------
// 判据 4：已知的内存修改工具进程
// ---------------------------------------------------------------------------
pub fn cheat_tool_process(t: &Target) -> Option<String> {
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

    let self_pid = std::process::id();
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
            if entry.th32ProcessID != self_pid && entry.th32ProcessID != t.pid {
                let name = wide_to_string(&entry.szExeFile).to_ascii_lowercase();
                if TOOLS.iter().any(|tool| name.contains(tool)) {
                    found = Some(format!("正在运行 {name}"));
                    break;
                }
            }
            ok = Process32NextW(snap, &mut entry);
        }
        CloseHandle(snap);
        found
    }
}

// ---------------------------------------------------------------------------
// 判据 5：目标进程里的可疑模块
// ---------------------------------------------------------------------------
/// 带判定缓存：已有结论的模块不再重算（数字签名校验很贵），
/// 每轮只处理「第一次见到」的模块，后注入的 DLL 会在下一轮被发现。
pub fn suspicious_module_cached(
    t: &Target,
    cache: &mut HashMap<String, Option<String>>,
) -> Option<String> {
    let exe_dir_lower = t.exe_dir.to_ascii_lowercase();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, t.pid);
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
                    let v = module_verdict(&path, &name, &exe_dir_lower);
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

fn module_verdict(path: &str, name: &str, exe_dir_lower: &str) -> Option<String> {
    let p = path.to_ascii_lowercase();
    if p.is_empty() {
        // 反射式注入的模块没有磁盘路径
        return Some(format!("无路径模块 {name}"));
    }
    if p.contains("\\windows\\system32\\")
        || p.contains("\\windows\\syswow64\\")
        || p.contains("\\windows\\winsxs\\")
        || p.contains("\\windows\\systemapps\\")
        // CLR / NGEN 原生映像、驱动库：都是系统自己加载的
        || p.contains("\\windows\\assembly\\")
        || p.contains("\\windows\\microsoft.net\\")
        || p.contains("\\windows\\system32\\driverstore\\")
    {
        return None;
    }
    if !exe_dir_lower.is_empty() && p.starts_with(exe_dir_lower) {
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
    // 带正规数字签名的第三方模块视作正常
    if module_signed(path) {
        return None;
    }
    Some(format!("可疑模块 {name} @ {path}"))
}

/// 用 WinVerifyTrust 校验模块的数字签名；有有效签名返回 true
fn module_signed(path: &str) -> bool {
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
