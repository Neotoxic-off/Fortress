import { describe, expect, it } from "vitest";

import type { FileNode, FolderNode, VaultNode } from "./model.js";
import { DEFAULT_LOOK, type Look } from "./look.js";
import {
  type NewRecoveryKey,
  parseErrorCode,
  parseErrorMessage,
  parseExplorerMenu,
  parseHandoffOffer,
  parseHandoffStarted,
  parseImportProgress,
  parseNewRecoveryKey,
  parseNode,
  parseNodes,
  parsePasswordChange,
  parsePreferences,
  parseReauthStatus,
  parseRecoveryKey,
  parseRekeyedKey,
  parseSealStarted,
  parseShortcutCount,
  parseStatus,
  parseStringList,
  parseUpdateStatus,
  SchemaError,
  parseDevices,
  parseJoin,
  parseNearby,
  parsePeople,
  parseSharedFolders,
  parseSync,
} from "./schema.js";
import type { ImportProgress, Status } from "./schema.js";

const FOLDER: FolderNode = { id: "f1", parent: null, name: "Docs", modified: 10, kind: "folder" };
const FILE: FileNode = {
  id: "n1",
  parent: "f1",
  name: "note.txt",
  modified: 20,
  kind: "file",
  size: 1500,
  mime: "text/plain",
  taken: "2021-07-04T09:30:15",
};
const STATUS: Status = {
  vaultPath: "C:\\Vault",
  defaultLocation: "C:\\Users\\neo",
  initialized: true,
  unlocked: false,
  showing: false,
  minPasswordLength: 10,
  hasRecoveryKey: true,
  recoveryKeyUnconfirmed: false,
  staleBackup: null,
  rekeyPending: false,
  lastBackup: null,
  backupFolder: null,
  holdsFiles: false,
  logFormat: false,
  oneDriveFolders: [],
};
const PROGRESS: ImportProgress = {
  running: true,
  totalFiles: 3,
  doneFiles: 1,
  totalBytes: 3000,
  doneBytes: 1000,
  current: "C:\\photo.png",
  failures: [{ path: "C:\\locked.txt", reason: "Access denied" }],
  cancelled: false,
  duplicates: 2,
  skipped: 0,
  repaired: 0,
};

describe("parseNode", () => {
  it.each<[string, FolderNode | FileNode]>([
    ["a folder", FOLDER],
    ["a file", FILE],
    ["a file with no date taken", { ...FILE, taken: null }],
  ])("parses %s", (_: string, node: FolderNode | FileNode): void => {
    const parsed: VaultNode = parseNode(node);

    expect(parsed).toEqual(node);
  });

  it("drops fields that do not belong to the kind", () => {
    const parsed: VaultNode = parseNode({ ...FOLDER, size: 5, mime: "text/plain" });

    expect(parsed).toEqual(FOLDER);
  });

  it.each<[string, Readonly<Record<string, unknown>>, string]>([
    ["a missing id", { ...FOLDER, id: undefined }, "id"],
    ["a numeric id", { ...FOLDER, id: 1 }, "id"],
    ["a missing parent", { ...FOLDER, parent: undefined }, "parent"],
    ["a numeric parent", { ...FOLDER, parent: 1 }, "parent"],
    ["a missing name", { ...FOLDER, name: undefined }, "name"],
    ["a null name", { ...FOLDER, name: null }, "name"],
    ["a text modified time", { ...FOLDER, modified: "10" }, "modified"],
    ["a NaN modified time", { ...FOLDER, modified: Number.NaN }, "modified"],
    ["an infinite modified time", { ...FOLDER, modified: Number.POSITIVE_INFINITY }, "modified"],
    ["a missing kind", { ...FOLDER, kind: undefined }, "kind"],
    ["a file without size", { ...FILE, size: undefined }, "size"],
    ["a file with a text size", { ...FILE, size: "1500" }, "size"],
    ["a file without mime", { ...FILE, mime: undefined }, "mime"],
    ["a file without taken", { ...FILE, taken: undefined }, "taken"],
    ["a file with a numeric taken", { ...FILE, taken: 1_625_391_015 }, "taken"],
  ])("rejects %s", (_: string, value: Readonly<Record<string, unknown>>, key: string): void => {
    const act: () => unknown = (): unknown => parseNode(value);

    expect(act).toThrow(SchemaError);
    expect(act).toThrow(new SchemaError(`A vault item has no valid "${key}".`));
  });

  it("rejects an unknown kind", () => {
    const act: () => unknown = (): unknown => parseNode({ ...FOLDER, kind: "link" });

    expect(act).toThrow(SchemaError);
    expect(act).toThrow(new SchemaError('A vault item has an unknown kind "link".'));
  });

  it.each<[string, unknown]>([
    ["null", null],
    ["text", "folder"],
    ["a number", 3],
    ["an array", [FOLDER]],
  ])("rejects %s as not an object", (_: string, value: unknown): void => {
    const act: () => unknown = (): unknown => parseNode(value);

    expect(act).toThrow(SchemaError);
    expect(act).toThrow(new SchemaError("A vault item is not an object."));
  });
});

