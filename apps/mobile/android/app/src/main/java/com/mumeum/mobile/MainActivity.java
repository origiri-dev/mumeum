package com.mumeum.mobile;

import android.Manifest;
import android.app.NativeActivity;
import android.content.ClipData;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Color;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.view.View;
import android.view.ViewTreeObserver;
import android.view.Window;
import android.view.WindowInsets;

public class MainActivity extends NativeActivity {
    private static final int REQUEST_PICK_FOLDER = 1001;
    private static final int REQUEST_STORAGE_PERMISSION = 1002;

    private volatile float topDp = 0f;
    private volatile float bottomDp = 0f;
    private volatile float imeDp = 0f;
    private volatile boolean firstFrameRendered = false;

    private static native void nativeOnInsetsChanged(float topDp, float bottomDp, float imeDp);
    private static native void nativeOnFolderPicked(String uri);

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

        final View content = findViewById(android.R.id.content);
        if (content != null) {
            content.getViewTreeObserver().addOnPreDrawListener(new ViewTreeObserver.OnPreDrawListener() {
                @Override
                public boolean onPreDraw() {
                    if (firstFrameRendered) {
                        content.getViewTreeObserver().removeOnPreDrawListener(this);
                        return true;
                    }
                    return false;
                }
            });
        }
        new Handler(Looper.getMainLooper()).postDelayed(() -> firstFrameRendered = true, 800);
    }

    public void markFirstFrameRendered() {
        firstFrameRendered = true;
    }

    public float[] getSafeAreaInsetsDp() {
        return new float[] { topDp, bottomDp, imeDp };
    }

    private void saveCopyToDownloads(java.io.File src, String mime) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            return;
        }
        try {
            android.content.ContentResolver resolver = getContentResolver();
            // Remove any prior copy we own so the name stays exact instead of becoming (1).
            resolver.delete(
                android.provider.MediaStore.Downloads.EXTERNAL_CONTENT_URI,
                android.provider.MediaStore.MediaColumns.DISPLAY_NAME + "=?",
                new String[] { src.getName() }
            );
            android.content.ContentValues values = new android.content.ContentValues();
            values.put(android.provider.MediaStore.MediaColumns.DISPLAY_NAME, src.getName());
            values.put(android.provider.MediaStore.MediaColumns.MIME_TYPE, mime);
            values.put(android.provider.MediaStore.MediaColumns.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS);
            Uri dstUri = resolver.insert(android.provider.MediaStore.Downloads.EXTERNAL_CONTENT_URI, values);
            if (dstUri == null) {
                return;
            }
            try (java.io.InputStream in = new java.io.FileInputStream(src);
                 java.io.OutputStream out = resolver.openOutputStream(dstUri)) {
                if (out == null) {
                    return;
                }
                byte[] buf = new byte[8192];
                int n;
                while ((n = in.read(buf)) != -1) {
                    out.write(buf, 0, n);
                }
            }
        } catch (Throwable ignored) {
        }
    }

    /** Opens the system share sheet for a file under {@code <filesDir>/.mumeum-mobile/perf/} or {@code <filesDir>/perf/}. */
    public void shareFile(String path, String mime) {
        runOnUiThread(() -> {
            try {
                java.io.File src = new java.io.File(path);
                if (!src.isFile()) {
                    android.widget.Toast.makeText(
                        this,
                        "Share failed: file not found: " + path,
                        android.widget.Toast.LENGTH_LONG
                    ).show();
                    return;
                }
                saveCopyToDownloads(src, mime);
                String name = src.getName();
                Uri uri = Uri.parse("content://" + PerfFileProvider.AUTHORITY + "/perf/" + Uri.encode(name));
                Intent send = new Intent(Intent.ACTION_SEND);
                send.setType(mime);
                send.putExtra(Intent.EXTRA_STREAM, uri);
                send.setClipData(ClipData.newRawUri(name, uri));
                send.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
                Intent chooser = Intent.createChooser(send, "Share performance report");
                chooser.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
                startActivity(chooser);
            } catch (Throwable t) {
                // Surface the failure on screen: a silent failure is undiagnosable on-device.
                android.widget.Toast.makeText(
                    this,
                    "Share failed: " + t,
                    android.widget.Toast.LENGTH_LONG
                ).show();
            }
        });
    }

    public boolean hasAllFilesAccess() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            return Environment.isExternalStorageManager();
        }
        return checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE)
            == PackageManager.PERMISSION_GRANTED;
    }

    public void requestAllFilesAccess() {
        runOnUiThread(() -> {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                try {
                    startActivity(new Intent(
                        Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION,
                        Uri.parse("package:" + getPackageName())
                    ));
                } catch (Throwable ignored) {
                    startActivity(new Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION));
                }
            } else {
                requestPermissions(
                    new String[] {
                        Manifest.permission.READ_EXTERNAL_STORAGE,
                        Manifest.permission.WRITE_EXTERNAL_STORAGE,
                    },
                    REQUEST_STORAGE_PERMISSION
                );
            }
        });
    }

    @SuppressWarnings("deprecation")
    public void pickFolder() {
        runOnUiThread(() -> startActivityForResult(
            new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE),
            REQUEST_PICK_FOLDER
        ));
    }

    @SuppressWarnings("deprecation")
    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == REQUEST_PICK_FOLDER && resultCode == RESULT_OK && data != null) {
            Uri uri = data.getData();
            if (uri != null) {
                try {
                    nativeOnFolderPicked(uri.toString());
                } catch (UnsatisfiedLinkError ignored) {
                }
            }
        }
    }
}
