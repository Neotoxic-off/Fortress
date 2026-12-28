package io.github.neotoxicoff.fortress;

import android.content.ContentResolver;
import android.content.Context;
import android.database.Cursor;
import android.net.Uri;
import android.provider.DocumentsContract;
import android.provider.DocumentsContract.Document;
import android.util.Log;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Android gives apps contents, not paths, while the vault reads and writes files. This folder,
 * which no other app can open, holds the copies in between. It is not the cache folder: Android
 * empties that when space runs out, and a copy that disappears must mean that it was encrypted.
 */
final class Staging {
  private static final String TAG = "Fortress";
  private static final String UNNAMED = "file";

  /** No type, so that the folder keeps the name of the file as it is. */
  private static final String ANY_TYPE = "application/octet-stream";

  private final ContentResolver resolver;
  private final File incoming;
  private final File outgoing;
  private final AtomicInteger next = new AtomicInteger();

  /** Where each copy comes from, and where each outgoing folder goes, by path. */
  private final Map<String, Uri> originals = new ConcurrentHashMap<>();

  private final Map<String, Uri> destinations = new ConcurrentHashMap<>();

  Staging(Context context) {
    resolver = context.getContentResolver();
    File folder = new File(context.getFilesDir(), "staging");
    incoming = new File(folder, "incoming");
    outgoing = new File(folder, "outgoing");
  }

  /** Copies the documents at `uris` and returns the paths of the copies; all of them, or none. */
  String[] copyIn(List<Uri> uris) throws IOException {
    List<String> copied = new ArrayList<>();
    try {
      for (Uri uri : uris) {
        File copy = newCopy(uri);
        copied.add(copy.getPath());
        originals.put(copy.getPath(), uri);
        copyDocument(uri, copy);
      }
    } catch (IOException | SecurityException error) {
      copied.forEach(this::drop);
      throw new IOException("A file could not be read: " + error.getMessage(), error);
    }
    return copied.toArray(new String[0]);
  }

  /** Each copy has a folder of its own, so that two files may have the same name. */
  private File newCopy(Uri uri) throws IOException {
    File folder = new File(incoming, String.valueOf(next.incrementAndGet()));
    Files.createDirectories(folder.toPath());
    return new File(folder, safeName(nameOf(uri)));
  }

  private void copyDocument(Uri uri, File copy) throws IOException {
    try (InputStream content = resolver.openInputStream(uri)) {
      if (content == null) {
        throw new IOException("the app that holds it did not answer");
      }
      Files.copy(content, copy.toPath());
    }
    long modified = longOf(uri, Document.COLUMN_LAST_MODIFIED);
    if (modified > 0 && !copy.setLastModified(modified)) {
      Log.w(TAG, "The date of a file was not kept");
    }
  }

  private String nameOf(Uri uri) {
    try (Cursor row =
        resolver.query(uri, new String[] {Document.COLUMN_DISPLAY_NAME}, null, null, null)) {
      return row != null && row.moveToFirst() ? row.getString(0) : null;
    }
  }

  /** 0 when the app that holds the document does not tell. */
  private long longOf(Uri uri, String column) {
    try (Cursor row = resolver.query(uri, new String[] {column}, null, null, null)) {
      return row != null && row.moveToFirst() ? row.getLong(0) : 0;
    }
  }

  /** Another app chose `name`: it must stay the name of one file in one folder. */
  static String safeName(String name) {
    String plain = name == null ? "" : name.replace('/', '_').replace('\0', '_');
    return plain.trim().isEmpty() || plain.equals(".") || plain.equals("..") ? UNNAMED : plain;
  }

  /**
   * Ends with the copies at `paths`. Returns the originals of those now in the vault, which erased
   * its copy once it was encrypted and checked; the other copies are deleted.
   */
  List<Uri> settle(List<String> paths) {
    List<Uri> encrypted = new ArrayList<>();
    for (String path : paths) {
      Uri original = originals.remove(path);
      if (original != null && !new File(path).exists()) {
        encrypted.add(original);
      }
      drop(path);
    }
    return encrypted;
  }

  private void drop(String path) {
    originals.remove(path);
    deleteAll(new File(path).getParentFile());
  }

  boolean canDelete(Uri original) {
    return (longOf(original, Document.COLUMN_FLAGS) & Document.FLAG_SUPPORTS_DELETE) != 0;
  }

  /** Returns how many of `documents` are still there. */
  int delete(List<Uri> documents) {
    int left = 0;
    for (Uri document : documents) {
      left += delete(document) ? 0 : 1;
    }
    return left;
  }

  private boolean delete(Uri document) {
    try {
      return DocumentsContract.deleteDocument(resolver, document);
    } catch (IOException | RuntimeException error) {
      // The app that holds the document runs this, and may fail in any way.
      Log.w(TAG, "An original was not deleted", error);
      return false;
    }
  }

  /** A new empty folder, whose files `copyOut` copies into the folder `tree`. */
  String openOutgoing(Uri tree) throws IOException {
    File folder = new File(outgoing, String.valueOf(next.incrementAndGet()));
    Files.createDirectories(folder.toPath());
    destinations.put(folder.getPath(), tree);
    return folder.getPath();
  }

  /** Copies what was put in the folder at `path` to where it goes, then empties it. */
  void copyOut(String path) throws IOException {
    Uri tree = destinations.remove(path);
    if (tree == null) {
      return;
    }
    File folder = new File(path);
    try {
      Uri top =
          DocumentsContract.buildDocumentUriUsingTree(
              tree, DocumentsContract.getTreeDocumentId(tree));
      copyFolder(folder, top);
    } catch (SecurityException | IllegalArgumentException error) {
      throw new IOException(error.getMessage(), error);
    } finally {
      deleteAll(folder);
    }
  }

  private void copyFolder(File folder, Uri parent) throws IOException {
    for (File file : contentsOf(folder)) {
      String type = file.isDirectory() ? Document.MIME_TYPE_DIR : ANY_TYPE;
      Uri created = DocumentsContract.createDocument(resolver, parent, type, file.getName());
      if (created == null) {
        throw new IOException(file.getName() + " could not be created");
      }
      if (file.isDirectory()) {
        copyFolder(file, created);
      } else {
        copyFile(file, created);
      }
    }
  }

  private void copyFile(File file, Uri created) throws IOException {
    try (OutputStream document = resolver.openOutputStream(created)) {
      if (document == null) {
        throw new IOException(file.getName() + " could not be written");
      }
      Files.copy(file.toPath(), document);
    }
  }

  /** Deletes every copy. Their originals are forgotten first, so none is taken for encrypted. */
  void clear() {
    originals.clear();
    destinations.clear();
    deleteAll(incoming);
    deleteAll(outgoing);
  }

  private static void deleteAll(File file) {
    for (File inside : contentsOf(file)) {
      deleteAll(inside);
    }
    if (file.exists() && !file.delete()) {
      Log.w(TAG, "A decrypted copy could not be deleted");
    }
  }

  /** Empty for a file, and for a folder that is gone. */
  private static File[] contentsOf(File folder) {
    File[] contents = folder.listFiles();
    return contents == null ? new File[0] : contents;
  }
}
