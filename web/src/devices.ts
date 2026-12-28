import { formatCount } from "./model.js";
import type { Device, PairingState, SyncStatus } from "./schema.js";

const MINUTE_SECONDS: number = 60;
const HOUR_SECONDS: number = 60 * MINUTE_SECONDS;

const OFF: string = "This vault is on this device only. Nothing goes over the network.";
const LOOKING: string = "Looking for your other devices…";
const UP_TO_DATE: string = "Up to date.";
const RELAYED: string = "Going through a relay, which is slow for large files.";

/** "just now", "5 minutes ago" or "2 hours ago"; both times in seconds since 1970. */
export function ago(at: number, now: number): string {
  const seconds: number = now - at;
  if (seconds < MINUTE_SECONDS) return "just now";
  if (seconds < HOUR_SECONDS) {
    return `${formatCount(Math.floor(seconds / MINUTE_SECONDS), "minute")} ago`;
  }
  return `${formatCount(Math.floor(seconds / HOUR_SECONDS), "hour")} ago`;
}

/** The line of the Sync row. */
export function syncLine(status: SyncStatus): string {
  if (!status.on) return OFF;
  const left: string = formatCount(status.filesLeft, "file");
  let line: string = UP_TO_DATE;
  if (status.syncing) line = status.filesLeft > 0 ? `Receiving files: ${left} left.` : "Syncing…";
  else if (status.filesLeft > 0) line = `Still to arrive: ${left}.`;
  else if (status.lastSyncs.length === 0) line = LOOKING;
  const relayed: boolean = status.lastSyncs.some((sync: { relayed: boolean }) => sync.relayed);
  return relayed ? `${line} ${RELAYED}` : line;
}

export function deviceName(device: Pick<Device, "name">): string {
  return device.name ?? "New device";
}

/** What the list says under the name of a device. */
export function deviceDetail(device: Device, status: SyncStatus, now: number): string {
  if (device.isThisOne) {
    return device.standing === "creator" ? "This device. It created the vault." : "This device.";
  }
  if (device.standing === "removed") {
    return "Removed. It keeps what it had, and gets nothing new once your other devices know.";
  }
  if (device.standing === "waiting") return "Not added: nothing is sent to it.";
  const last: { at: number } | undefined = status.lastSyncs.find(
    (sync: { id: string }) => sync.id === device.id,
  );
  const synced: string =
    last === undefined ? "Not reached since you unlocked." : `Synced ${ago(last.at, now)}.`;
  return device.standing === "creator" ? `Created the vault. ${synced}` : synced;
}

/** The creator and the PCs it added may remove and rename the others. */
export function canChangeOthers(devices: readonly Device[]): boolean {
  return devices.some(
    ({ isThisOne, standing }: Device) =>
      isThisOne && (standing === "creator" || standing === "approved"),
  );
}

/** Any PC but the creator and this one, unless it is out already. */
export function isRemovable(device: Device, mayChange: boolean): boolean {
  const isIn: boolean = device.standing === "approved" || device.standing === "waiting";
  return mayChange && isIn && !device.isThisOne;
}

/** This PC, and any other in the vault. */
export function isRenamable(device: Device, mayChange: boolean): boolean {
  const isMember: boolean = device.standing === "creator" || device.standing === "approved";
  return device.isThisOne || (mayChange && isMember);
}

/** The parts of the Add a PC dialog, one for each step. */
export type PairingStep = "waiting" | "asking" | "sending" | "added" | "failed";

/** What the Add a PC dialog shows for each step. */
export interface PairingView {
  readonly step: PairingStep;
  readonly title: string;
  readonly message: string;
  /** What the other PC calls itself, which may be made up to mislead: shown on a line of its own. */
  readonly name: string | null;
}

export function pairingView(pairing: PairingState): PairingView {
  switch (pairing.state) {
    case "waiting":
      return {
        step: "waiting",
        title: "Add a Device",
        message: "On the device to add, with both on the same network:",
        name: null,
      };
    case "asking":
      return {
        step: "asking",
        title: "Type the code",
        message: "This device wants to join. Type the 6 digits it shows under “Type this code on”.",
        name: pairing.name,
      };
    case "sending":
      return {
        step: "sending",
        title: "Confirm on the other device",
        message: "The code is right. Choose “Use This Vault” on the other device to finish.",
        name: null,
      };
    case "added":
      return {
        step: "added",
        title: "Device added",
        message:
          "Now type the vault’s password on it. Keep Fortress unlocked on both devices while the files arrive.",
        name: pairing.name,
      };
    case "declined":
      return failed("It received nothing.");
    case "failed":
      return failed(pairing.reason);
    case "idle":
      return failed("The time to join is over.");
  }
}

function failed(message: string): PairingView {
  return { step: "failed", title: "The device was not added", message, name: null };
}