describe("parseNodes", () => {
  it("parses a list of nodes", () => {
    const parsed: VaultNode[] = parseNodes([FOLDER, FILE]);

    expect(parsed).toEqual([FOLDER, FILE]);
  });

  it("parses an empty list", () => {
    const parsed: VaultNode[] = parseNodes([]);

    expect(parsed).toEqual([]);
  });

  it("rejects a value that is not a list", () => {
    const act: () => unknown = (): unknown => parseNodes({ 0: FOLDER });

    expect(act).toThrow(SchemaError);
    expect(act).toThrow(new SchemaError("The vault contents is not a list."));
  });

  it("rejects a list holding a bad node", () => {
    const act: () => unknown = (): unknown => parseNodes([FOLDER, null]);

    expect(act).toThrow(SchemaError);
    expect(act).toThrow(new SchemaError("A vault item is not an object."));
  });
});

describe("parseStringList", () => {
  it("parses a list of text", () => {
    const parsed: string[] = parseStringList(["C:\\a.txt", "/b.txt"]);

    expect(parsed).toEqual(["C:\\a.txt", "/b.txt"]);
  });

  it("rejects a value that is not a list", () => {
    const act: () => unknown = (): unknown => parseStringList("C:\\a.txt");

    expect(act).toThrow(SchemaError);
    expect(act).toThrow(new SchemaError("The path list is not a list."));
  });

  it("rejects an item that is not text", () => {
    const act: () => unknown = (): unknown => parseStringList(["C:\\a.txt", 1]);

    expect(act).toThrow(SchemaError);
    expect(act).toThrow(new SchemaError("The path list holds something that is not text."));
  });
});

