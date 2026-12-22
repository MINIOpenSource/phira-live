package quad_native;

import android.net.Uri;
import android.view.Surface;

public class QuadNative {
    // miniquad core lifecycle
    public native static void initializeContext(Object activity);
    public native static void releaseContext();
    public native static void activityOnCreate(Object activity);
    public native static void activityOnResume();
    public native static void activityOnPause();
    public native static void activityOnDestroy();

    // miniquad surface & input
    public native static void surfaceOnSurfaceCreated(Surface surface);
    public native static void surfaceOnSurfaceDestroyed(Surface surface);
    public native static void surfaceOnTouch(int id, int phase, float x, float y, long time);
    public native static void surfaceOnSurfaceChanged(Surface surface, int width, int height);
    public native static void surfaceOnKeyDown(int keycode);
    public native static void surfaceOnKeyUp(int keycode);
    public native static void surfaceOnCharacter(int character);

    // Phira extensions
    public native static void initializeEnvironment();
    public native static void prprActivityOnPause();
    public native static void prprActivityOnResume();
    public native static void prprActivityOnDestroy();
    public native static void setDataPath(String path);
    public native static void setTempDir(String path);
    public native static void setDpi(int dpi);
    public native static void setChosenFile(String file);
    public native static void setDeepLink(String url);
    public native static void markImport();
    public native static void markImportRespack();
    public native static void setInputText(String text);
    public native static void processExportFd(Uri uri, int fd);
}
