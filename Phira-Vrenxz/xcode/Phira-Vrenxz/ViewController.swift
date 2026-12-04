import UIKit

// Declare the Rust entry point (#[no_mangle] pub extern "C" fn quad_main())
@_silgen_name("quad_main")
func quad_main()

/// 成绩图导出后的系统分享面板（Rust 侧 `share::ios_share` 调这里）。
///
/// Rust 只会在生成好 PNG 之后喊一次；本函数自己切回主线程，从当前最顶层的
/// 控制器弹出 `UIActivityViewController`（iPad 上补 popover 锚点，否则会崩）。
@_cdecl("phira_share_image")
public func phiraShareImage(_ path: UnsafePointer<CChar>?) {
    guard let path = path else { return }
    let file = String(cString: path)
    DispatchQueue.main.async {
        guard let scene = UIApplication.shared.connectedScenes
            .compactMap({ $0 as? UIWindowScene })
            .first(where: { $0.activationState == .foregroundActive })
            ?? UIApplication.shared.connectedScenes.compactMap({ $0 as? UIWindowScene }).first,
            let window = scene.windows.first(where: { $0.isKeyWindow }) ?? scene.windows.first
        else { return }
        var top = window.rootViewController
        while let presented = top?.presentedViewController {
            top = presented
        }
        guard let host = top, host.view.window != nil else { return }

        let url = URL(fileURLWithPath: file)
        let sheet = UIActivityViewController(activityItems: [url], applicationActivities: nil)
        if let pop = sheet.popoverPresentationController {
            pop.sourceView = host.view
            pop.sourceRect = CGRect(x: host.view.bounds.midX, y: host.view.bounds.midY, width: 0, height: 0)
            pop.permittedArrowDirections = []
        }
        host.present(sheet, animated: true, completion: nil)
    }
}

class ViewController: UIViewController {
    private var started = false

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        guard !started else { return }
        started = true
        // quad_main() blocks forever running the game loop,
        // so it must run on a background thread.
        DispatchQueue.global(qos: .userInteractive).async {
            quad_main()
        }
    }

    // Force landscape orientation for the rhythm game
    override var shouldAutorotate: Bool { true }
    override var supportedInterfaceOrientations: UIInterfaceOrientationMask {
        .landscape
    }
    override var preferredInterfaceOrientationForPresentation: UIInterfaceOrientation {
        .landscapeRight
    }
    override var prefersStatusBarHidden: Bool { true }
}