describe("parseStatus", () => {
  it.each<[string, Status]>([
    ["a status with a vault path", STATUS],
    ["a status without vault path", { ...STATUS, vaultPath: null }],
    ["a status with a stale backup", { ...STATUS, staleBackup: "C:\\Vault\\vault.json.bak" }],
    ["a status with OneDrive folders", { ...STATUS, oneDriveFolders: ["C:\\Users\\me\\OneDrive"] }],
    ["a status with a backup time", { ...STATUS, lastBackup: 1_800_000_000, holdsFiles: true }],
    ["a status with an unfinished re-key", { ...STATUS, rekeyPending: true }],
  ])("parses %s", (_: string, status: Status): void => {
    const parsed: Status = parseStatus(status);

    expect(parsed).toEqual(status);
  });

  it.each<[string, Readonly<Record<string, unknown>>, string]>([
    ["a missing vault path", { ...STATUS, vaultPath: undefined }, "vaultPath"],
    ["a numeric default location", { ...STATUS, defaultLocation: 1 }, "defaultLocation"],
    ["a text initialized flag", { ...STATUS, initialized: "true" }, "initialized"],
    ["a missing unlocked flag", { ...STATUS, unlocked: undefined }, "unlocked"],
    ["a missing minimum length", { ...STATUS, minPasswordLength: undefined }, "minPasswordLength"],
    ["a missing recovery key flag", { ...STATUS, hasRecoveryKey: undefined }, "hasRecoveryKey"],
    ["a missing stale backup", { ...STATUS, staleBackup: undefined }, "staleBackup"],
    ["a numeric stale backup", { ...STATUS, staleBackup: 1 }, "staleBackup"],
    [
      "a missing unconfirmed key flag",
      { ...STATUS, recoveryKeyUnconfirmed: undefined },
      "recoveryKeyUnconfirmed",
    ],
    ["a missing re-key flag", { ...STATUS, rekeyPending: undefined }, "rekeyPending"],
    ["a text backup time", { ...STATUS, lastBackup: "today" }, "lastBackup"],
    ["a missing files flag", { ...STATUS, holdsFiles: undefined }, "holdsFiles"],
    ["a missing format flag", { ...STATUS, logFormat: undefined }, "logFormat"],
  ])("rejects %s", (_: string, value: Readonly<Record<string, unknown>>, key: string): void => {
    const act: () => unknown = (): unknown => parseStatus(value);

    expect(act).toThrow(SchemaError);
    expect(act).toThrow(new SchemaError(`The vault status has no valid "${key}".`));
  });

  it.each<[string, unknown]>([
    ["missing", undefined],
    ["holding a number", [1]],
  ])("rejects OneDrive folders %s", (_: string, folders: unknown): void => {
    const act: () => unknown = (): unknown => parseStatus({ ...STATUS, oneDriveFolders: folders });

    expect(act).toThrow(SchemaError);
  });

  it("rejects a value that is not an object", () => {
    const act: () => unknown = (): unknown => parseStatus(null);

    expect(act).toThrow(SchemaError);
    expect(act).toThrow(new SchemaError("The vault status is not an object."));
  });
});

describe("parseRekeyedKey", () => {
  it.each(["ABCD-EFGH", null])("reads %s", (recoveryKey: string | null) => {
    expect(parseRekeyedKey({ recoveryKey })).toBe(recoveryKey);
  });

  it("refuses a reply without a key field", () => {
    expect(() => parseRekeyedKey({})).toThrow("recoveryKey");
  });
});

describe("parseRecoveryKey", () => {
  it("returns the key of a reply", () => {
    const parsed: string = parseRecoveryKey({ recoveryKey: "ABCD-EFGH" });

    expect(parsed).toBe("ABCD-EFGH");
  });

  it("rejects a reply without a key", () => {
    const act: () => unknown = (): unknown => parseRecoveryKey({});

    expect(act).toThrow(new SchemaError('The recovery key reply has no valid "recoveryKey".'));
  });
});

describe("parseNewRecoveryKey", () => {
  it.each<[string, string | null]>([
    ["no stale backup", null],
    ["a stale backup", "C:\\Vault\\vault.json.bak"],
  ])("parses a reply with %s", (_: string, staleBackup: string | null): void => {
    const parsed: NewRecoveryKey = parseNewRecoveryKey({ recoveryKey: "ABCD-EFGH", staleBackup });

    expect(parsed).toEqual({ recoveryKey: "ABCD-EFGH", staleBackup });
  });

  it.each<[string, Readonly<Record<string, unknown>>, string]>([
    ["a missing key", { staleBackup: null }, "recoveryKey"],
    ["a missing stale backup", { recoveryKey: "ABCD-EFGH" }, "staleBackup"],
    ["a numeric stale backup", { recoveryKey: "ABCD-EFGH", staleBackup: 1 }, "staleBackup"],
  ])("rejects %s", (_: string, value: Readonly<Record<string, unknown>>, key: string): void => {
    const act: () => unknown = (): unknown => parseNewRecoveryKey(value);

    expect(act).toThrow(new SchemaError(`The recovery key reply has no valid "${key}".`));
  });
});

