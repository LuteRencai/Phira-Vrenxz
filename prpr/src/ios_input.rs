//! iOS 原生输入弹窗。
//!
//! 不再用 `inputbox` 自带的 `IOS` 后端：它在 iOS 上只认 `connectedScenes → keyWindow`，
//! 而 miniquad 自己 `initWithFrame` 建出来的 window 不一定挂在 scene 上，结果就是
//! `get_top_view_controller()` 返回 None（或拿到一个不在任何可见 window 里的控制器），
//! 弹窗**根本看不到**。这里改成：
//! 1. 先遍历 `UIApplication.windows()` 找可用的 window（key window / 未隐藏且带 rootViewController），
//! 2. 再退到 `connectedScenes` 里的 `UIWindowScene`，
//! 3. 拿到后 `makeKeyAndVisible` 再从自带 rootViewController 链上最顶层控制器 present，
//! 4. present 完成后再把 textField 设成第一响应者，确保键盘弹出来。
#![cfg(target_os = "ios")]

use std::ptr::NonNull;
use std::sync::{Arc, Mutex};

use block2::StackBlock;
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_foundation::NSString;
use objc2_ui_kit::{
    UIAlertAction, UIAlertActionStyle, UIAlertController, UIAlertControllerStyle, UIApplication, UITextField, UITextInputTraits, UIWindow,
    UIWindowScene,
};

pub struct Request {
    pub title: String,
    pub prompt: Option<String>,
    pub text: String,
    pub secure: bool,
    pub ok: String,
    pub cancel: String,
}

fn visible_window(app: &UIApplication) -> Option<Retained<UIWindow>> {
    #[allow(deprecated)]
    let windows = app.windows();
    #[allow(deprecated)]
    {
        if let Some(w) = windows.iter().find(|w| w.isKeyWindow()) {
            return Some(w);
        }
        if let Some(w) = windows.iter().find(|w| !w.isHidden() && w.rootViewController().is_some()) {
            return Some(w);
        }
    }
    let scenes = app.connectedScenes();
    for scene in scenes.iter() {
        if let Ok(scene) = scene.downcast::<UIWindowScene>() {
            let windows = scene.windows();
            if let Some(w) = windows.iter().find(|w| !w.isHidden()) {
                return Some(w);
            }
        }
    }
    None
}

pub fn show(req: Request, cb: impl FnOnce(Option<String>) + Send + 'static) -> Result<(), &'static str> {
    let mtm = MainThreadMarker::new().ok_or("ios input: not on main thread")?;
    let app = UIApplication::sharedApplication(mtm);
    let window = visible_window(&app).ok_or("ios input: no visible UIWindow")?;
    window.makeKeyAndVisible();

    let mut top = window.rootViewController().ok_or("ios input: window has no root view controller")?;
    while let Some(p) = top.presentedViewController() {
        top = p;
    }

    let title = NSString::from_str(&req.title);
    let prompt = req.prompt.as_deref().map(NSString::from_str);
    let alert =
        UIAlertController::alertControllerWithTitle_message_preferredStyle(Some(&title), prompt.as_deref(), UIAlertControllerStyle::Alert, mtm);

    let default = req.text.clone();
    let secure = req.secure;
    alert.addTextFieldWithConfigurationHandler(Some(&StackBlock::new(move |field: NonNull<UITextField>| {
        let field = unsafe { field.as_ref() };
        field.setText(Some(&NSString::from_str(&default)));
        if secure {
            field.setSecureTextEntry(true);
        }
    })));

    let state: Arc<Mutex<Option<Box<dyn FnOnce(Option<String>) + Send>>>> = Arc::new(Mutex::new(Some(Box::new(cb))));

    let cancel_state = Arc::clone(&state);
    let cancel_action = UIAlertAction::actionWithTitle_style_handler(
        Some(&NSString::from_str(&req.cancel)),
        UIAlertActionStyle::Cancel,
        Some(&StackBlock::new(move |_: NonNull<UIAlertAction>| {
            if let Some(cb) = cancel_state.lock().unwrap().take() {
                cb(None);
            }
        })),
        mtm,
    );
    alert.addAction(&cancel_action);

    let ok_state = Arc::clone(&state);
    let ok_alert = alert.clone();
    let ok_action = UIAlertAction::actionWithTitle_style_handler(
        Some(&NSString::from_str(&req.ok)),
        UIAlertActionStyle::Default,
        Some(&StackBlock::new(move |_: NonNull<UIAlertAction>| {
            let text = ok_alert
                .textFields()
                .and_then(|fields| fields.firstObject())
                .and_then(|field| field.text())
                .map(|s| s.to_string())
                .unwrap_or_default();
            if let Some(cb) = ok_state.lock().unwrap().take() {
                cb(Some(text));
            }
        })),
        mtm,
    );
    alert.addAction(&ok_action);

    let focus_alert = alert.clone();
    top.presentViewController_animated_completion(
        &alert,
        true,
        Some(&StackBlock::new(move || {
            // 弹窗出现后再抢焦点，键盘才会自己弹出来
            if let Some(field) = focus_alert.textFields().and_then(|fields| fields.firstObject()) {
                let _: bool = unsafe { objc2::msg_send![&*field, becomeFirstResponder] };
            }
        })),
    );
    Ok(())
}
