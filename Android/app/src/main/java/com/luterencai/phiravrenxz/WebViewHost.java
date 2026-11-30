package com.luterencai.phiravrenxz;

import android.annotation.SuppressLint;
import android.app.Dialog;
import android.graphics.Color;
import android.os.Build;
import android.util.Log;
import android.view.View;
import android.view.ViewGroup;
import android.view.Window;
import android.view.WindowManager;
import android.webkit.JavascriptInterface;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;
import android.widget.Toast;

/**
 * 内置网页宿主：把小游戏里的网页玩法（例如 phiguess）铺在游戏画面之上。
 *
 * <p>用全屏 {@link Dialog} 承载 WebView，而不是直接塞进 Activity 的布局里。
 * 原因是游戏画面是 {@code SurfaceView}，它是一块独立图层；在部分模拟器 / 安卓套壳
 * （腾讯应用宝 Androws 这类）里 Surface 会被合成到窗口之上，同层级的普通 View
 * 就被盖住看不见了。Dialog 是另一个窗口，天然在游戏窗口之上，哪家合成器都成立。</p>
 *
 * <p>数据持久化：WebView 默认把 Cookie / Local Storage 写在应用私有目录 {@code app_webview/}，
 * 进程重启后仍是同一份。</p>
 *
 * <p>关闭方式：网页左上角注入的「← 返回小游戏」胶囊 → {@code pzBridge.postMessage("close")}；
 * 或者系统返回键（{@link MainActivity#onBackPressed()} 里拦截）。</p>
 */
final class WebViewHost {

    private static final String TAG = "PhiraVrenxzWeb";

    /** 注入到页面里的 JS 接口名，必须和 Rust 侧 CHROME_JS 里的 window.pzBridge 一致。 */
    private static final String BRIDGE_NAME = "pzBridge";

    private final MainActivity activity;

    /** 最近一次失败原因，原生侧（游戏内）会把它显示出来，方便在模拟器里定位问题。 */
    private static volatile String lastError = "";
    /** 失败代码（0 正常），JNI 侧只读这个 int，省掉跨语言传字符串。 */
    private static volatile int lastErrorCode = 0;

    static void setError(int code, String msg) {
        lastErrorCode = code;
        lastError = msg == null ? "" : msg;
    }

    static String getLastError() {
        return lastError;
    }

    static int getErrorCode() {
        return lastErrorCode;
    }

    private Dialog dialog;
    private WebView web;
    private String injectJs = "";
    private String loadedUrl;
    private volatile boolean showing;
    private boolean retried;

    WebViewHost(MainActivity activity) {
        this.activity = activity;
    }

