package com.luterencai.phiravrenxz;

import android.app.Activity;
import android.graphics.Color;
import android.graphics.Insets;
import android.os.Build;
import android.view.View;
import android.view.WindowInsets;
import android.widget.FrameLayout;

/**
 * 用于承载 {@link QuadSurface}（以及叠在上面的内置网页 WebView）的布局，处理系统栏 / IME 的 insets，
 * 在横屏弹出键盘等场景避免内容被遮挡。
 *
 * <p>必须是 FrameLayout 这类层叠布局：竖排 LinearLayout 会被第一个 MATCH_PARENT 的子 View 吃满高度，
 * 后加的 WebView 只剩 0 高，网页就看不见了。</p>
 */
public class ResizingLayout extends FrameLayout implements View.OnApplyWindowInsetsListener {

    private boolean imeResizeEnabled = true;

    public ResizingLayout(Activity activity) {
        super(activity);
        setBackgroundColor(Color.BLACK);
        setOnApplyWindowInsetsListener(this);
    }

    /** 设置是否响应 IME insets（输入框激活时禁用，避免游戏画面被压缩） */
    public void setImeResizeEnabled(boolean enabled) {
        this.imeResizeEnabled = enabled;
        if (!enabled) {
            // 立即清除 IME padding，恢复全屏
            setPadding(getPaddingLeft(), getPaddingTop(), getPaddingRight(), 0);
        } else {
            // 重新请求 insets 应用
            requestApplyInsets();
        }
    }

    @Override
    public WindowInsets onApplyWindowInsets(View v, WindowInsets insets) {
        if (Build.VERSION.SDK_INT >= 30) {
            Insets imeInsets = insets.getInsets(WindowInsets.Type.ime());
            Insets sysInsets = insets.getInsets(WindowInsets.Type.systemBars());

            int bottomPadding = sysInsets.bottom;
            if (imeResizeEnabled && imeInsets.bottom > 0) {
                bottomPadding = imeInsets.bottom;
            }
            setPadding(
                    sysInsets.left,
                    sysInsets.top,
                    sysInsets.right,
                    bottomPadding
            );
        }
        return insets;
    }
}
