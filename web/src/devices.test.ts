import { describe, expect, it } from "vitest";

import {
  ago,
  canChangeOthers,
  deviceDetail,
  deviceName,
  isRemovable,
  isRenamable,
  type PairingStep,
  type PairingView,
  pairingView,
  syncLine,
} from "./devices.js";
import type { Device, PairingState, SyncStatus } from "./schema.js";

const NOW: number = 1_800_000_000;
const STATUS: SyncStatus = {
  on: true,
  syncing: false,
  arrivals: 0,
  filesLeft: 0,
  receiving: { active: false, filesLeft: 0, bytesTotal: 0, bytesLeft: 0 },
  sending: { active: false, filesLeft: 0, bytesTotal: 0, bytesLeft: 0 },
  lastSyncs: [{ id: "b", at: NOW - 120, relayed: false }],
  pairing: { state: "idle" },
};
const OTHER: Device = { id: "b", name: "Laptop", standing: "approved", isThisOne: false };

describe("ago", () => {
  it.each<[number, string]>([
    [-5, "just now"],
    [59, "just now"],
    [60, "1 minute ago"],
    [3599, "59 minutes ago"],
    [3600, "1 hour ago"],
    [7200, "2 hours ago"],
  ])("says how long ago %j seconds were", (seconds: number, expected: string) => {
    expect(ago(NOW - seconds, NOW)).toBe(expected);
  });
});

describe("syncLine", () => {
  it.each<[string, Partial<SyncStatus>, string]>([
    ["off", { on: false }, "This vault is on this device only. Nothing goes over the network."],
    ["level", {}, "Up to date."],
    ["alone", { lastSyncs: [] }, "Looking for your other devices…"],
    ["comparing", { syncing: true }, "Syncing…"],
    ["receiving", { syncing: true, filesLeft: 2 }, "Receiving files: 2 files left."],
    ["stopped halfway", { filesLeft: 1 }, "Still to arrive: 1 file."],
    [
      "relayed",
      { lastSyncs: [{ id: "b", at: NOW, relayed: true }] },
      "Up to date. Going through a relay, which is slow for large files.",
    ],
  ])("tells a sync that is %s", (_: string, change: Partial<SyncStatus>, expected: string) => {
    expect(syncLine({ ...STATUS, ...change })).toBe(expected);
  });
});

describe("deviceDetail", () => {
  it.each<[string, Partial<Device>, string]>([
    ["this device", { isThisOne: true }, "This device."],
    ["the creator", { isThisOne: true, standing: "creator" }, "This device. It created the vault."],
    ["a synced device", {}, "Synced 2 minutes ago."],
    ["a device that is off", { id: "c" }, "Not reached since you unlocked."],
    ["another creator", { standing: "creator" }, "Created the vault. Synced 2 minutes ago."],
    ["a stranger", { standing: "waiting" }, "Not added: nothing is sent to it."],
    [
      "a removed device",
      { standing: "removed" },
      "Removed. It keeps what it had, and gets nothing new once your other devices know.",
    ],
  ])("describes %s", (_: string, change: Partial<Device>, expected: string) => {
    expect(deviceDetail({ ...OTHER, ...change }, STATUS, NOW)).toBe(expected);
  });
});

describe("deviceName", () => {
  it("falls back for a device that has not said its name", () => {
    expect([deviceName(OTHER), deviceName({ name: null })]).toEqual(["Laptop", "New device"]);
  });
});

describe("canChangeOthers", () => {
  it.each<[Device["standing"], boolean]>([
    ["creator", true],
    ["approved", true],
    ["waiting", false],
    ["removed", false],
  ])("on a device that is %s", (standing: Device["standing"], expected: boolean) => {
    expect(canChangeOthers([OTHER, { ...OTHER, id: "a", standing, isThisOne: true }])).toBe(
      expected,
    );
  });
});

describe("isRemovable", () => {
  it.each<[string, Partial<Device>, boolean, boolean]>([
    ["an added device", {}, true, true],
    ["a device that waits", { standing: "waiting" }, true, true],
    ["an added device, by one that may not", {}, false, false],
    ["the creator", { standing: "creator" }, true, false],
    ["a removed device", { standing: "removed" }, true, false],
    ["this device", { isThisOne: true }, true, false],
  ])("for %s", (_: string, change: Partial<Device>, mayChange: boolean, expected: boolean) => {
    expect(isRemovable({ ...OTHER, ...change }, mayChange)).toBe(expected);
  });
});

describe("isRenamable", () => {
  it.each<[string, Partial<Device>, boolean, boolean]>([
    ["an added device", {}, true, true],
    ["the creator", { standing: "creator" }, true, true],
    ["a device that waits", { standing: "waiting" }, true, false],
    ["a removed device", { standing: "removed" }, true, false],
    ["an added device, by one that may not", {}, false, false],
    ["this device, which waits", { isThisOne: true, standing: "waiting" }, false, true],
  ])("for %s", (_: string, change: Partial<Device>, mayChange: boolean, expected: boolean) => {
    expect(isRenamable({ ...OTHER, ...change }, mayChange)).toBe(expected);
  });
});

describe("pairingView", () => {
  it.each<[PairingState, PairingStep]>([
    [{ state: "idle" }, "failed"],
    [{ state: "waiting", secondsLeft: 61 }, "waiting"],
    [{ state: "asking", name: "Laptop" }, "asking"],
    [{ state: "sending" }, "sending"],
    [{ state: "added", name: "Laptop" }, "added"],
    [{ state: "declined" }, "failed"],
  ])("for %j shows the step %s", (state: PairingState, step: PairingStep) => {
    expect(pairingView(state).step).toBe(step);
  });

  it("says why a device was not added", () => {
    const view: PairingView = pairingView({ state: "failed", reason: "It left." });
    expect([view.step, view.message]).toEqual(["failed", "It left."]);
  });

  it("keeps the name a device gives itself out of the words around it", () => {
    const view: PairingView = pairingView({ state: "asking", name: "Click Add" });
    expect([view.name, `${view.title} ${view.message}`.includes("Click Add")]).toEqual([
      "Click Add",
      false,
    ]);
  });
});
