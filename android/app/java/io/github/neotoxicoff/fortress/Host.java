package io.github.neotoxicoff.fortress;

import android.content.ClipData;
import android.content.ClipDescription;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.hardware.biometrics.BiometricManager;
import android.hardware.biometrics.BiometricManager.Authenticators;
import android.net.Uri;
import android.os.PersistableBundle;
import java.io.IOException;
import java.security.GeneralSecurityException;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.ExecutionException;

/**
 * What only Android can do. Rust calls these methods by name (android/src/host.rs), on threads that
 * may wait. An exception becomes the error the page shows.
 */
final class Host {
  /** The fingerprint or face of the phone, else its PIN, pattern or password. */
  static final int CONFIRMATIONS =
      Authenticators.BIOMETRIC_STRONG | Authenticators.DEVICE_CREDENTIAL;

  private static final String SECRET_LABEL = "Fortress";

  /** Keeps the text out of the preview Android shows (ClipDescription.EXTRA_IS_SENSITIVE). */
  private static final String SENSITIVE = "android.content.extra.IS_SENSITIVE";

  private final Context context;
  private final Staging staging;
  private final Keys keys = new Keys();
  private final Nearby nearby;
  private volatile MainActivity screen;
  private volatile boolean isProtected = true;
  private int copies;

  Host(Context context, Staging staging) {
    this.context = context;
    this.staging = staging;
    this.nearby = new Nearby(context);
  }

  /** The screen that shows the page from now on; null once it is gone. */
  void show(MainActivity shown) {
    screen = shown;
    if (shown != null) {
      shown.protect(isProtected);
    }
  }

  void forget(MainActivity gone) {
    if (screen == gone) {
      screen = null;
    }
  }

  private MainActivity screen() throws IOException {
    MainActivity shown = screen;
    if (shown == null) {
      throw new IOException("Fortress is not on screen.");
    }
    return shown;
  }

  /** Hides the app from screenshots, recordings and the list of recent apps. */
  void protectWindow(boolean on) {
    isProtected = on;
    show(screen);
  }

  void locked() {
    MainActivity shown = screen;
    if (shown != null) {
      shown.tellPage("locked()");
    }
  }

  String[] pick(String mode) throws IOException, ExecutionException, InterruptedException {
    switch (mode) {
      case "files":
        return pickFiles(true);
      case "version":
      case "package":
      case "logins":
        return pickFiles(false);
      case "export":
        return pickDestination();
      default:
        throw new IOException("Android cannot open this kind of folder.");
    }
  }

  private String[] pickFiles(boolean many)
      throws IOException, ExecutionException, InterruptedException {
    Intent request =
        new Intent(Intent.ACTION_OPEN_DOCUMENT)
            .addCategory(Intent.CATEGORY_OPENABLE)
            .setType("*/*")
            .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, many);
    MainActivity shown = screen();
    Intent answer = shown.ask(request);
    if (answer == null) {
      return new String[0];
    }
    shown.showCopying(true);
    try {
      return staging.copyIn(chosen(answer));
    } finally {
      shown.showCopying(false);
    }
  }

  private static List<Uri> chosen(Intent answer) {
    List<Uri> uris = new ArrayList<>();
    ClipData several = answer.getClipData();
    if (several == null) {
      uris.add(answer.getData());
      return uris;
    }
    for (int index = 0; index < several.getItemCount(); index++) {
      uris.add(several.getItemAt(index).getUri());
    }
    return uris;
  }

  private String[] pickDestination() throws IOException, ExecutionException, InterruptedException {
    Intent answer = screen().ask(new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE));
    return answer == null ? new String[0] : new String[] {staging.openOutgoing(answer.getData())};
  }

  byte[] seal(byte[] secret) throws GeneralSecurityException, IOException {
    return keys.seal(secret);
  }

  byte[] unseal(byte[] sealed) throws GeneralSecurityException, IOException {
    return keys.unseal(sealed);
  }

  boolean canConfirm() {
    return context.getSystemService(BiometricManager.class).canAuthenticate(CONFIRMATIONS)
        == BiometricManager.BIOMETRIC_SUCCESS;
  }

  boolean confirm(String message) throws IOException, ExecutionException, InterruptedException {
    return screen().confirm(message);
  }

  /** Returns the number of this copy, which `clearSecret` takes back. */
  synchronized int copySecret(String text) {
    ClipData clip = ClipData.newPlainText(SECRET_LABEL, text);
    PersistableBundle extras = new PersistableBundle();
    extras.putBoolean(SENSITIVE, true);
    clip.getDescription().setExtras(extras);
    context.getSystemService(ClipboardManager.class).setPrimaryClip(clip);
    copies += 1;
    return copies;
  }

  /**
   * Empties the clipboard unless something else was copied since. An app that is not on screen
   * cannot tell: it empties it then too, as a password left there is worse.
   */
  synchronized void clearSecret(int copy) {
    ClipboardManager clipboard = context.getSystemService(ClipboardManager.class);
    ClipDescription held = clipboard.getPrimaryClipDescription();
    boolean isOurs = held == null || SECRET_LABEL.contentEquals(String.valueOf(held.getLabel()));
    if (copy == copies && isOurs) {
      clipboard.clearPrimaryClip();
    }
  }

  int announce(String label, int port, String[] properties) {
    return nearby.announce(label, port, properties);
  }

  void endAnnounce(int id) {
    nearby.endAnnounce(id);
  }

  String[] find(int patienceMillis) throws InterruptedException {
    return nearby.find(patienceMillis);
  }

  byte[] fetch(String address, int limit) throws IOException {
    return Downloads.fetch(address, limit);
  }
}
