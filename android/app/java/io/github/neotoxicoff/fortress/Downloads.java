package io.github.neotoxicoff.fortress;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.URI;
import java.net.URLConnection;
import javax.net.ssl.HttpsURLConnection;

/** Asks GitHub for what the check for updates reads. */
final class Downloads {
  private static final int CONNECT_MILLIS = 15_000;
  private static final int READ_MILLIS = 30_000;
  private static final int CHUNK_BYTES = 1 << 14;

  private Downloads() {}

  /** The body at `address`, at most `limit` bytes. */
  static byte[] fetch(String address, int limit) throws IOException {
    URLConnection opened = URI.create(address).toURL().openConnection();
    if (!(opened instanceof HttpsURLConnection connection)) {
      throw new IOException("Updates only come over HTTPS.");
    }
    try {
      connection.setConnectTimeout(CONNECT_MILLIS);
      connection.setReadTimeout(READ_MILLIS);
      // Generic, so the request tells GitHub nothing about this phone.
      connection.setRequestProperty("User-Agent", "Fortress-updater");
      if (connection.getResponseCode() != HttpsURLConnection.HTTP_OK) {
        throw new IOException("GitHub answered " + connection.getResponseCode() + ".");
      }
      return readWithin(connection, limit);
    } finally {
      connection.disconnect();
    }
  }

  private static byte[] readWithin(HttpsURLConnection connection, int limit) throws IOException {
    try (InputStream body = connection.getInputStream()) {
      ByteArrayOutputStream bytes = new ByteArrayOutputStream();
      byte[] chunk = new byte[CHUNK_BYTES];
      for (int read = body.read(chunk); read != -1; read = body.read(chunk)) {
        if (bytes.size() + read > limit) {
          throw new IOException("The answer is larger than expected.");
        }
        bytes.write(chunk, 0, read);
      }
      return bytes.toByteArray();
    }
  }
}
