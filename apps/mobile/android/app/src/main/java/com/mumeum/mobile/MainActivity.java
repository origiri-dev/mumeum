package com.mumeum.mobile;

import android.app.NativeActivity;
import android.graphics.Color;
import android.graphics.Insets;
import android.os.Build;
import android.os.Bundle;
import android.view.View;
import android.view.Window;
import android.view.WindowInsets;

public class MainActivity extends NativeActivity {
    private volatile float topDp = 0f;
    private volatile float bottomDp = 0f;
    private volatile float imeDp = 0f;

    private static native void nativeOnInsetsChanged(float topDp, float bottomDp, float imeDp);

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        Window window = getWindow();
        window.setStatusBarColor(Color.TRANSPARENT);
        window.setNavigationBarColor(Color.TRANSPARENT);

        if (Build.VERSION.SDK_INT >= 30) {
            window.setDecorFitsSystemWindows(false);
        } else {
            @SuppressWarnings("deprecation")
            int flags = View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION;
            window.getDecorView().setSystemUiVisibility(flags);
        }

        View decor = window.getDecorView();
        decor.setOnApplyWindowInsetsListener((view, insets) -> {
            float density = getResources().getDisplayMetrics().density;
            if (density <= 0f) {
                density = 1f;
            }
            if (Build.VERSION.SDK_INT >= 30) {
                Insets sys = insets.getInsets(
                    WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout()
                );
                Insets ime = insets.getInsets(WindowInsets.Type.ime());
                topDp = sys.top / density;
                bottomDp = sys.bottom / density;
                imeDp = Math.max(0f, ime.bottom / density);
            } else {
                @SuppressWarnings("deprecation")
                int topPx = insets.getSystemWindowInsetTop();
                @SuppressWarnings("deprecation")
                int bottomPx = insets.getSystemWindowInsetBottom();
                topDp = topPx / density;
                bottomDp = bottomPx / density;
                imeDp = 0f;
            }
            try {
                nativeOnInsetsChanged(topDp, bottomDp, imeDp);
            } catch (UnsatisfiedLinkError ignored) {
                // Native library not loaded yet; Rust queries getSafeAreaInsetsDp() on startup.
            }
            return view.onApplyWindowInsets(insets);
        });
        decor.requestApplyInsets();
    }

    public float[] getSafeAreaInsetsDp() {
        return new float[] { topDp, bottomDp, imeDp };
    }
}