    @SuppressLint({"SetJavaScriptEnabled", "AddJavascriptInterface"})
    void show(String url, String js) {
        injectJs = js == null ? "" : js;
        showing = true;
        try {
            if (dialog == null) {
                dialog = createDialog();
            }
            if (web == null) {
                web = createWebView();
                FrameLayout container = new FrameLayout(activity);
                container.setBackgroundColor(Color.rgb(16, 18, 22));
                container.addView(web, new FrameLayout.LayoutParams(
                        FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT));
                dialog.setContentView(container);
            }
            if (!dialog.isShowing()) {
                dialog.show();
            }
            // Dialog 每次 show 后窗口参数可能被重置，铺满一次
            Window w = dialog.getWindow();
            if (w != null) {
                w.setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT);
            }
            web.setVisibility(View.VISIBLE);
            web.requestFocus();
            setError(0, "");

            if (loadedUrl == null || !loadedUrl.equals(url)) {
                loadedUrl = url;
                Log.i(TAG, "loading " + url);
                web.loadUrl(url);
            } else {
                // 同一个页面再次打开：不重新加载，直接补一次脚本（保留页面内状态）
                inject(web);
            }
        } catch (Throwable t) {
            // 模拟器 / 套壳里 WebView 可能整个不可用，别把游戏一起带崩
            Log.e(TAG, "show failed", t);
            showing = false;
            String msg = t.getClass().getSimpleName() + ": " + t.getMessage();
            boolean badToken = t instanceof android.view.WindowManager.BadTokenException;
            setError(badToken ? 2 : 3, "网页启动失败 " + msg);
            // 弹窗 token 失效（Activity 刚重建完）常见，稍等再试一次
            if (!retried && badToken) {
                retried = true;
                new android.os.Handler(android.os.Looper.getMainLooper()).postDelayed(() -> {
                    try {
                        show(url, injectJs);
                    } catch (Throwable ignored) {
                    }
                }, 350);
            }
        }
    }

    void hide() {
        showing = false;
        try {
            if (dialog != null && dialog.isShowing()) {
                dialog.dismiss();
            }
        } catch (Throwable t) {
            Log.w(TAG, "hide failed", t);
        }
        if (web != null) {
            web.setVisibility(View.GONE);
        }
    }

    boolean isShowing() {
        return showing;
    }

    void onResume() {
        if (web != null && showing) {
            web.onResume();
        }
    }

    void onPause() {
        if (web != null) {
            web.onPause();
        }
    }

    void destroy() {
        showing = false;
        try {
            if (dialog != null && dialog.isShowing()) {
                dialog.dismiss();
            }
        } catch (Throwable ignored) {
        }
        dialog = null;
        if (web != null) {
            ViewGroup parent = (ViewGroup) web.getParent();
            if (parent != null) {
                parent.removeView(web);
            }
            web.destroy();
            web = null;
        }
    }

    // ------------------------------------------------------------------

    private Dialog createDialog() {
        Dialog d = new Dialog(activity, android.R.style.Theme_NoTitleBar_Fullscreen);
        Window w = d.getWindow();
        if (w != null) {
            w.setBackgroundDrawableResource(android.R.color.black);
            w.addFlags(WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN
                    | WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            w.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE);
            w.setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT);
        }
        d.setCanceledOnTouchOutside(false);
        // 系统返回键：走 MainActivity.onBackPressed → hideWeb，不要直接 dismiss
        d.setCancelable(false);
        return d;
    }

    private WebView createWebView() {
        WebView view = new WebView(activity);
        view.setBackgroundColor(Color.rgb(16, 18, 22));

        WebSettings settings = view.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setDatabaseEnabled(true);
        settings.setUseWideViewPort(true);
        settings.setLoadWithOverviewMode(true);
        settings.setSupportZoom(false);
        settings.setBuiltInZoomControls(false);
        settings.setDisplayZoomControls(false);
        settings.setMediaPlaybackRequiresUserGesture(false);
        settings.setCacheMode(WebSettings.LOAD_DEFAULT);
        if (Build.VERSION.SDK_INT >= 21) {
            // 站点自己混用 https/http 资源时别被直接拦成白屏
            settings.setMixedContentMode(WebSettings.MIXED_CONTENT_COMPATIBILITY_MODE);
        }

        view.addJavascriptInterface(new Bridge(), BRIDGE_NAME);
        view.setWebViewClient(new WebViewClient() {
            @Override
            public void onPageFinished(WebView v, String url) {
                Log.i(TAG, "finished " + url);
                inject(v);
            }

            @Override
            public void onReceivedError(WebView v, WebResourceRequest request, WebResourceError error) {
                if (request != null && !request.isForMainFrame()) {
                    return;
                }
                String desc = error == null ? "" : String.valueOf(error.getDescription());
                Log.w(TAG, "load error: " + desc);
                setError(4, "网页加载失败 " + desc);
                toastOnUi("网页加载失败：" + desc);
            }

            @Override
            public boolean shouldOverrideUrlLoading(WebView v, WebResourceRequest request) {
                return handleUrl(request.getUrl() == null ? null : request.getUrl().toString());
            }

            @Override
            public boolean shouldOverrideUrlLoading(WebView v, String url) {
                return handleUrl(url);
            }
        });
        return view;
    }

    private void inject(WebView view) {
        if (injectJs == null || injectJs.isEmpty()) {
            return;
        }
        view.evaluateJavascript(injectJs, null);
    }

    /** WebView 回调不在主线程直接弹 Toast，统一转回 UI 线程。 */
    private void toastOnUi(final String msg) {
        activity.runOnUiThread(() -> {
            try {
                Toast.makeText(activity, msg, Toast.LENGTH_LONG).show();
            } catch (Exception ignored) {
            }
        });
    }

    /** 非 http(s) 的链接（外部唤起、支付、下载等）交给系统处理，不在内嵌页里打开。 */
    private boolean handleUrl(String url) {
        if (url == null) {
            return false;
        }
        if (url.startsWith("http://") || url.startsWith("https://") || url.startsWith("about:")) {
            return false;
        }
        try {
            activity.openUrl(url);
        } catch (Exception e) {
            Log.w(TAG, "openUrl failed: " + url, e);
        }
        return true;
    }

    /** 页面里 window.pzBridge.postMessage("close") 的落点（回调在 WebView 的后台线程）。 */
    private final class Bridge {
        @JavascriptInterface
        public void postMessage(String message) {
            if ("close".equals(message)) {
                activity.runOnUiThread(WebViewHost.this::hide);
            }
        }
    }
}
