package io.github.neotoxicoff.fortress;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.graphics.Color;
import android.graphics.Insets;
import android.hardware.biometrics.BiometricPrompt;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.CancellationSignal;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup.LayoutParams;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.webkit.RenderProcessGoneDetail;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;
import android.widget.ProgressBar;
import android.widget.TextView;
import android.widget.Toast;
import android.window.OnBackInvokedDispatcher;
import java.io.IOException;
import java.util.List;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ExecutionException;
import java.util.stream.Collectors;

/** The one screen: the page of the local server, and the questions only Android can ask. */
public final class MainActivity extends Activity {
  private static final int ASK = 1;
  private static final String RELEASES = "https://github.com/Neotoxic-off/Fortress/releases/latest";
  private static final int LIGHT_BARS =
      WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
          | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
  private static final float LIGHT = 0.5f;

  private FrameLayout frame;
  private WebView page;
  private ProgressBar copying;
  private CompletableFuture<Intent> asked = CompletableFuture.completedFuture(null);

  @Override
  protected void onCreate(Bundle saved) {
    super.onCreate(saved);
    frame = new FrameLayout(this);
    frame.setOnApplyWindowInsetsListener(MainActivity::keepClearOfBars);
    setContentView(frame);
    getWindow().setDecorFitsSystemWindows(false);
    app().host().show(this);
    try {
      openPage(app().startServer());
    } catch (RuntimeException | LinkageError error) {
      showFailure(error);
    }
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
      getOnBackInvokedDispatcher()
          .registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, this::goBack);
    }
  }

  private FortressApp app() {
    return (FortressApp) getApplication();
  }

  /** Keeps the page clear of the bars of Android, the camera and the keyboard. */
  private static WindowInsets keepClearOfBars(View view, WindowInsets insets) {
    Insets taken =
        insets.getInsets(
            WindowInsets.Type.systemBars()
                | WindowInsets.Type.displayCutout()
                | WindowInsets.Type.ime());
    view.setPadding(taken.left, taken.top, taken.right, taken.bottom);
    return WindowInsets.CONSUMED;
  }

  private void openPage(String address) {
    page = new WebView(this);
    WebSettings settings = page.getSettings();
    settings.setJavaScriptEnabled(true);
    settings.setAllowFileAccess(false);
    settings.setAllowContentAccess(false);
    settings.setCacheMode(WebSettings.LOAD_NO_CACHE);
    page.setWebViewClient(new OwnPagesOnly(address));
    page.addJavascriptInterface(new PageMessages(this), "ipc");
    frame.addView(
        page, new FrameLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT));
    copying = new ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal);
    copying.setIndeterminate(true);
    copying.setVisibility(View.GONE);
    frame.addView(
        copying,
        new FrameLayout.LayoutParams(
            LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT, Gravity.TOP));
    page.loadUrl(address);
  }

  private void showFailure(Throwable error) {
    TextView message = new TextView(this);
    message.setText("Fortress could not start: " + error.getMessage());
    message.setGravity(Gravity.CENTER);
    frame.addView(message);
  }

  /** Any other address stays closed, in frames too. */
  private final class OwnPagesOnly extends WebViewClient {
    private final Uri own;

    OwnPagesOnly(String address) {
      own = Uri.parse(address);
    }

    @Override
    public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
      Uri asked = request.getUrl();
      return !"http".equals(asked.getScheme())
          || !String.valueOf(own.getAuthority()).equals(asked.getAuthority());
    }

    /**
     * Android may stop the page to free memory: it opens again, and asks the server where it was.
     */
    @Override
    public boolean onRenderProcessGone(WebView view, RenderProcessGoneDetail detail) {
      recreate();
      return true;
    }
  }

  /** Calls a function of `window.fortressNative` (web/src/main.ts). */
  void tellPage(String call) {
    runOnUiThread(() -> {
      if (page != null) {
        page.evaluateJavascript("window.fortressNative?." + call, null);
      }
    });
  }

  /** The page closes what is open on it first. With nothing left to close, the app goes behind. */
  private void goBack() {
    if (page == null) {
      finish();
      return;
    }
    page.evaluateJavascript(
        "window.fortressNative?.back() === true",
        handled -> {
          if (!"true".equals(handled)) {
            moveTaskToBack(true);
          }
        });
  }

  /** Android 12 and older. */
  @Override
  public void onBackPressed() {
    goBack();
  }

  @Override
  protected void onResume() {
    super.onResume();
    stopService(new Intent(this, OpenVaultService.class));
    if (page != null) {
      app().later(Native::catchUp);
      tellPage("locked()");
    }
  }

  @Override
  protected void onPause() {
    super.onPause();
    if (page != null && Native.isOpen()) {
      startForegroundService(new Intent(this, OpenVaultService.class));
    }
  }

  @Override
  protected void onDestroy() {
    app().host().forget(this);
    asked.complete(null);
    if (page != null) {
      page.destroy();
    }
    super.onDestroy();
  }

  /** Opens a screen of Android and waits for its answer; null when the user went back. */
  Intent ask(Intent request) throws IOException, ExecutionException, InterruptedException {
    CompletableFuture<Intent> answer = new CompletableFuture<>();
    runOnUiThread(() -> {
      asked.complete(null);
      asked = answer;
      try {
        startActivityForResult(request, ASK);
      } catch (ActivityNotFoundException error) {
        answer.completeExceptionally(
            new IOException("This phone has no app to choose files with.", error));
      }
    });
    return answer.get();
  }

  @Override
  protected void onActivityResult(int request, int result, Intent answer) {
    if (request == ASK) {
      asked.complete(result == RESULT_OK ? answer : null);
    }
  }

  void showCopying(boolean on) {
    runOnUiThread(() -> copying.setVisibility(on ? View.VISIBLE : View.GONE));
  }

  /** Asks for the fingerprint, face or screen lock; false when the user gave up. */
  boolean confirm(String message) throws ExecutionException, InterruptedException {
    CompletableFuture<Boolean> answer = new CompletableFuture<>();
    BiometricPrompt.AuthenticationCallback callback =
        new BiometricPrompt.AuthenticationCallback() {
          @Override
          public void onAuthenticationSucceeded(BiometricPrompt.AuthenticationResult result) {
            answer.complete(true);
          }

          @Override
          public void onAuthenticationError(int code, CharSequence reason) {
            answer.complete(false);
          }
        };
    runOnUiThread(() ->
        new BiometricPrompt.Builder(this)
            .setTitle("Fortress")
            .setDescription(message)
            .setAllowedAuthenticators(Host.CONFIRMATIONS)
            .build()
            .authenticate(new CancellationSignal(), getMainExecutor(), callback));
    return answer.get();
  }

  void protect(boolean on) {
    runOnUiThread(() -> setWindowFlag(WindowManager.LayoutParams.FLAG_SECURE, on));
  }

  /** While files are encrypted or synced: a screen that turns off locks the vault. */
  void keepAwake(boolean on) {
    setWindowFlag(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON, on);
  }

  private void setWindowFlag(int flag, boolean on) {
    if (on) {
      getWindow().addFlags(flag);
    } else {
      getWindow().clearFlags(flag);
    }
  }

  void setFullScreen(boolean on) {
    WindowInsetsController bars = getWindow().getInsetsController();
    if (bars == null) {
      return;
    }
    if (on) {
      bars.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
      bars.hide(WindowInsets.Type.systemBars());
    } else {
      bars.show(WindowInsets.Type.systemBars());
    }
  }

  /** The bars of Android take the color of the page. */
  void setGround(int color) {
    frame.setBackgroundColor(color);
    WindowInsetsController bars = getWindow().getInsetsController();
    if (bars != null) {
      bars.setSystemBarsAppearance(Color.luminance(color) > LIGHT ? LIGHT_BARS : 0, LIGHT_BARS);
    }
  }

  void openReleases() {
    try {
      startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(RELEASES)));
    } catch (ActivityNotFoundException error) {
      say("This phone has no browser.");
    }
  }

  /** Ends with files the page is done with, and asks once about the originals now in the vault. */
  void settle(List<String> paths) {
    Staging staging = app().staging();
    app()
        .later(() -> {
          List<Uri> encrypted = staging.settle(paths);
          List<Uri> deletable =
              encrypted.stream().filter(staging::canDelete).collect(Collectors.toList());
          if (!deletable.isEmpty()) {
            runOnUiThread(() -> offerToDelete(deletable));
          } else if (!encrypted.isEmpty()) {
            say("The originals stay where they are: their app does not let others delete them.");
          }
        });
  }

  private void offerToDelete(List<Uri> originals) {
    if (isFinishing() || isDestroyed()) {
      return;
    }
    int count = originals.size();
    new AlertDialog.Builder(this)
        .setTitle(count == 1 ? "Delete the original?" : "Delete the " + count + " originals?")
        .setMessage(
            "Fortress now holds an encrypted copy. Until you delete the original, anyone who can"
                + " open this phone can still see it. This cannot be undone.")
        .setNegativeButton("Keep", null)
        .setPositiveButton("Delete", (dialog, button) -> delete(originals))
        .show();
  }

  private void delete(List<Uri> originals) {
    app()
        .later(() -> {
          int left = app().staging().delete(originals);
          say(left == 0 ? "Deleted from this phone." : left + " could not be deleted.");
        });
  }

  /** Copies an export to the folder the user chose. */
  void copyOut(String path) {
    app()
        .later(() -> {
          showCopying(true);
          try {
            app().staging().copyOut(path);
            say("Copied to the folder you chose.");
          } catch (IOException error) {
            say("Not everything was copied: " + error.getMessage());
          } finally {
            showCopying(false);
          }
        });
  }

  private void say(String message) {
    runOnUiThread(() -> Toast.makeText(this, message, Toast.LENGTH_LONG).show());
  }
}