describe("parsePasswordChange", () => {
  it.each<[string, string | null]>([
    ["no stale backup", null],
    ["a stale backup", "C:\\Vault\\vault.json.bak"],
  ])("returns %s", (_: string, staleBackup: string | null): void => {
    const parsed: string | null = parsePasswordChange({ staleBackup });

    expect(parsed).toBe(staleBackup);
  });

  it.each<[string, unknown]>([
    ["a missing stale backup", {}],
    ["a numeric stale backup", { staleBackup: 1 }],
  ])("rejects %s", (_: string, value: unknown): void => {
    const act: () => unknown = (): unknown => parsePasswordChange(value);

    expect(act).toThrow(new SchemaError('The password change reply has no valid "staleBackup".'));
  });
});

describe("parseSealStarted", () => {
  it("parses the passphrase and the progress", () => {
    const reply: { passphrase: string; progress: ImportProgress } = {
      passphrase: "0123-4567",
      progress: PROGRESS,
    };

    expect(parseSealStarted(reply)).toEqual(reply);
  });

  it.each([[{ progress: PROGRESS }], [{ passphrase: "0123-4567" }], [null]])(
    "rejects %j",
    (value: unknown) => {
      expect(() => parseSealStarted(value)).toThrow(SchemaError);
    },
  );
});

describe("parseExplorerMenu", () => {
  it("reads whether the menu entry is on", () => {
    expect(parseExplorerMenu({ enabled: true })).toBe(true);
  });

  it("rejects a setting that is not a flag", () => {
    expect(() => parseExplorerMenu({ enabled: "yes" })).toThrow(SchemaError);
  });
});

describe("parseHandoffOffer", () => {
  const offer: {
    id: string;
    items: { path: string; sentAs: string; folder: boolean }[];
    refused: { path: string; reason: string }[];
  } = {
    id: "h1",
    items: [{ path: "D:\\it's a.txt", sentAs: "Z:\\a.txt", folder: false }],
    refused: [{ path: "C:\\Vault", reason: "It is the vault." }],
  };

  it.each<[string, unknown]>([
    ["an offer", offer],
    ["nothing waiting", null],
  ])("reads %s", (_: string, value: unknown) => {
    expect(parseHandoffOffer(value)).toEqual(value);
  });

  it.each<[string, unknown]>([
    ["no id", { ...offer, id: undefined }],
    ["no items", { ...offer, items: undefined }],
    ["an item that is only text", { ...offer, items: ["C:\\a.txt"] }],
    ["an item of no kind", { ...offer, items: [{ path: "C:\\a.txt", sentAs: null }] }],
    ["no refused list", { ...offer, refused: undefined }],
  ])("rejects an offer with %s", (_: string, value: unknown) => {
    expect(() => parseHandoffOffer(value)).toThrow(SchemaError);
  });
});

describe("parseHandoffStarted", () => {
  it.each<[string, unknown]>([
    ["a started import", { progress: PROGRESS, leftOut: [] }],
    ["nothing left to add", { progress: null, leftOut: [{ path: "a", reason: "changed" }] }],
  ])("reads %s", (_: string, value: unknown) => {
    expect(parseHandoffStarted(value)).toEqual(value);
  });

  it.each<[string, unknown]>([
    ["nothing", null],
    ["no progress", { leftOut: [] }],
    ["no list of items left out", { progress: PROGRESS }],
  ])("rejects %s", (_: string, value: unknown) => {
    expect(() => parseHandoffStarted(value)).toThrow(SchemaError);
  });
});

