import { formatCount } from "./model.js";
import type { Device, PairingState, SyncStatus } from "./schema.js";

const MINUTE_SECONDS: number = 60;
const HOUR_SECONDS: number = 60 * MINUTE_SECONDS;

const OFF: string = "This vault is on this PC only. Nothing goes over the network.";
const LOOKING: string = "Looking for your other PCs…";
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
  return device.name ?? "New PC";
}

/** What the list says under the name of a device. */
export function deviceDetail(device: Device, status: SyncStatus, now: number): string {
  if (device.isThisOne) {
    return device.standing === "creator" ? "This PC. It created the vault." : "This PC.";
  }
  if (device.standing === "removed") {
    return "Removed. It keeps what it had, and gets nothing new once your other PCs know.";
  }
  if (device.standing === "waiting") return "Not added: nothing is sent to it.";
  const last: { at: number } | undefined = status.lastSyncs.find(
    (sync: { id: string }) => sync.id === device.id,
  );
  const synced: string =
    last === undefined ? "Not reached since you unlocked." : `Synced ${ago(last.at, now)}.`;
  return device.standing === "creator" ? `Created the vault. ${synced}` : synced;
}

/** The creator may remove the devices it added; never itself. */
export function isRemovable(device: Device, canManage: boolean): boolean {
  return canManage && device.standing === "approved" && !device.isThisOne;
}

/** What the Add Device dialog shows for each step. */
export interface PairingView {
  readonly message: string;
  /** What the other PC calls itself, which may be made up to mislead: shown on a line of its own. */
  readonly name: string | null;
  /** The code still works: show it. */
  readonly code: boolean;
  /** The number both PCs show, with the question about it. */
  readonly number: string | null;
  readonly ended: boolean;
}

export function pairingView(pairing: PairingState): PairingView {
  const base: PairingView = { message: "", name: null, code: false, number: null, ended: false };
  switch (pairing.state) {
    case "idle":
      return { ...base, message: "This code no longer works. Make a new one.", ended: true };
    case "waiting": {
      const minutes: number = Math.max(1, Math.ceil(pairing.secondsLeft / MINUTE_SECONDS));
      const left: string = formatCount(minutes, "minute");
      return { ...base, message: `It works once, for ${left} more.`, code: true };
    }
    case "asking":
      return {
        ...base,
        message: "This PC wants to join. Add it only if it shows this same number:",
        name: pairing.name,
        number: pairing.number,
      };
    case "sending":
      return { ...base, message: "Adding the PC…" };
    case "added":
      return {
        ...base,
        message:
          "This PC is added. Type the vault’s password on it; its files then arrive while both PCs are unlocked.",
        name: pairing.name,
        ended: true,
      };
    case "declined":
      return { ...base, message: "The PC was not added. It received nothing.", ended: true };
    case "failed":
      return { ...base, message: pairing.reason, ended: true };
  }
}
