package io.github.neotoxicoff.fortress;

/** The Rust side of the app (android/src/lib.rs): the vault and the server the page talks to. */
final class Native {
  static {
    System.loadLibrary("fortress_android");
  }

  private Native() {}

  /** Starts the server, or finds it running; returns the address the page opens at. */
  static native String start(
      Object context, Object host, String files, String cache, String device);

  /** Locks the vault because the user left the phone. */
  static native void leave(String why);

  static native boolean isOpen();

  /** Syncs with every device at once. */
  static native void catchUp();
}
