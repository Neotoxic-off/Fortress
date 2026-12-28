package io.github.neotoxicoff.fortress;

import android.app.Application;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.os.Build;
import android.provider.Settings;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** One process, one vault server: the screen may close and open again meanwhile. */
public final class FortressApp extends Application {
  private final ExecutorService worker = Executors.newSingleThreadExecutor();
  private Host host;
  private Staging staging;

  @Override
  public void onCreate() {
    super.onCreate();
    staging = new Staging(this);
    // What a killed process left behind is not encrypted.
    worker.execute(staging::clear);
    host = new Host(this, staging);
    registerReceiver(
        new BroadcastReceiver() {
          @Override
          public void onReceive(Context context, Intent intent) {
            leave("the screen turned off");
          }
        },
        new IntentFilter(Intent.ACTION_SCREEN_OFF));
  }

  Host host() {
    return host;
  }

  Staging staging() {
    return staging;
  }

  /** Runs `work` after what was asked before it, away from the screen's thread. */
  void later(Runnable work) {
    worker.execute(work);
  }

  String startServer() {
    return Native.start(this, host, getFilesDir().getPath(), getCacheDir().getPath(), deviceName());
  }

  /** Locks the vault because of `why`, and leaves no decrypted copy behind. */
  void leave(String why) {
    later(() -> {
      Native.leave(why);
      if (!Native.isOpen()) {
        staging.clear();
      }
    });
  }

  /** The name the user gave the phone, else its model. */
  private String deviceName() {
    String name = Settings.Global.getString(getContentResolver(), Settings.Global.DEVICE_NAME);
    return name == null || name.trim().isEmpty() ? Build.MODEL : name;
  }
}
