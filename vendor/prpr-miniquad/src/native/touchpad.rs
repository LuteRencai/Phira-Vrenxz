//! 精确式触摸板（Windows Precision Touchpad）原始输入。
//!
//! 精确式触摸板在 HID 上是 Digitizer(0x0D) / TouchPad(0x05) 集合：
//! 每根手指是一个 Link Collection，里面带 Tip Switch(0x42)、Contact ID(0x51)、
//! X(0x30)、Y(0x31)。这里用 Raw Input（WM_INPUT 里 `RIM_TYPEHID` 那种）把整份
//! HID 报告拿下来，用 `HidP_*` 解析成「每根手指的 0..1 归一化坐标 + 是否按下」，
//! 再由 `windows.rs` 换算成窗口客户区像素、当作触摸事件送进引擎。
//!
//! 没有任何精确式触摸板、或者注册失败时，所有函数都会安静地返回空，
//! 不影响原来的鼠标 / 触屏 / 键盘输入路径。

use std::sync::Mutex;

use winapi::ctypes::c_void;

use winapi::shared::minwindef::UINT;
use winapi::shared::windef::HWND;
use winapi::um::winuser::{
    GetRawInputDeviceInfoW, RegisterRawInputDevices, RAWINPUTDEVICE, RIDEV_INPUTSINK,
    RIDI_PREPARSEDDATA,
};

/// 触摸板在 HID 上的用法：Usage Page 0x0D（Digitizer）/ Usage 0x05（Touch Pad）
const HID_USAGE_PAGE_DIGITIZER: u16 = 0x0D;
const HID_USAGE_TOUCHPAD: u16 = 0x05;

const HIDP_STATUS_SUCCESS: i32 = 0x0011_0000;

/// HIDP_CAPS（hidpi.h）。全是 u16，布局照抄头文件，共 60 字节。
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct HidCaps {
    usage: u16,
    usage_page: u16,
    input_report_len: u16,
    output_report_len: u16,
    feature_report_len: u16,
    reserved: [u16; 17],
    number_link_collection_nodes: u16,
    number_input_button_caps: u16,
    number_input_value_caps: u16,
    number_input_data_indices: u16,
    number_output_button_caps: u16,
    number_output_value_caps: u16,
    number_output_data_indices: u16,
    number_feature_button_caps: u16,
    number_feature_value_caps: u16,
    number_feature_data_indices: u16,
}

/// HIDP_VALUE_CAPS（hidpi.h）。末尾是个 union，两种写法头两个字节分别
/// 是 UsageMin / Usage，所以这里统一按 usage_min 读，省掉 union 分支。
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct HidValueCaps {
    usage_page: u16,
    report_id: u8,
    is_alias: u8,
    bit_field: u16,
    link_collection: u16,
    link_usage: u16,
    link_usage_page: u16,
    is_range: u8,
    is_string_range: u8,
    is_designator_range: u8,
    is_absolute: u8,
    has_null: u8,
    reserved: u8,
    bit_size: u16,
    report_count: u16,
    reserved2: [u16; 5],
    units_exp: u32,
    units: u32,
    logical_min: i32,
    logical_max: i32,
    physical_min: i32,
    physical_max: i32,
    // union { Range{UsageMin..} / NotRange{Usage..} }
    usage_min: u16,
    usage_max: u16,
    string_min: u16,
    string_max: u16,
    designator_min: u16,
    designator_max: u16,
    data_index_min: u16,
    data_index_max: u16,
}

#[link(name = "hid")]
extern "system" {
    fn HidP_GetCaps(preparsed: *const c_void, caps: *mut HidCaps) -> i32;
    fn HidP_GetValueCaps(
        report_type: i32,
        caps: *mut HidValueCaps,
        len: *mut u16,
        preparsed: *const c_void,
    ) -> i32;
    fn HidP_GetUsageValue(
        report_type: i32,
        usage_page: u16,
        link_collection: u16,
        usage: u16,
        value: *mut u32,
        preparsed: *const c_void,
        report: *const u8,
        report_len: u32,
    ) -> i32;
    fn HidP_GetUsages(
        report_type: i32,
        usage_page: u16,
        link_collection: u16,
        usage_list: *mut u16,
        usage_len: *mut u32,
        preparsed: *const c_void,
        report: *const u8,
        report_len: u32,
    ) -> i32;
}

/// 一根手指的两条轴的逻辑量程（用来把原始值归一化到 0..1）。
#[derive(Clone, Copy)]
struct Axes {
    link: u16,
    x: (f32, f32),
    y: (f32, f32),
}

