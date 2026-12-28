package io.github.neotoxicoff.fortress;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;

/**
 * Runs while the vault is open behind another app. Without it Android freezes the app: the sync
 * with the other devices would stop, and so would the timer that locks the vault.
 */
public final class OpenVaultService extends Service {
  private static final String CHANNEL = "open-vault";
  private static final int NOTIFICATION = 1;
  private static final long CHECK_MILLIS = 5_000;

  private final Handler handler = new Handler(Looper.getMainLooper());
  private final Runnable check = this::stopOnceLocked;

  @Override
  public IBinder onBind(Intent intent) {
    return null;
  }

  @Override
  public int onStartCommand(Intent intent, int flags, int startId) {
    startForeground(NOTIFICATION, notification(), ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC);
    handler.removeCallbacks(check);
    stopOnceLocked();
    return START_NOT_STICKY;
  }

  private void stopOnceLocked() {
    if (Native.isOpen()) {
      handler.postDelayed(check, CHECK_MILLIS);
      return;
    }
    FortressApp app = (FortressApp) getApplication();
    app.later(app.staging()::clear);
    stopSelf();
  }

  private Notification notification() {
    getSystemService(NotificationManager.class)
        .createNotificationChannel(
            new NotificationChannel(CHANNEL, "Open vault", NotificationManager.IMPORTANCE_LOW));
    PendingIntent back =
        PendingIntent.getActivity(
            this, 0, new Intent(this, MainActivity.class), PendingIntent.FLAG_IMMUTABLE);
    return new Notification.Builder(this, CHANNEL)
        .setSmallIcon(R.drawable.citadel)
        .setContentTitle("Fortress is open")
        .setContentText("It syncs with your other devices until it locks.")
        .setContentIntent(back)
        .setOngoing(true)
        .build();
  }

  /** The app was swiped away from the recent ones. */
  @Override
  public void onTaskRemoved(Intent rootIntent) {
    ((FortressApp) getApplication()).leave("the app was closed");
  }

  /** Android 15 and later allow this only for some hours a day: past them the vault locks. */
  @Override
  public void onTimeout(int startId, int type) {
    ((FortressApp) getApplication()).leave("Android stopped the background work");
    stopSelf();
  }

  @Override
  public void onDestroy() {
    handler.removeCallbacks(check);
    super.onDestroy();
  }
}