describe("parseImportProgress", () => {
  it("parses the progress and its failures", () => {
    const parsed: ImportProgress = parseImportProgress(PROGRESS);

    expect(parsed).toEqual(PROGRESS);
  });

  it("parses a progress without current file or failures", () => {
    const progress: ImportProgress = { ...PROGRESS, current: null, failures: [] };

    const parsed: ImportProgress = parseImportProgress(progress);

    expect(parsed).toEqual(progress);
  });

  it.each<[string, unknown, string]>([
    ["a failure without reason", { path: "C:\\x" }, 'An import failure has no valid "reason".'],
    ["a failure without path", { reason: "Denied" }, 'An import failure has no valid "path".'],
    ["a failure that is not an object", "C:\\x", "An import failure is not an object."],
  ])("rejects %s", (_: string, failure: unknown, message: string): void => {
    const act: () => unknown = (): unknown =>
      parseImportProgress({ ...PROGRESS, failures: [failure] });

    expect(act).toThrow(SchemaError);
    expect(act).toThrow(new SchemaError(message));
  });

  it("rejects a missing failures list", () => {
    const act: () => unknown = (): unknown =>
      parseImportProgress({ ...PROGRESS, failures: undefined });

    expect(act).toThrow(SchemaError);
    expect(act).toThrow(new SchemaError("The import failures is not a list."));
  });

  it("rejects a missing field", () => {
    const act: () => unknown = (): unknown =>
      parseImportProgress({ ...PROGRESS, doneBytes: undefined });

    expect(act).toThrow(SchemaError);
    expect(act).toThrow(new SchemaError('The import progress has no valid "doneBytes".'));
  });

  it("rejects a text duplicates count", () => {
    const act: () => unknown = (): unknown => parseImportProgress({ ...PROGRESS, duplicates: "2" });

    expect(act).toThrow(new SchemaError('The import progress has no valid "duplicates".'));
  });

  it("rejects a text skipped count", () => {
    const act: () => unknown = (): unknown => parseImportProgress({ ...PROGRESS, skipped: "1" });

    expect(act).toThrow(new SchemaError('The import progress has no valid "skipped".'));
  });

  it("rejects a value that is not an object", () => {
    const act: () => unknown = (): unknown => parseImportProgress([]);

    expect(act).toThrow(SchemaError);
    expect(act).toThrow(new SchemaError("The import progress is not an object."));
  });
});

describe("parseErrorMessage", () => {
  it.each<[string, unknown, string | null]>([
    ["reads the error text", { error: "Wrong password." }, "Wrong password."],
    ["is null without error field", {}, null],
    ["is null for a non-text error", { error: 3 }, null],
    ["is null for null", null, null],
    ["is null for text", "Wrong password.", null],
    ["is null for an array", ["Wrong password."], null],
  ])("%s", (_: string, body: unknown, expected: string | null): void => {
    const message: string | null = parseErrorMessage(body);

    expect(message).toBe(expected);
  });
});

describe("parsePreferences", () => {
  const valid: {
    theme: string;
    viewMode: string;
    contentProtection: boolean;
    autoLockMinutes: number;
    sort: { key: string; direction: string };
    checkUpdates: boolean;
    animatedBackground: boolean;
    look: Look;
    importExplained: boolean;
  } = {
    theme: "midnight",
    viewMode: "list",
    contentProtection: false,
    autoLockMinutes: 1,
    sort: { key: "modified", direction: "descending" },
    checkUpdates: true,
    animatedBackground: false,
    look: DEFAULT_LOOK,
    importExplained: true,
  };

  it("reads a valid payload", () => {
    expect(parsePreferences(valid)).toEqual(valid);
  });

  it.each<[string, unknown]>([
    ["an unknown theme", { ...valid, theme: "neon" }],
    ["a capitalized theme", { ...valid, theme: "Rose" }],
    ["an unknown view mode", { ...valid, viewMode: "columns" }],
    ["a text flag", { ...valid, contentProtection: "yes" }],
    ["a missing flag", { theme: "rose", viewMode: "grid", sort: valid.sort }],
    ["a missing sort", { theme: "rose", viewMode: "grid", contentProtection: true }],
    ["an unknown sort key", { ...valid, sort: { key: "colour", direction: "ascending" } }],
    ["an unknown sort direction", { ...valid, sort: { key: "size", direction: "up" } }],
    ["a sort without direction", { ...valid, sort: { key: "size" } }],
    ["a text sort", { ...valid, sort: "size" }],
    ["an auto-lock delay Settings does not offer", { ...valid, autoLockMinutes: 10 }],
    ["an auto-lock delay as text", { ...valid, autoLockMinutes: "5" }],
    ["an update flag as text", { ...valid, checkUpdates: "yes" }],
    ["a missing update flag", { ...valid, checkUpdates: undefined }],
    ["a background flag as text", { ...valid, animatedBackground: "no" }],
    ["a missing look", { ...valid, look: undefined }],
    ["an unknown scene", { ...valid, look: { ...DEFAULT_LOOK, scene: "lava" } }],
    ["a missing background flag", { ...valid, animatedBackground: undefined }],
    ["an import flag as text", { ...valid, importExplained: "yes" }],
    ["a missing import flag", { ...valid, importExplained: undefined }],
    [
      "a missing auto-lock delay",
      { theme: "rose", viewMode: "grid", contentProtection: true, sort: valid.sort },
    ],
    ["a list", [valid]],
    ["nothing", null],
  ])("rejects %s", (_case: string, value: unknown) => {
    expect(() => parsePreferences(value)).toThrow(SchemaError);
  });
});

