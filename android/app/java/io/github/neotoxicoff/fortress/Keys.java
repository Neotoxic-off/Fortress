package io.github.neotoxicoff.fortress;

import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import java.io.IOException;
import java.security.GeneralSecurityException;
import java.security.KeyStore;
import java.util.Arrays;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/**
 * Seals the keys this device has in its vaults with a key that never leaves the phone's Keystore.
 */
final class Keys {
  private static final String STORE = "AndroidKeyStore";
  private static final String NAME = "devices";
  private static final String CIPHER = "AES/GCM/NoPadding";
  private static final int KEY_BITS = 256;
  private static final int NONCE_BYTES = 12;
  private static final int TAG_BITS = 128;

  /** The Keystore picks the nonce, which goes before the sealed bytes. */
  byte[] seal(byte[] secret) throws GeneralSecurityException, IOException {
    Cipher cipher = Cipher.getInstance(CIPHER);
    cipher.init(Cipher.ENCRYPT_MODE, key());
    byte[] nonce = cipher.getIV();
    if (nonce.length != NONCE_BYTES) {
      throw new GeneralSecurityException("The Keystore gave a nonce of another size.");
    }
    byte[] sealed = cipher.doFinal(secret);
    byte[] whole = Arrays.copyOf(nonce, NONCE_BYTES + sealed.length);
    System.arraycopy(sealed, 0, whole, NONCE_BYTES, sealed.length);
    return whole;
  }

  byte[] unseal(byte[] whole) throws GeneralSecurityException, IOException {
    if (whole.length < NONCE_BYTES) {
      throw new GeneralSecurityException("The key of this device is damaged.");
    }
    Cipher cipher = Cipher.getInstance(CIPHER);
    cipher.init(Cipher.DECRYPT_MODE, key(), new GCMParameterSpec(TAG_BITS, whole, 0, NONCE_BYTES));
    return cipher.doFinal(whole, NONCE_BYTES, whole.length - NONCE_BYTES);
  }

  /** Made once: a second key would open nothing the first one sealed. */
  private synchronized SecretKey key() throws GeneralSecurityException, IOException {
    KeyStore store = KeyStore.getInstance(STORE);
    store.load(null);
    if (store.getKey(NAME, null) instanceof SecretKey kept) {
      return kept;
    }
    KeyGenerator generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, STORE);
    generator.init(
        new KeyGenParameterSpec.Builder(
                NAME, KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(KEY_BITS)
            .build());
    return generator.generateKey();
  }
}
