package io.github.neotoxicoff.fortress;

import java.io.IOException;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.net.CookieManager;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpRequest.BodyPublishers;
import java.net.http.HttpResponse;
import java.net.http.HttpResponse.BodyHandlers;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;
import java.util.List;
import java.util.concurrent.CopyOnWriteArrayList;

/**
 * Runs the Rust side on the Java of a computer, with a fake in place of what needs a phone. Rust
 * finds the methods of `Host` by name while it runs, so only a run shows that they still match.
 */
public final class BridgeTest {
  private static final String PASSWORD = "correct horse battery staple";

  /** A code another device could announce, made by `fortress_sync::sample_code`. */
  private static final String CODE =
      "fortress1-6e7a1cdd29b0b78fd13af4c5598feff4ef2a97166e3ca6f2e4fbfccd80505bf10909090909090909090909090909090900";

  private static final int IMPORT_CHECKS = 100;
  private static final long CHECK_MILLIS = 100;

  private final HttpClient client =
      HttpClient.newBuilder()
          .cookieHandler(new CookieManager())
          .followRedirects(HttpClient.Redirect.NORMAL)
          .build();
  private final FakeHost host = new FakeHost();
  private final Path folder;
  private String origin = "";

  private BridgeTest(Path folder) {
    this.folder = folder;
  }

  public static void main(String[] arguments) throws Exception {
    fakeHasTheMethodsOfHost();
    new BridgeTest(Files.createTempDirectory("fortress-bridge")).run();
    System.out.println("The bridge between Java and Rust works.");
    // The server runs until the process ends.
    System.exit(0);
  }

  /** What the fake stands for: `Host` must have each of its methods, with the same types. */
  private static void fakeHasTheMethodsOfHost() throws NoSuchMethodException {
    for (Method method : FakeHost.class.getDeclaredMethods()) {
      if (Modifier.isPrivate(method.getModifiers()) || method.isSynthetic()) {
        continue;
      }
      Method real = Host.class.getDeclaredMethod(method.getName(), method.getParameterTypes());
      check(real.getReturnType() == method.getReturnType(), "return type of " + method);
    }
  }

  private void run() throws Exception {
    Path files = Files.createDirectories(folder.resolve("files"));
    String cache = folder.resolve("cache").toString();
    String start = Native.start(new Object(), host, files.toString(), cache, "My phone");
    origin = start.substring(0, start.indexOf("/launch"));
    check(host.calls.contains("protectWindow true"), "the window is protected from the start");
    check(!Native.isOpen(), "there is no vault yet");
    check(get(start.substring(origin.length())).contains("data-platform=\"android\""), "page");

    post("/api/setup", "{\"location\":" + quoted(files) + ",\"password\":\"" + PASSWORD + "\"}");
    check(Native.isOpen(), "the vault is open once set up");
    check(
        Native.start(new Object(), host, files.toString(), cache, "My phone").equals(start),
        "a second start finds the first");
    importsWhatWasPicked();
    copiesAPassword();
    findsNearbyDevices();
    checksForUpdates();
    Native.catchUp();

    Native.leave("the test ends");
    check(!Native.isOpen() && host.calls.contains("locked"), "leaving locks and tells the page");
  }

  private void importsWhatWasPicked() throws Exception {
    Path picked = Files.writeString(folder.resolve("été.txt"), "a picked file");
    host.picked = new String[] {picked.toString()};
    String paths = post("/api/pick", "{\"mode\":\"files\"}");
    check(host.calls.contains("pick files"), "the picker is asked for files");
    post("/api/import", "{\"parent\":null,\"paths\":" + paths + "}");
    for (int tries = 0; tries < IMPORT_CHECKS && Files.exists(picked); tries++) {
      Thread.sleep(CHECK_MILLIS);
    }
    check(!Files.exists(picked), "the copy is erased once it is in the vault");

    host.failure = "This phone has no app to choose files with.";
    HttpResponse<String> failed = send("/api/pick", "{\"mode\":\"files\"}");
    check(failed.statusCode() >= 400 && failed.body().contains(host.failure), failed.body());
    host.failure = null;
  }