describe("parseShortcutCount", () => {
  it("parses the count", () => {
    expect(parseShortcutCount({ count: 3 })).toBe(3);
  });

  it("rejects a reply without a count", () => {
    const act: () => unknown = (): unknown => parseShortcutCount({});

    expect(act).toThrow(new SchemaError('The shortcut count has no valid "count".'));
  });
});

describe("parseUpdateStatus", () => {
  it.each<[string, unknown]>([
    ["idle", { state: "idle" }],
    ["up to date", { state: "upToDate" }],
    ["an offer", { state: "available", version: "0.2.0", notes: "- Faster" }],
    ["an install that finished", { state: "installed", version: "0.2.0", notes: "" }],
    ["a failure", { state: "failed", message: "Could not check for updates: offline." }],
  ])("reads %s", (_case: string, value: unknown) => {
    expect(parseUpdateStatus(value)).toEqual(value);
  });

  it.each<[string, unknown]>([
    ["an unknown state", { state: "downloading" }],
    ["an offer without notes", { state: "available", version: "0.2.0" }],
    ["an offer with a numeric version", { state: "available", version: 2, notes: "" }],
    ["a failure without a message", { state: "failed" }],
    ["nothing", null],
  ])("rejects %s", (_case: string, value: unknown) => {
    expect(() => parseUpdateStatus(value)).toThrow(SchemaError);
  });
});

describe("parseErrorCode", () => {
  it.each<[string, unknown, string | null]>([
    ["reads the code", { error: "Confirm it is you first.", code: "reauth" }, "reauth"],
    ["is null without code field", { error: "Wrong password." }, null],
    ["is null for a non-text code", { code: 403 }, null],
    ["is null for null", null, null],
  ])("%s", (_: string, body: unknown, expected: string | null): void => {
    expect(parseErrorCode(body)).toBe(expected);
  });
});

describe("parseReauthStatus", () => {
  it("reads whether Hello is offered and the confirmation holds", () => {
    expect(parseReauthStatus({ hello: true, fresh: false })).toEqual({ hello: true, fresh: false });
  });

  it.each<[string, unknown]>([
    ["a missing field", { hello: true }],
    ["a field of another type", { hello: "yes", fresh: false }],
    ["no object", null],
  ])("refuses %s", (_: string, body: unknown): void => {
    expect(() => parseReauthStatus(body)).toThrow(SchemaError);
  });
});

const SYNC: Readonly<Record<string, unknown>> = {
  on: true,
  syncing: false,
  arrivals: 2,
  filesLeft: 1,
  receiving: { active: true, filesLeft: 1, bytesTotal: 100, bytesLeft: 40 },
  sending: { active: false, filesLeft: 0, bytesTotal: 0, bytesLeft: 0 },
  lastSyncs: [{ id: "b", at: 1_800_000_000, relayed: false }],
  pairing: { state: "idle" },
};

