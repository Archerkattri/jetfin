package org.jetfin.tv;

import android.app.NativeActivity;
import android.os.Process;

public final class JetfinActivity extends NativeActivity {
    static {
        System.loadLibrary("jetfin_tv");
    }

    private static native void requestNativeShutdown();

    // Called from Rust's event thread. Apply changes in order on the UI thread.
    private void setPlaybackAwake(boolean awake) {
        runOnUiThread(() -> {
            if (!isDestroyed() && !isFinishing()) {
                getWindow().getDecorView().setKeepScreenOn(awake);
            }
        });
    }

    @Override
    protected void onDestroy() {
        // NativeActivity joins its Rust thread inside super.onDestroy().
        requestNativeShutdown();
        super.onDestroy();
        // This Activity uses a dedicated process. Winit permits one event loop per process.
        Process.killProcess(Process.myPid());
    }
}
