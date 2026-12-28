package io.github.neotoxicoff.fortress;

import android.graphics.Color;
import android.util.Log;
import android.webkit.JavascriptInterface;
import java.util.ArrayList;
import java.util.List;
import org.json.JSONArray;
import org.json.JSONException;

/** What the page tells the app, as `window.ipc` (web/src/phone.ts): `name:value`. */
final class PageMessages {
  private static final String TAG = "Fortress";
  private static final String ON = "on";

  private final MainActivity screen;

  PageMessages(MainActivity screen) {
    this.screen = screen;
  }

  @JavascriptInterface
  public void postMessage(String message) {
    int colon = message.indexOf(':');
    if (colon < 0) {
      return;
    }
    String name = message.substring(0, colon);
    String value = message.substring(colon + 1);
    screen.runOnUiThread(() -> act(name, value));
  }

  private void act(String name, String value) {
    try {
      switch (name) {
        case "fullScreen" -> screen.setFullScreen(ON.equals(value));
        case "awake" -> screen.keepAwake(ON.equals(value));
        case "ground" -> screen.setGround(Color.parseColor(value));
        case "releases" -> screen.openReleases();
        case "picked" -> screen.settle(texts(value));
        case "exported" -> screen.copyOut(value);
        default -> Log.w(TAG, "The page sent an unknown message: " + name);
      }
    } catch (JSONException | IllegalArgumentException error) {
      Log.w(TAG, "The page sent a message that cannot be read: " + name, error);
    }
  }

  private static List<String> texts(String json) throws JSONException {
    JSONArray array = new JSONArray(json);
    List<String> texts = new ArrayList<>();
    for (int index = 0; index < array.length(); index++) {
      texts.add(array.getString(index));
    }
    return texts;
  }
}
