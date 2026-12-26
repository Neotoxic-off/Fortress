import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { DEFAULT_LOOK } from "./look.js";
import type { Preferences } from "./schema.js";

type PreferencesModule = typeof import("./preferences.js");

const SAVED: Preferences = {
  theme: "rose",
  viewMode: "list",
  contentProtection: false,
  autoLockMinutes: 15,
  sort: { key: "size", direction: "descending" },
  checkUpdates: false,
  animatedBackground: false,
  look: { ...DEFAULT_LOOK, accent: "teal" },
  importExplained: true,
};

interface FakeServer {
  readonly sent: unknown[];
  failGet: boolean;
}

function jsonResponse(body: string): Response {
  return new Response(body, { headers: { "Content-Type": "application/json" } });
}

/** Answers GET with `SAVED` (or 500) and echoes every PUT body after a delay that shrinks. */
function stubServer(server: FakeServer): void {
  let delay: number = 20;
  vi.stubGlobal("fetch", async (_path: string, init?: RequestInit): Promise<Response> => {
    if (init?.method !== "PUT") {
      return server.failGet
        ? new Response("", { status: 500 })
        : jsonResponse(JSON.stringify(SAVED));
    }
    const body: string = typeof init.body === "string" ? init.body : "";
    delay = Math.max(0, delay - 10);
    await new Promise((resolve: (value: unknown) => void) => setTimeout(resolve, delay));
    server.sent.push(JSON.parse(body));
    return jsonResponse(body);
  });
}

describe("preferences", () => {
  let server: FakeServer;
  let module: PreferencesModule;

  beforeEach(async () => {
    server = { sent: [], failGet: false };
    stubServer(server);
    vi.resetModules();
    module = await import("./preferences.js");
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("default to graphite, the grid, capture protection on, names A to Z and a moving background", () => {
    expect(module.DEFAULT_PREFERENCES).toEqual({
      theme: "graphite",
      viewMode: "grid",
      contentProtection: true,
      autoLockMinutes: 5,
      sort: { key: "name", direction: "ascending" },
      checkUpdates: true,
      animatedBackground: true,
      look: DEFAULT_LOOK,
      importExplained: false,
    });
  });

  it("load what the server saved", async () => {
    await expect(module.loadPreferences()).resolves.toEqual(SAVED);
    expect(module.preferences()).toEqual(SAVED);
  });

  it("send the whole set with one field changed", async () => {
    await module.loadPreferences();
    await module.updatePreferences({ theme: "sage" });
    expect(server.sent).toEqual([{ ...SAVED, theme: "sage" }]);
  });

  it("send queued saves in order, each keeping the earlier change", async () => {
    await module.loadPreferences();
    const first: Promise<void> = module.updatePreferences({ contentProtection: true });
    const second: Promise<void> = module.updatePreferences({
      contentProtection: false,
      theme: "sage",
    });
    await Promise.all([first, second]);
    expect(server.sent).toEqual([
      { ...SAVED, contentProtection: true },
      { ...SAVED, contentProtection: false, theme: "sage" },
    ]);
  });

  it("save nothing while the saved set could not be loaded", async () => {
    server.failGet = true;
    await expect(module.updatePreferences({ theme: "sage" })).rejects.toThrow();
    expect(server.sent).toEqual([]);
  });

  it("load first on the next change after a failed load", async () => {
    server.failGet = true;
    await expect(module.loadPreferences()).rejects.toThrow();
    server.failGet = false;
    await module.updatePreferences({ theme: "sage" });
    expect(server.sent).toEqual([{ ...SAVED, theme: "sage" }]);
  });
});
