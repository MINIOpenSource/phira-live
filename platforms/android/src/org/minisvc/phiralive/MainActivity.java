package org.minisvc.phiralive;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.ParcelFileDescriptor;
import android.provider.DocumentsContract;
import android.provider.OpenableColumns;
import android.util.DisplayMetrics;
import android.util.Log;
import android.view.Display;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.view.inputmethod.InputMethodManager;

import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;

import quad_native.QuadNative;

class QuadSurface
    extends SurfaceView
    implements View.OnTouchListener, View.OnKeyListener, SurfaceHolder.Callback {

    public QuadSurface(Context context) {
        super(context);
        getHolder().addCallback(this);
        setFocusable(true);
        setFocusableInTouchMode(true);
        requestFocus();
        setOnTouchListener(this);
        setOnKeyListener(this);
    }

    @Override
    public void surfaceCreated(SurfaceHolder holder) {
        QuadNative.surfaceOnSurfaceCreated(holder.getSurface());
    }

    @Override
    public void surfaceDestroyed(SurfaceHolder holder) {
        QuadNative.surfaceOnSurfaceDestroyed(holder.getSurface());
    }

    @Override
    public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
        QuadNative.surfaceOnSurfaceChanged(holder.getSurface(), width, height);
    }

    @Override
    public boolean onTouch(View v, MotionEvent event) {
        int pointerCount = event.getPointerCount();
        int action = event.getActionMasked();
        long time = event.getEventTime();
        switch (action) {
            case MotionEvent.ACTION_MOVE: {
                for (int i = 0; i < pointerCount; i++) {
                    QuadNative.surfaceOnTouch(event.getPointerId(i), 0, event.getX(i), event.getY(i), time);
                }
                break;
            }
            case MotionEvent.ACTION_UP: {
                QuadNative.surfaceOnTouch(event.getPointerId(0), 1, event.getX(0), event.getY(0), time);
                break;
            }
            case MotionEvent.ACTION_DOWN: {
                QuadNative.surfaceOnTouch(event.getPointerId(0), 2, event.getX(0), event.getY(0), time);
                break;
            }
            case MotionEvent.ACTION_POINTER_UP: {
                int idx = event.getActionIndex();
                QuadNative.surfaceOnTouch(event.getPointerId(idx), 1, event.getX(idx), event.getY(idx), time);
                break;
            }
            case MotionEvent.ACTION_POINTER_DOWN: {
                int idx = event.getActionIndex();
                QuadNative.surfaceOnTouch(event.getPointerId(idx), 2, event.getX(idx), event.getY(idx), time);
                break;
            }
            case MotionEvent.ACTION_CANCEL: {
                for (int i = 0; i < pointerCount; i++) {
                    QuadNative.surfaceOnTouch(event.getPointerId(i), 3, event.getX(i), event.getY(i), time);
                }
                break;
            }
            default:
                break;
        }
        return true;
    }

    @SuppressWarnings("deprecation")
    @Override
    public boolean onKey(View v, int keyCode, KeyEvent event) {
        if (event.getAction() == KeyEvent.ACTION_DOWN && keyCode != 0) {
            QuadNative.surfaceOnKeyDown(keyCode);
        }
        if (event.getAction() == KeyEvent.ACTION_UP && keyCode != 0) {
            QuadNative.surfaceOnKeyUp(keyCode);
        }
        if (event.getAction() == KeyEvent.ACTION_UP || event.getAction() == KeyEvent.ACTION_MULTIPLE) {
            int character = event.getUnicodeChar();
            if (character == 0) {
                String characters = event.getCharacters();
                if (characters != null && !characters.isEmpty()) {
                    character = characters.charAt(0);
                }
            }
            if (character != 0) {
                QuadNative.surfaceOnCharacter(character);
            }
        }
        return true;
    }

    public Surface getNativeSurface() {
        return getHolder().getSurface();
    }
}