struct Device {
    preparsed: Vec<u8>,
    contacts: Vec<Axes>,
}

impl Device {
    fn empty() -> Self {
        Self {
            preparsed: Vec::new(),
            contacts: Vec::new(),
        }
    }
}

/// 送出去的一根手指事件。`phase`：0 = 按下、1 = 移动/按住、2 = 抬起。
pub struct Ev {
    pub id: u32,
    pub phase: u8,
    pub x: f32,
    pub y: f32,
}

static DEVICES: Mutex<Vec<(isize, Device)>> = Mutex::new(Vec::new());
/// 上一次报告里各手指的状态：id → (x, y, 是否按住)
static LAST: Mutex<Vec<(u32, f32, f32, bool)>> = Mutex::new(Vec::new());

/// 把触摸板注册成 Raw Input 设备（只收 Digitizer/TouchPad 这个集合）。
/// 返回是否注册成功；没有精确式触摸板的机器上会返回 false，但不会报错。
pub fn register(hwnd: HWND) -> bool {
    let dev = RAWINPUTDEVICE {
        usUsagePage: HID_USAGE_PAGE_DIGITIZER,
        usUsage: HID_USAGE_TOUCHPAD,
        // INPUTSINK：窗口在前台就能收到；不抢别人的数据，只是旁路一份给我们
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: hwnd,
    };
    unsafe {
        RegisterRawInputDevices(
            &dev,
            (std::mem::size_of_val(&dev) / std::mem::size_of::<RAWINPUTDEVICE>()) as UINT,
            std::mem::size_of::<RAWINPUTDEVICE>() as UINT,
        ) != 0
    }
}

unsafe fn load_device(hdevice: isize) -> Device {
    let mut len: UINT = 0;
    GetRawInputDeviceInfoW(
        hdevice as _,
        RIDI_PREPARSEDDATA,
        std::ptr::null_mut(),
        &mut len,
    );
    if len == 0 {
        return Device::empty();
    }
    let mut preparsed = vec![0u8; len as usize];
    let got = GetRawInputDeviceInfoW(
        hdevice as _,
        RIDI_PREPARSEDDATA,
        preparsed.as_mut_ptr() as *mut c_void,
        &mut len,
    );
    if got == 0 || got == UINT::MAX {
        return Device::empty();
    }
    preparsed.truncate(len as usize);

    let prep = preparsed.as_ptr() as *const c_void;
    let mut caps = HidCaps::default();
    if HidP_GetCaps(prep, &mut caps) != HIDP_STATUS_SUCCESS {
        return Device::empty();
    }
    let n = caps.number_input_value_caps as usize;
    if n == 0 {
        return Device::empty();
    }
    let mut vcaps = vec![HidValueCaps::default(); n];
    let mut count = n as u16;
    if HidP_GetValueCaps(0, vcaps.as_mut_ptr(), &mut count, prep) != HIDP_STATUS_SUCCESS {
        return Device::empty();
    }

    // 按 Link Collection（= 一根手指的槽位）把 X / Y 两条轴配成对
    let mut grouped: Vec<(u16, Option<(f32, f32)>, Option<(f32, f32)>)> = Vec::new();
    for cap in vcaps.iter().take(count as usize) {
        if cap.bit_size == 0 || cap.logical_max <= cap.logical_min {
            continue;
        }
        // 只要 Generic Desktop 的 X(0x30) / Y(0x31)
        if cap.usage_page != 0x01 {
            continue;
        }
        let range = (cap.logical_min as f32, cap.logical_max as f32);
        let slot = match grouped.iter().position(|it| it.0 == cap.link_collection) {
            Some(i) => &mut grouped[i],
            None => {
                grouped.push((cap.link_collection, None, None));
                grouped.last_mut().unwrap()
            }
        };
        match cap.usage_min {
            0x30 => slot.1 = Some(range),
            0x31 => slot.2 = Some(range),
            _ => {}
        }
    }

    let contacts = grouped
        .into_iter()
        .filter_map(|(link, x, y)| Some(Axes { link, x: x?, y: y? }))
        .collect::<Vec<_>>();

    Device { preparsed, contacts }
}