  private void copiesAPassword() throws Exception {
    String login =
        "{\"id\":null,\"fields\":{\"title\":\"Mail\",\"username\":\"me\",\"password\":\"s3cret\"}}";
    String id = post("/api/logins", login).replaceAll(".*\"id\":\"([^\"]+)\".*", "$1");
    host.confirms = false;
    check(send("/api/reauth", "{\"hello\":true}").statusCode() >= 400, "a refusal is refused");
    host.confirms = true;
    post("/api/reauth", "{\"hello\":true}");
    post("/api/logins/" + id + "/copy/password", "{}");
    check(host.calls.contains("copySecret s3cret"), "the password reaches the clipboard");
  }

  private void findsNearbyDevices() throws Exception {
    host.found =
        new String[] {
          "name=Laptop", "code0=" + CODE.substring(0, 9), "code1=" + CODE.substring(9), ""
        };
    String nearby = get("/api/join/nearby");
    check(nearby.contains("Laptop") && nearby.contains(CODE), nearby);
  }

  private void checksForUpdates() throws Exception {
    post("/api/update/check", "{}");
    for (int tries = 0; tries < IMPORT_CHECKS && !host.fetched; tries++) {
      Thread.sleep(CHECK_MILLIS);
    }
    check(host.fetched, "updates are looked for through Android");
  }

  private String get(String path) throws IOException, InterruptedException {
    HttpRequest request = HttpRequest.newBuilder(URI.create(origin + path)).build();
    return body(client.send(request, BodyHandlers.ofString()));
  }

  private String post(String path, String json) throws IOException, InterruptedException {
    return body(send(path, json));
  }

  private HttpResponse<String> send(String path, String json)
      throws IOException, InterruptedException {
    HttpRequest request =
        HttpRequest.newBuilder(URI.create(origin + path))
            .header("Content-Type", "application/json")
            .POST(BodyPublishers.ofString(json))
            .build();
    return client.send(request, BodyHandlers.ofString());
  }

  private static String body(HttpResponse<String> response) {
    check(response.statusCode() < 300, response.uri() + ": " + response.body());
    return response.body();
  }

  private static String quoted(Path path) {
    return "\"" + path.toString().replace("\\", "\\\\") + "\"";
  }

  private static void check(boolean holds, String what) {
    if (!holds) {
      throw new AssertionError(what);
    }
  }

  /** Every method Rust calls, in the form it calls it. */
  static final class FakeHost {
    private final List<String> calls = new CopyOnWriteArrayList<>();
    private volatile String[] picked = {};
    private volatile String[] found = {};
    private volatile String failure;
    private volatile boolean confirms;
    private volatile boolean fetched;

    void protectWindow(boolean on) {
      calls.add("protectWindow " + on);
    }

    void locked() {
      calls.add("locked");
    }

    String[] pick(String mode) throws IOException {
      if (failure != null) {
        throw new IOException(failure);
      }
      calls.add("pick " + mode);
      return picked;
    }

    byte[] seal(byte[] secret) {
      return reversed(secret);
    }

    byte[] unseal(byte[] sealed) {
      return reversed(sealed);
    }

    boolean canConfirm() {
      return true;
    }

    boolean confirm(String message) {
      return confirms;
    }

    int copySecret(String text) {
      calls.add("copySecret " + text);
      return 1;
    }

    void clearSecret(int copy) {
      calls.add("clearSecret " + copy);
    }

    int announce(String label, int port, String[] properties) {
      calls.add("announce " + Arrays.toString(properties));
      return 1;
    }

    void endAnnounce(int id) {
      calls.add("endAnnounce " + id);
    }

    String[] find(int patienceMillis) {
      return found;
    }

    byte[] fetch(String address, int limit) {
      fetched = true;
      return "{}".getBytes(StandardCharsets.UTF_8);
    }

    private static byte[] reversed(byte[] bytes) {
      byte[] turned = new byte[bytes.length];
      for (int index = 0; index < bytes.length; index++) {
        turned[index] = bytes[bytes.length - 1 - index];
      }
      return turned;
    }
  }
}
