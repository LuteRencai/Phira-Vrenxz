//! Windows 原生托盘（ACE 那种后台常驻的样子）：
//! 通知区一个图标，右键弹标准 Win32 菜单（守护状态 / 打开日志 / 打开数据目录 / 退出）。
//!
//! 全部走 Win32 原生控件（Shell_NotifyIconW + 原生弹出菜单），不做自绘 UI。

use std::path::Path;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    ExtractIconExW, ShellExecuteW, Shell_NotifyIconW, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DispatchMessageW, GetCursorPos, GetMessageW, PostQuitMessage, RegisterClassW,
    SetForegroundWindow, SetTimer, TrackPopupMenu, TranslateMessage, MSG, WNDCLASSW,
};

const WM_APP: u32 = 0x8000;
const WM_TRAY: u32 = WM_APP + 1;
const WM_COMMAND: u32 = 0x0111;
const WM_TIMER: u32 = 0x0113;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_CONTEXTMENU: u32 = 0x007B;

const NIF_MESSAGE: u32 = 0x1;
const NIF_ICON: u32 = 0x2;
const NIF_TIP: u32 = 0x4;
const NIM_ADD: u32 = 0x0;
const NIM_DELETE: u32 = 0x2;

const MF_STRING: u32 = 0x0000_0000;
const MF_GRAYED: u32 = 0x0000_0001;
const MF_SEPARATOR: u32 = 0x0000_0800;
const TPM_LEFTALIGN: u32 = 0x0000;
const TPM_RIGHTBUTTON: u32 = 0x0002;

const ID_STATUS: usize = 0;
const ID_OPEN_LOG: usize = 1;
const ID_OPEN_DATA: usize = 2;
const ID_EXIT: usize = 3;

const TIMER_ID: usize = 1;
const SW_SHOWNORMAL: i32 = 1;

fn wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

/// 弹出托盘菜单
unsafe fn popup_menu(hwnd: HWND, tip: &str) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    // 先把所有菜单文本准备好，再一次性 AppendMenuW
    let status = wide(tip);
    let open_log = wide("打开日志");
    let open_data = wide("打开数据目录");
    let quit = wide("退出 Vxre反作弊");

    AppendMenuW(menu, MF_STRING | MF_GRAYED, ID_STATUS, status.as_ptr());
    AppendMenuW(menu, MF_STRING, ID_OPEN_LOG, open_log.as_ptr());
    AppendMenuW(menu, MF_STRING, ID_OPEN_DATA, open_data.as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    AppendMenuW(menu, MF_STRING, ID_EXIT, quit.as_ptr());

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    // 不 SetForegroundWindow 菜单点外面不会自动收起
    SetForegroundWindow(hwnd);
    TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        std::ptr::null(),
    );
    DestroyMenu(menu);
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAY => {
            let ev = lparam as u32;
            if ev == WM_RBUTTONUP || ev == WM_LBUTTONUP || ev == WM_CONTEXTMENU {
                popup_menu(hwnd, &crate::tray_tip());
            }
            0
        }
        WM_COMMAND => {
            match wparam & 0xFFFF {
                ID_OPEN_LOG => crate::open_log_file(),
                ID_OPEN_DATA => crate::open_data_dir(),
                ID_EXIT => crate::request_exit(),
                _ => {}
            }
            0
        }
        WM_TIMER => {
            if crate::exit_requested() {
                PostQuitMessage(0);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 在后台线程里跑托盘消息循环，直到 `request_exit()` 被调用
pub fn run(tip: String) {
    unsafe {
        let hinstance = GetModuleHandleW(std::ptr::null());

        let class_name = wide("VxreAntiCheatTrayWnd");
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(wnd_proc);
        wc.hInstance = hinstance;
        wc.lpszClassName = class_name.as_ptr();
        RegisterClassW(&wc);

        let title = wide("Vxre反作弊");
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            0, // 不显示，仅用来收托盘回调
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinstance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            crate::log("托盘窗口创建失败，退化为纯后台运行");
            return;
        }

        // 用自身 exe 里嵌的图标（build.rs 把 icon.ico 编成资源 1）
        let exe = std::env::current_exe()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let exe_w = wide(&exe);
        let mut large = std::ptr::null_mut();
        let mut small = std::ptr::null_mut();
        let got = ExtractIconExW(exe_w.as_ptr(), 0, &mut large, &mut small, 1);
        let hicon = if got > 0 && !small.is_null() {
            small
        } else {
            large
        };

        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = hicon;
        let tip_wide = wide(&tip);
        fill_tip(&mut nid.szTip, &tip_wide);
        if Shell_NotifyIconW(NIM_ADD, &nid) != 0 {
            crate::log("托盘图标已挂到通知区");
        } else {
            crate::log("托盘图标挂载失败，继续纯后台运行");
        }

        // 500ms 心跳检查退出标志（菜单点退出 / 主循环收工时都会置位）
        SetTimer(hwnd, TIMER_ID, 500, None);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        Shell_NotifyIconW(NIM_DELETE, &nid);
        if !hicon.is_null() {
            DestroyIcon(hicon);
        }
        crate::log("托盘已退出");
    }
}

/// 填充 NOTIFYICONDATAW 的 szTip（最多 127 个 UTF-16 单元）
fn fill_tip(slot: &mut [u16; 128], src: &[u16]) {
    let n = src.len().min(slot.len() - 1);
    slot[..n].copy_from_slice(&src[..n]);
}

/// 用系统默认程序打开文件 / 目录
pub fn shell_open(path: &Path) {
    let file = wide(&path.to_string_lossy());
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            wide("open").as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}
