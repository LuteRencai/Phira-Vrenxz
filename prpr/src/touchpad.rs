//! [触摸板游玩] 模式的开关。
//!
//! 开启时（Windows）：
//! - 鼠标指针被钉在窗口客户区正中、光标隐藏；
//! - 鼠标的移动 / 点击 / 滚轮都不再投给游戏（触摸板的轻点、双指滚动因此不会误触）；
//! - 精确式触摸板的每根手指被换算成窗口坐标，当作触摸事件参与判定。
//!
//! 只有开局到结算这段（以及「继续」之后）才会真正进入这个状态，
//! 暂停、退出、回菜单时都会自动还原，不然菜单点不了。

/// 进 / 出触摸板游玩状态。
pub fn set_play_mode(on: bool) {
    #[cfg(target_os = "windows")]
    miniquad::native::windows::set_touchpad_play(on);
    #[cfg(not(target_os = "windows"))]
    let _ = on;
}

/// 当前是不是在触摸板游玩状态（指针被钉在中间）。
pub fn play_mode() -> bool {
    #[cfg(target_os = "windows")]
    {
        miniquad::native::windows::touchpad_play()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}
