package io.github.neotoxicoff.fortress;

import android.content.Context;
import android.net.nsd.NsdManager;
import android.net.nsd.NsdServiceInfo;
import android.util.Log;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Announces this device on the local network, and finds those that do, while one is being added.
 */
final class Nearby {
  private static final String TAG = "Fortress";
  private static final String SERVICE = "_fortress._udp";
  private static final long RESOLVE_MILLIS = 2_000;

  private final NsdManager network;
  private final Map<Integer, Announcement> announced = new ConcurrentHashMap<>();
  private final AtomicInteger next = new AtomicInteger();

  Nearby(Context context) {
    network = context.getSystemService(NsdManager.class);
  }

  /** `properties` are `name=value` texts. Returns what `endAnnounce` takes back. */
  int announce(String label, int port, String[] properties) {
    NsdServiceInfo service = new NsdServiceInfo();
    service.setServiceName(label);
    service.setServiceType(SERVICE);
    service.setPort(port);
    for (String property : properties) {
      int equals = property.indexOf('=');
      service.setAttribute(property.substring(0, equals), property.substring(equals + 1));
    }
    int id = next.incrementAndGet();
    Announcement announcement = new Announcement();
    announced.put(id, announcement);
    network.registerService(service, NsdManager.PROTOCOL_DNS_SD, announcement);
    return id;
  }

  void endAnnounce(int id) {
    Announcement announcement = announced.remove(id);
    if (announcement != null && !announcement.failed) {
      network.unregisterService(announcement);
    }
  }

  /** The properties of every device found within `patienceMillis`, an empty text after each. */
  String[] find(int patienceMillis) throws InterruptedException {
    Search search = new Search();
    network.discoverServices(SERVICE, NsdManager.PROTOCOL_DNS_SD, search);
    List<String> texts = new ArrayList<>();
    try {
      long end = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(patienceMillis);
      NsdServiceInfo found = search.next(end);
      while (found != null) {
        addProperties(texts, found);
        found = search.next(end);
      }
    } finally {
      search.end();
    }
    return texts.toArray(new String[0]);
  }

  /** Older versions of Android resolve one service at a time, so each is waited for. */
  private void addProperties(List<String> texts, NsdServiceInfo found) throws InterruptedException {
    Resolution resolution = new Resolution();
    network.resolveService(found, resolution);
    NsdServiceInfo service = resolution.answer.poll(RESOLVE_MILLIS, TimeUnit.MILLISECONDS);
    if (service == null) {
      return;
    }
    service.getAttributes().forEach((name, value) -> texts.add(name + "=" + text(value)));
    texts.add("");
  }

  private static String text(byte[] value) {
    return value == null ? "" : new String(value, StandardCharsets.UTF_8);
  }

  private static final class Announcement implements NsdManager.RegistrationListener {
    /** Android throws when asked to end an announcement that never started. */
    private volatile boolean failed;

    @Override
    public void onRegistrationFailed(NsdServiceInfo service, int error) {
      failed = true;
      Log.w(TAG, "This device cannot be found nearby: error " + error);
    }

    @Override
    public void onUnregistrationFailed(NsdServiceInfo service, int error) {
      Log.w(TAG, "This device may still be announced: error " + error);
    }

    @Override
    public void onServiceRegistered(NsdServiceInfo service) {}

    @Override
    public void onServiceUnregistered(NsdServiceInfo service) {}
  }

  private final class Search implements NsdManager.DiscoveryListener {
    private final BlockingQueue<NsdServiceInfo> found = new LinkedBlockingQueue<>();
    private volatile boolean failed;

    /** The next device found before `end`, in nanoseconds; null when there is none. */
    NsdServiceInfo next(long end) throws InterruptedException {
      return found.poll(end - System.nanoTime(), TimeUnit.NANOSECONDS);
    }

    /** Android throws when asked to stop a search that never started. */
    void end() {
      if (!failed) {
        network.stopServiceDiscovery(this);
      }
    }

    @Override
    public void onServiceFound(NsdServiceInfo service) {
      found.add(service);
    }

    @Override
    public void onStartDiscoveryFailed(String type, int error) {
      failed = true;
      Log.w(TAG, "Nearby devices cannot be searched for: error " + error);
    }

    @Override
    public void onStopDiscoveryFailed(String type, int error) {
      Log.w(TAG, "The search for nearby devices did not stop: error " + error);
    }

    @Override
    public void onServiceLost(NsdServiceInfo service) {}

    @Override
    public void onDiscoveryStarted(String type) {}

    @Override
    public void onDiscoveryStopped(String type) {}
  }

  private static final class Resolution implements NsdManager.ResolveListener {
    /** Holds one answer; none comes when it failed. */
    final BlockingQueue<NsdServiceInfo> answer = new LinkedBlockingQueue<>();

    @Override
    public void onServiceResolved(NsdServiceInfo service) {
      answer.add(service);
    }

    @Override
    public void onResolveFailed(NsdServiceInfo service, int error) {
      Log.w(TAG, "A nearby device did not answer: error " + error);
    }
  }
}