/// 取一台设备的解析信息（preparsed + 每根手指的轴量程）。
/// 第一次见到这台设备时解析并缓存；preparsed 很小，按报告拷一份出来，
/// 免得解析过程中还握着锁、或者拿到会被 Vec 重分配弄失效的指针。
fn snapshot(hdevice: isize) -> Option<(Vec<u8>, Vec<Axes>)> {
    let mut devices = DEVICES.lock().unwrap();
    if !devices.iter().any(|it| it.0 == hdevice) {
        let dev = unsafe { load_device(hdevice) };
        devices.push((hdevice, dev));
    }
    let dev = devices.iter().find(|it| it.0 == hdevice)?;
    if dev.1.contacts.is_empty() {
        return None;
    }
    Some((dev.1.preparsed.clone(), dev.1.contacts.clone()))
}

/// 解析一份 HID 输入报告，返回这一帧要投递的手指事件。
pub fn handle_report(hdevice: isize, report: &[u8]) -> Vec<Ev> {
    if report.len() < 2 {
        return Vec::new();
    }
    let Some((preparsed, contacts)) = snapshot(hdevice) else {
        return Vec::new();
    };
    let prep = preparsed.as_ptr() as *const c_void;
    let report_len = report.len() as u32;

    let mut now: Vec<(u32, f32, f32, bool)> = Vec::new();
    for axes in &contacts {
        let mut raw_x = 0u32;
        let mut raw_y = 0u32;
        let ok_x = unsafe {
            HidP_GetUsageValue(
                0,
                0x01,
                axes.link,
                0x30,
                &mut raw_x,
                prep,
                report.as_ptr(),
                report_len,
            )
        } == HIDP_STATUS_SUCCESS;
        let ok_y = unsafe {
            HidP_GetUsageValue(
                0,
                0x01,
                axes.link,
                0x31,
                &mut raw_y,
                prep,
                report.as_ptr(),
                report_len,
            )
        } == HIDP_STATUS_SUCCESS;
        if !ok_x || !ok_y {
            // 这个槽位这一帧没有坐标，当作这一帧不存在
            continue;
        }

        // Tip Switch（手指是否真的贴着板面）；拿不到就当按下（只要有坐标就算）
        let mut usage_buf = [0u16; 16];
        let mut usage_len = usage_buf.len() as u32;
        let ok_tip = unsafe {
            HidP_GetUsages(
                0,
                HID_USAGE_PAGE_DIGITIZER,
                axes.link,
                usage_buf.as_mut_ptr(),
                &mut usage_len,
                prep,
                report.as_ptr(),
                report_len,
            )
        } == HIDP_STATUS_SUCCESS;
        let down = if ok_tip {
            usage_buf[..(usage_len as usize).min(usage_buf.len())].contains(&0x42)
        } else {
            true
        };

        // Contact ID：拿不到就用槽位号当 id
        let mut contact = 0u32;
        let ok_id = unsafe {
            HidP_GetUsageValue(
                0,
                HID_USAGE_PAGE_DIGITIZER,
                axes.link,
                0x51,
                &mut contact,
                prep,
                report.as_ptr(),
                report_len,
            )
        } == HIDP_STATUS_SUCCESS;
        let id = if ok_id { contact & 0xff } else { axes.link as u32 };

        let nx = ((raw_x as f32 - axes.x.0) / (axes.x.1 - axes.x.0)).clamp(0., 1.);
        let ny = ((raw_y as f32 - axes.y.0) / (axes.y.1 - axes.y.0)).clamp(0., 1.);
        now.push((id, nx, ny, down));
    }

    // 和上一帧比较，得出按下 / 移动 / 抬起
    let mut last = LAST.lock().unwrap();
    let mut evs = Vec::with_capacity(now.len() + last.len());
    for &(id, x, y, down) in &now {
        let prev = last.iter().find(|it| it.0 == id).map(|it| it.3);
        let phase = match (prev, down) {
            (Some(true), true) => 1,
            (_, true) => 0,
            (Some(true), false) => 2,
            _ => continue,
        };
        evs.push(Ev { id, phase, x, y });
    }
    // 这一帧里直接消失的手指，补一个抬起（位置用最后已知的）
    for &(id, x, y, down) in last.iter() {
        if down && !now.iter().any(|it| it.0 == id) {
            evs.push(Ev {
                id,
                phase: 2,
                x,
                y,
            });
        }
    }
    *last = now;
    evs
}

/// 窗口失焦 / 暂停时，把所有还按着的手指抬起来，免得判定线一直挂着手。
pub fn release_all() -> Vec<Ev> {
    let mut last = LAST.lock().unwrap();
    let evs = last
        .iter()
        .filter(|it| it.3)
        .map(|&(id, x, y, _)| Ev {
            id,
            phase: 2,
            x,
            y,
        })
        .collect::<Vec<_>>();
    *last = Vec::new();
    evs
}