describe("parseSync", () => {
  it.each<[Readonly<Record<string, unknown>>]>([
    [{ state: "idle" }],
    [{ state: "waiting", secondsLeft: 60 }],
    [{ state: "asking", name: "Laptop" }],
    [{ state: "sending" }],
    [{ state: "added", name: "Laptop" }],
    [{ state: "declined" }],
    [{ state: "failed", reason: "It left." }],
  ])("reads a sync whose pairing is %j", (pairing: Readonly<Record<string, unknown>>) => {
    expect(parseSync({ ...SYNC, pairing })).toEqual({ ...SYNC, pairing });
  });

  it.each<[string, unknown]>([
    ["an unknown pairing", { ...SYNC, pairing: { state: "open" } }],
    ["a name that is missing", { ...SYNC, pairing: { state: "asking" } }],
    ["no transfer", { ...SYNC, sending: null }],
    ["last syncs that are no list", { ...SYNC, lastSyncs: {} }],
    ["no object", null],
  ])("rejects %s", (_: string, value: unknown) => {
    expect(() => parseSync(value)).toThrow(SchemaError);
  });
});

describe("parseSharedFolders", () => {
  const open: Readonly<Record<string, unknown>> = {
    id: "a",
    name: "Trip",
    state: "open",
    role: "viewer",
    arrivals: 2,
    filesLeft: 1,
  };

  it.each<[string, Readonly<Record<string, unknown>>]>([
    ["an open folder", open],
    ["one the user was removed from", { ...open, role: null }],
    ["an older one", { id: "a", name: "Trip", state: "older", reason: "Older." }],
    ["one that is gone", { id: "a", name: "Trip", state: "missing" }],
  ])("reads %s", (_: string, folder: Readonly<Record<string, unknown>>) => {
    expect(parseSharedFolders([folder])).toEqual([folder]);
  });

  it.each<[string, unknown]>([
    ["an unknown role", [{ ...open, role: "admin" }]],
    ["an unknown state", [{ ...open, state: "closed" }]],
    ["a failure without a reason", [{ id: "a", name: "Trip", state: "failed" }]],
    ["no list", {}],
  ])("rejects %s", (_: string, value: unknown) => {
    expect(() => parseSharedFolders(value)).toThrow(SchemaError);
  });
});

describe("parsePeople", () => {
  const person: Readonly<Record<string, unknown>> = {
    id: "a",
    name: null,
    role: "owner",
    isMe: true,
    isFounder: true,
  };

  it("reads someone who never synced", () => {
    expect(parsePeople([person])).toEqual([person]);
  });

  it("rejects someone without an id", () => {
    expect(() => parsePeople([{ ...person, id: 3 }])).toThrow(SchemaError);
  });
});

describe("parseDevices", () => {
  const device: Readonly<Record<string, unknown>> = {
    id: "b",
    name: null,
    standing: "approved",
    isThisOne: false,
  };

  it("reads the list", () => {
    const list: Readonly<Record<string, unknown>> = {
      devices: [device],
      canManage: true,
      relay: null,
    };
    expect(parseDevices(list)).toEqual(list);
  });

  it("rejects an unknown standing", () => {
    const devices: unknown[] = [{ ...device, standing: "admin" }];
    expect(() => parseDevices({ devices, canManage: true, relay: null })).toThrow(SchemaError);
  });
});

describe("parseNearby", () => {
  it("reads the devices", () => {
    const found: unknown[] = [{ name: "STUDIO-PC", code: "fortress1-00" }];
    expect(parseNearby(found)).toEqual(found);
  });

  it.each<[unknown]>([[{}], [[{ name: "STUDIO-PC" }]]])("rejects %j", (value: unknown) => {
    expect(() => parseNearby(value)).toThrow(SchemaError);
  });
});

describe("parseJoin", () => {
  it.each<[Readonly<Record<string, unknown>>]>([
    [{ state: "idle" }],
    [{ state: "waiting" }],
    [{ state: "arrived" }],
    [{ state: "joined" }],
    [{ state: "failed", reason: "It was declined." }],
  ])("reads %j", (join: Readonly<Record<string, unknown>>) => {
    expect(parseJoin(join)).toEqual(join);
  });

  it("rejects a failure without a reason", () => {
    expect(() => parseJoin({ state: "failed" })).toThrow(SchemaError);
  });
});