public class MainActivity extends Activity {
    private static final String TAG = "PhiraLive";
    private static final int REQ_CHOOSE_FILE = 1001;
    private static final int REQ_EXPORT_FILE = 1002;

    private QuadSurface view;
    private static boolean sLibsLoaded = false;

    public void showFatalError(final String msg) {
        runOnUiThread(() -> {
            try {
                new android.app.AlertDialog.Builder(this)
                    .setTitle("Phira Live 启动错误")
                    .setMessage(msg != null ? msg : "Unknown error")
                    .setPositiveButton("确定", (d, w) -> finish())
                    .setCancelable(false)
                    .show();
            } catch (Throwable ignored) {}
        });
    }

    @Override
    public void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        requestWindowFeature(Window.FEATURE_NO_TITLE);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        enableHighRefreshRate();

        try {
            if (!sLibsLoaded) {
                System.loadLibrary("c++_shared");
                System.loadLibrary("phira");
                sLibsLoaded = true;
            }
            moe.mivik.inputbox.InputBox.setActivity(this);
            QuadNative.initializeContext(this);
            QuadNative.initializeEnvironment();
            QuadNative.setDataPath(getFilesDir().getAbsolutePath());
            QuadNative.setTempDir(getCacheDir().getAbsolutePath());
            DisplayMetrics dm = getResources().getDisplayMetrics();
            QuadNative.setDpi(dm.densityDpi);

            view = new QuadSurface(this);
            setContentView(view);

            setFullScreen(true);
            QuadNative.activityOnCreate(this);
        } catch (Throwable t) {
            Log.e(TAG, "onCreate failed", t);
            StringBuilder sb = new StringBuilder();
            sb.append(t.toString()).append("\n");
            for (StackTraceElement e : t.getStackTrace()) {
                sb.append("  at ").append(e.toString()).append("\n");
            }
            showFatalError(sb.toString());
        }
    }

    private void enableHighRefreshRate() {
        try {
            Display display = (Build.VERSION.SDK_INT >= 30) ? getDisplay() : getWindowManager().getDefaultDisplay();
            if (display == null) return;
            Display.Mode[] modes = display.getSupportedModes();
            Display.Mode best = null;
            for (Display.Mode m : modes) {
                if (best == null || m.getRefreshRate() > best.getRefreshRate()) {
                    best = m;
                }
            }
            if (best != null) {
                WindowManager.LayoutParams lp = getWindow().getAttributes();
                lp.preferredDisplayModeId = best.getModeId();
                getWindow().setAttributes(lp);
            }
        } catch (Throwable t) {
            Log.w(TAG, "enableHighRefreshRate failed", t);
        }
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (!sLibsLoaded) return;
        setFullScreen(true);
        QuadNative.activityOnResume();
        QuadNative.prprActivityOnResume();
    }

    @Override
    protected void onPause() {
        super.onPause();
        if (!sLibsLoaded) return;
        QuadNative.prprActivityOnPause();
        QuadNative.activityOnPause();
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        if (!sLibsLoaded) return;
        QuadNative.activityOnDestroy();
        QuadNative.releaseContext();
        QuadNative.prprActivityOnDestroy();
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) {
            setFullScreen(true);
        }
    }

    public void setFullScreen(final boolean fullscreen) {
        runOnUiThread(() -> {
            try {
                if (Build.VERSION.SDK_INT >= 28) {
                    getWindow().getAttributes().layoutInDisplayCutoutMode =
                        WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
                }
                if (Build.VERSION.SDK_INT >= 30) {
                    getWindow().setDecorFitsSystemWindows(!fullscreen);
                    WindowInsetsController ctrl = getWindow().getInsetsController();
                    if (ctrl != null) {
                        if (fullscreen) {
                            ctrl.hide(WindowInsets.Type.statusBars() | WindowInsets.Type.navigationBars());
                            ctrl.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                        } else {
                            ctrl.show(WindowInsets.Type.statusBars() | WindowInsets.Type.navigationBars());
                        }
                    }
                } else {
                    @SuppressWarnings("deprecation")
                    int flags = fullscreen
                        ? (View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                            | View.SYSTEM_UI_FLAG_FULLSCREEN
                            | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                            | View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                            | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                            | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN)
                        : 0;
                    getWindow().getDecorView().setSystemUiVisibility(flags);
                }
            } catch (Throwable t) {
                Log.w(TAG, "setFullScreen failed", t);
            }
        });
    }

    public void showKeyboard(final boolean show) {
        runOnUiThread(() -> {
            InputMethodManager imm = (InputMethodManager) getSystemService(Context.INPUT_METHOD_SERVICE);
            if (imm == null || view == null) return;
            if (show) {
                view.requestFocus();
                imm.showSoftInput(view, InputMethodManager.SHOW_IMPLICIT);
            } else {
                imm.hideSoftInputFromWindow(view.getWindowToken(), 0);
            }
        });
    }

    public void chooseFile() {
        runOnUiThread(() -> {
            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType("*/*");
            startActivityForResult(intent, REQ_CHOOSE_FILE);
        });
    }

    public void showExportDialog(final String suggestedName) {
        runOnUiThread(() -> {
            Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType("application/octet-stream");
            intent.putExtra(Intent.EXTRA_TITLE, suggestedName);
            startActivityForResult(intent, REQ_EXPORT_FILE);
        });
    }

    public void deleteUri(final Uri uri) {
        try {
            DocumentsContract.deleteDocument(getContentResolver(), uri);
        } catch (Throwable t) {
            Log.w(TAG, "deleteUri failed", t);
        }
    }

    public void openUrl(final String url) {
        runOnUiThread(() -> {
            try {
                Intent intent = new Intent(Intent.ACTION_VIEW, Uri.parse(url));
                startActivity(intent);
            } catch (Throwable t) {
                Log.w(TAG, "openUrl failed", t);
            }
        });
    }

    public void copy(final String data) {
        runOnUiThread(() -> {
            try {
                android.content.ClipboardManager cm = (android.content.ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
                if (cm != null) {
                    cm.setPrimaryClip(android.content.ClipData.newPlainText("Phira Live", data));
                }
            } catch (Throwable t) {
                Log.w(TAG, "copy failed", t);
            }
        });
    }

    private String queryFileName(Uri uri) {
        try (Cursor c = getContentResolver().query(uri, null, null, null, null)) {
            if (c != null && c.moveToFirst()) {
                int idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                if (idx >= 0) {
                    String n = c.getString(idx);
                    if (n != null && !n.isEmpty()) return n;
                }
            }
        } catch (Throwable ignored) {}
        return "import_" + System.currentTimeMillis();
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (resultCode != RESULT_OK || data == null || data.getData() == null) {
            return;
        }
        Uri uri = data.getData();
        if (requestCode == REQ_CHOOSE_FILE) {
            new Thread(() -> {
                try {
                    String name = queryFileName(uri).replaceAll("[/\\\\]", "_");
                    File outDir = new File(getCacheDir(), "imports");
                    outDir.mkdirs();
                    File outFile = new File(outDir, name);
                    try (InputStream in = getContentResolver().openInputStream(uri);
                         FileOutputStream out = new FileOutputStream(outFile)) {
                        if (in == null) return;
                        byte[] buf = new byte[65536];
                        int n;
                        while ((n = in.read(buf)) > 0) {
                            out.write(buf, 0, n);
                        }
                    }
                    QuadNative.setChosenFile(outFile.getAbsolutePath());
                } catch (Throwable t) {
                    Log.e(TAG, "chooseFile copy failed", t);
                }
            }).start();
        } else if (requestCode == REQ_EXPORT_FILE) {
            try {
                ParcelFileDescriptor pfd = getContentResolver().openFileDescriptor(uri, "w");
                if (pfd != null) {
                    QuadNative.processExportFd(uri, pfd.detachFd());
                }
            } catch (Throwable t) {
                Log.e(TAG, "export failed", t);
            }
        }
    }
}
