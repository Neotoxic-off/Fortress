import type { ViewMode } from "./grid.js";
import { AUTO_LOCK_MINUTES, type AutoLockMinutes } from "./idle.js";
import { type Look, lookChoices } from "./look.js";
import {
  type Login,
  LOGIN_FIELDS,
  type LoginField,
  type LoginImport,
  type OneTimeCode,
  type PastPassword,
} from "./logins.js";
import { FOLDER_COLORS, type FolderColor } from "./marks.js";
import type { FileNode, FolderNode, Marks, NodeId, VaultNode } from "./model.js";
import { SORT_DIRECTIONS, SORT_KEYS, type SortOrder } from "./sort.js";
import { THEMES, type ThemeName } from "./theme.js";

export interface Status {
  readonly vaultPath: string | null;
  readonly defaultLocation: string;
  readonly initialized: boolean;
  readonly unlocked: boolean;
  /** Show Only These is on: the server answers for the chosen files and nothing else. */
  readonly showing: boolean;
  readonly minPasswordLength: number;
  /** Only known, and only true, while the vault is unlocked. */
  readonly hasRecoveryKey: boolean;
  /** The newest recovery key was never confirmed as written down. */
  readonly recoveryKeyUnconfirmed: boolean;
  /** Only known while unlocked: a `vault.json.bak` that still opens with old secrets. */
  readonly staleBackup: string | null;
  /** Only known while unlocked: a re-key started and did not finish. */
  readonly rekeyPending: boolean;
  /** Only known while unlocked: when Back Up Vault last finished, in seconds since 1970. */
  readonly lastBackup: number | null;
  /** Only known while unlocked: the folder of that backup, whose drive may be unplugged. */
  readonly backupFolder: string | null;
  /** Only known while unlocked: the vault lists at least one file. */
  readonly holdsFiles: boolean;
  /** Only known while unlocked: the vault is of format 2, kept in device logs. */
  readonly logFormat: boolean;
  /** Where OneDrive syncs on this PC. */
  readonly oneDriveFolders: readonly string[];
}

/** A new recovery key, and the `vault.json.bak` that still opens with the previous one. */
export interface NewRecoveryKey {
  readonly recoveryKey: string;
  readonly staleBackup: string | null;
}

export interface ImportFailure {
  readonly path: string;
  readonly reason: string;
}

export interface ImportProgress {
  readonly running: boolean;
  readonly totalFiles: number;
  readonly doneFiles: number;
  readonly totalBytes: number;
  readonly doneBytes: number;
  readonly current: string | null;
  readonly failures: readonly ImportFailure[];
  /** Set once the job was asked to stop; it stops after the file in hand. */
  readonly cancelled: boolean;
  /** Files the vault already holds; while not zero, the import waits for "Skip them?". */
  readonly duplicates: number;
  /** Files skipped because the vault already held them: done, but not imported. */
  readonly skipped: number;
  /** Files Repair from Backup put back. */
  readonly repaired: number;
}

/** One item sent from Explorer, where it really is. */
export interface HandoffItem {
  readonly path: string;
  /** The path Explorer sent, when a link or a mapped drive in it leads elsewhere. */
  readonly sentAs: string | null;
  readonly folder: boolean;
}

/** The import of agreed items; null when none was left to add. */
export interface HandoffStarted {
  readonly progress: ImportProgress | null;
  /** Agreed to, but changed since. */
  readonly leftOut: readonly ImportFailure[];
}

/** Items sent from Explorer that wait for the user's answer. */
export interface HandoffOffer {
  readonly id: string;
  readonly items: readonly HandoffItem[];
  /** Left out of the import, each with the reason. */
  readonly refused: readonly ImportFailure[];
}

/** A share package being sealed, and the passphrase shown once. */
export interface SealStarted {
  readonly passphrase: string;
  readonly progress: ImportProgress;
}

export interface Preferences {
  readonly theme: ThemeName;
  readonly viewMode: ViewMode;
  readonly contentProtection: boolean;
  readonly autoLockMinutes: AutoLockMinutes;
  readonly sort: SortOrder;
  readonly checkUpdates: boolean;
  readonly animatedBackground: boolean;
  readonly look: Look;
  /** The sheet on what an import does was read and agreed to, before the first import. */
  readonly importExplained: boolean;
}

const VIEW_MODES: readonly ViewMode[] = ["grid", "list"];

export class SchemaError extends Error {
  public override readonly name: string = "SchemaError";
}

type JsonObject = Readonly<Record<string, unknown>>;
type Guard<T> = (value: unknown) => value is T;
type FieldReader = <T>(key: string, guard: Guard<T>) => T;

const isString: Guard<string> = (value: unknown): value is string => typeof value === "string";
const isBoolean: Guard<boolean> = (value: unknown): value is boolean => typeof value === "boolean";
const isNumber: Guard<number> = (value: unknown): value is number =>
  typeof value === "number" && Number.isFinite(value);
const isNullableNumber: Guard<number | null> = (value: unknown): value is number | null =>
  value === null || isNumber(value);
const isNullableString: Guard<string | null> = (value: unknown): value is string | null =>
  value === null || typeof value === "string";

function oneOf<T extends string | number>(allowed: readonly T[]): Guard<T> {
  return (value: unknown): value is T => allowed.some((item: T) => item === value);
}

function isObject(value: unknown): value is JsonObject {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function fields(value: unknown, what: string): FieldReader {
  if (!isObject(value)) throw new SchemaError(`${what} is not an object.`);
  return <T>(key: string, guard: Guard<T>): T => {
    const field: unknown = value[key];
    if (!guard(field)) throw new SchemaError(`${what} has no valid "${key}".`);
    return field;
  };
}

function parseList<T>(value: unknown, what: string, parse: (item: unknown) => T): T[] {
  if (!Array.isArray(value)) throw new SchemaError(`${what} is not a list.`);
  const items: readonly unknown[] = value;
  return items.map(parse);
}

/** `trashedAt` for an item moved to the Trash; nothing for any other. */
function parseTrashed(value: unknown): { trashedAt?: number } {
  const trashed: unknown = isObject(value) ? value["trashed"] : undefined;
  if (trashed === undefined) return {};
  return { trashedAt: fields(trashed, "A trashed item")("at", isNumber) };
}

export function parseNode(value: unknown): VaultNode {
  const read: FieldReader = fields(value, "A vault item");
  const base: {
    trashedAt?: number;
    id: string;
    parent: string | null;
    name: string;
    modified: number;
  } = {
    id: read("id", isString),
    parent: read("parent", isNullableString),
    name: read("name", isString),
    modified: read("modified", isNumber),
    ...parseTrashed(value),
  };
  const kind: string = read("kind", isString);
  if (kind === "folder") return { ...base, kind } satisfies FolderNode;
  if (kind === "file") {
    return {
      ...base,
      kind,
      size: read("size", isNumber),
      mime: read("mime", isString),
      taken: read("taken", isNullableString),
    } satisfies FileNode;
  }
  throw new SchemaError(`A vault item has an unknown kind "${kind}".`);
}

export function parseNodes(value: unknown): VaultNode[] {
  return parseList(value, "The vault contents", parseNode);
}

/** The marks of the items that have some, by item. */
export function parseMarks(value: unknown): Map<NodeId, Marks> {
  if (!isObject(value)) throw new SchemaError("The marks are not an object.");
  return new Map(
    Object.entries(value).map(([id, item]: [string, unknown]): [NodeId, Marks] => {
      const read: FieldReader = fields(item, "The marks of an item");
      const color: string | null = read("color", isNullableString);
      return [
        id,
        {
          starred: read("starred", isBoolean),
          tags: parseList(read("tags", isUnknown), "The tag list", parseTag),
          // One a newer version added shows as no color.
          color: FOLDER_COLORS.find((known: FolderColor) => known === color) ?? null,
        },
      ];
    }),
  );
}

/** The logins of the vault, without their secrets. */
export function parseLogins(value: unknown): Login[] {
  return parseList(value, "The login list", (item: unknown): Login => {
    const read: FieldReader = fields(item, "A login");
    return {
      id: read("id", isString),
      title: read("title", isString),
      username: read("username", isString),
      website: read("website", isString),
      holds: parseList(read("holds", isUnknown), "The fields of a login", parseLoginField),
      passwordAt: read("passwordAt", isNullableNumber),
      weak: read("weak", isBoolean),
      reused: read("reused", isBoolean),
    };
  });
}

function parseLoginField(value: unknown): LoginField {
  if (!oneOf(LOGIN_FIELDS)(value)) throw new SchemaError("A login has an unknown field.");
  return value;
}

export function parseSavedLogin(value: unknown): NodeId {
  return fields(value, "The saved login")("id", isString);
}

export function parseRevealed(value: unknown): string {
  return fields(value, "The secret")("value", isString);
}

export function parsePastPasswords(value: unknown): PastPassword[] {
  return parseList(value, "The earlier passwords", (item: unknown): PastPassword => {
    const read: FieldReader = fields(item, "An earlier password");
    return { at: read("at", isNumber), password: read("password", isString) };
  });
}

export function parseLoginCode(value: unknown): OneTimeCode {
  const read: FieldReader = fields(value, "The one-time code");
  return {
    code: read("code", isString),
    remaining: read("remaining", isNumber),
    period: read("period", isNumber),
  };
}

export function parseLoginImport(value: unknown): LoginImport {
  const read: FieldReader = fields(value, "The import of logins");
  return {
    found: read("found", isNumber),
    added: read("added", isNumber),
    skipped: read("skipped", isNumber),
  };
}

function isUnknown(value: unknown): value is unknown {
  return value !== undefined;
}

function parseTag(value: unknown): string {
  if (!isString(value)) throw new SchemaError("The tag list holds something that is not text.");
  return value;
}

export function parseStringList(value: unknown): string[] {
  return parseList(value, "The path list", (item: unknown) => {
    if (!isString(item)) throw new SchemaError("The path list holds something that is not text.");
    return item;
  });
}

export function parseStatus(value: unknown): Status {
  const read: FieldReader = fields(value, "The vault status");
  return {
    vaultPath: read("vaultPath", isNullableString),
    defaultLocation: read("defaultLocation", isString),
    initialized: read("initialized", isBoolean),
    unlocked: read("unlocked", isBoolean),
    showing: read("showing", isBoolean),
    minPasswordLength: read("minPasswordLength", isNumber),
    hasRecoveryKey: read("hasRecoveryKey", isBoolean),
    recoveryKeyUnconfirmed: read("recoveryKeyUnconfirmed", isBoolean),
    staleBackup: read("staleBackup", isNullableString),
    rekeyPending: read("rekeyPending", isBoolean),
    lastBackup: read("lastBackup", isNullableNumber),
    backupFolder: read("backupFolder", isNullableString),
    holdsFiles: read("holdsFiles", isBoolean),
    logFormat: read("logFormat", isBoolean),
    oneDriveFolders: parseStringList(isObject(value) ? value["oneDriveFolders"] : undefined),
  };
}

export function parseRecoveryKey(value: unknown): string {
  return fields(value, "The recovery key reply")("recoveryKey", isString);
}

/** The key a finished re-key made; null once it was taken or forgotten. */
export function parseRekeyedKey(value: unknown): string | null {
  return fields(value, "The re-key recovery key reply")("recoveryKey", isNullableString);
}

export function parseNewRecoveryKey(value: unknown): NewRecoveryKey {
  const read: FieldReader = fields(value, "The recovery key reply");
  return {
    recoveryKey: read("recoveryKey", isString),
    staleBackup: read("staleBackup", isNullableString),
  };
}

/** How many Windows Recent shortcuts were found or removed. */
export function parseShortcutCount(value: unknown): number {
  return fields(value, "The shortcut count")("count", isNumber);
}

/** The `vault.json.bak` that still opens with the previous password, if any. */
export function parsePasswordChange(value: unknown): string | null {
  return fields(value, "The password change reply")("staleBackup", isNullableString);
}

function parseFailure(value: unknown): ImportFailure {
  const read: FieldReader = fields(value, "An import failure");
  return { path: read("path", isString), reason: read("reason", isString) };
}

export function parseImportProgress(value: unknown): ImportProgress {
  const read: FieldReader = fields(value, "The import progress");
  const failures: unknown = isObject(value) ? value["failures"] : undefined;
  return {
    running: read("running", isBoolean),
    totalFiles: read("totalFiles", isNumber),
    doneFiles: read("doneFiles", isNumber),
    totalBytes: read("totalBytes", isNumber),
    doneBytes: read("doneBytes", isNumber),
    current: read("current", isNullableString),
    failures: parseList(failures, "The import failures", parseFailure),
    cancelled: read("cancelled", isBoolean),
    duplicates: read("duplicates", isNumber),
    skipped: read("skipped", isNumber),
    repaired: read("repaired", isNumber),
  };
}

export function parseExplorerMenu(value: unknown): boolean {
  return fields(value, "The Explorer menu setting")("enabled", isBoolean);
}

function parseHandoffItem(value: unknown): HandoffItem {
  const read: FieldReader = fields(value, "An offered item");
  return {
    path: read("path", isString),
    sentAs: read("sentAs", isNullableString),
    folder: read("folder", isBoolean),
  };
}

export function parseHandoffStarted(value: unknown): HandoffStarted {
  if (!isObject(value)) throw new SchemaError("The reply about the items is not an object.");
  const progress: unknown = value["progress"];
  return {
    progress: progress === null ? null : parseImportProgress(progress),
    leftOut: parseList(value["leftOut"], "The items left out", parseFailure),
  };
}

export function parseHandoffOffer(value: unknown): HandoffOffer | null {
  if (value === null) return null;
  const id: string = fields(value, "The items from Explorer")("id", isString);
  const lists: Readonly<Record<string, unknown>> = isObject(value) ? value : {};
  return {
    id,
    items: parseList(lists["items"], "The offered items", parseHandoffItem),
    refused: parseList(lists["refused"], "The refused items", parseFailure),
  };
}

export function parseSealStarted(value: unknown): SealStarted {
  const passphrase: string = fields(value, "The share package reply")("passphrase", isString);
  return {
    passphrase,
    progress: parseImportProgress(isObject(value) ? value["progress"] : undefined),
  };
}

export function parsePreferences(value: unknown): Preferences {
  const read: FieldReader = fields(value, "The preferences");
  return {
    theme: read("theme", oneOf(THEMES)),
    viewMode: read("viewMode", oneOf(VIEW_MODES)),
    contentProtection: read("contentProtection", isBoolean),
    autoLockMinutes: read("autoLockMinutes", oneOf(AUTO_LOCK_MINUTES)),
    sort: parseSort(isObject(value) ? value["sort"] : undefined),
    checkUpdates: read("checkUpdates", isBoolean),
    animatedBackground: read("animatedBackground", isBoolean),
    look: parseLook(isObject(value) ? value["look"] : undefined),
    importExplained: read("importExplained", isBoolean),
  };
}

function parseLook(value: unknown): Look {
  const read: FieldReader = fields(value, "The look");
  return {
    scene: read("scene", oneOf(lookChoices("scene"))),
    accent: read("accent", oneOf(lookChoices("accent"))),
    shape: read("shape", oneOf(lookChoices("shape"))),
    icons: read("icons", oneOf(lookChoices("icons"))),
    folders: read("folders", oneOf(lookChoices("folders"))),
    typeface: read("typeface", oneOf(lookChoices("typeface"))),
    density: read("density", oneOf(lookChoices("density"))),
  };
}

function parseSort(value: unknown): SortOrder {
  const read: FieldReader = fields(value, "The sort order");
  return {
    key: read("key", oneOf(SORT_KEYS)),
    direction: read("direction", oneOf(SORT_DIRECTIONS)),
  };
}

/** Where checking for, then installing, a newer Fortress stands. */
export type UpdateStatus =
  | { readonly state: "idle" | "checking" | "upToDate" }
  | {
      readonly state: "available" | "installed";
      readonly version: string;
      readonly notes: string;
    }
  | {
      readonly state: "installing";
      readonly version: string;
      readonly notes: string;
      readonly doneBytes: number;
      /** 0 until the size is known. */
      readonly totalBytes: number;
    }
  | { readonly state: "failed"; readonly message: string };

const UPDATE_STATES: readonly UpdateStatus["state"][] = [
  "idle",
  "checking",
  "upToDate",
  "available",
  "installing",
  "installed",
  "failed",
];

export function parseUpdateStatus(value: unknown): UpdateStatus {
  const read: FieldReader = fields(value, "The update status");
  const state: UpdateStatus["state"] = read("state", oneOf(UPDATE_STATES));
  switch (state) {
    case "available":
    case "installed":
      return { state, version: read("version", isString), notes: read("notes", isString) };
    case "installing":
      return {
        state,
        version: read("version", isString),
        notes: read("notes", isString),
        doneBytes: read("doneBytes", isNumber),
        totalBytes: read("totalBytes", isNumber),
      };
    case "failed":
      return { state, message: read("message", isString) };
    default:
      return { state };
  }
}

/** The `error` text of an API error body, if it has one. */
export function parseErrorMessage(value: unknown): string | null {
  if (!isObject(value)) return null;
  const message: unknown = value["error"];
  return isString(message) ? message : null;
}

/** The `code` of an error answer, which names a failure the page handles on its own. */
export function parseErrorCode(value: unknown): string | null {
  if (!isObject(value)) return null;
  const code: unknown = value["code"];
  return isString(code) ? code : null;
}

const STANDINGS: readonly ["creator", "approved", "waiting", "removed"] = [
  "creator",
  "approved",
  "waiting",
  "removed",
];

/** A PC of the vault, as src/server/devices.rs lists it. */
export interface Device {
  readonly id: string;
  /** What the PC calls itself; null before its first sync. */
  readonly name: string | null;
  readonly standing: (typeof STANDINGS)[number];
  readonly isThisOne: boolean;
}

export interface DeviceList {
  readonly devices: readonly Device[];
  /** This PC created the vault: it may add and remove others. */
  readonly canManage: boolean;
  /** The user's own relay; null for the public ones. */
  readonly relay: string | null;
}

function parseDevice(value: unknown): Device {
  const read: FieldReader = fields(value, "A device");
  return {
    id: read("id", isString),
    name: read("name", isNullableString),
    standing: read("standing", oneOf(STANDINGS)),
    isThisOne: read("isThisOne", isBoolean),
  };
}

export function parseDevices(value: unknown): DeviceList {
  const read: FieldReader = fields(value, "The device list");
  return {
    devices: parseList(isObject(value) ? value["devices"] : undefined, "The devices", parseDevice),
    canManage: read("canManage", isBoolean),
    relay: read("relay", isNullableString),
  };
}

/** Where adding a device stands, on the PC that adds it. */
export type PairingState =
  | { readonly state: "idle" | "sending" | "declined" }
  | { readonly state: "waiting"; readonly secondsLeft: number }
  | { readonly state: "asking"; readonly name: string }
  | { readonly state: "added"; readonly name: string }
  | { readonly state: "failed"; readonly reason: string };

export interface DeviceSync {
  readonly id: string;
  /** In seconds since 1970. */
  readonly at: number;
  readonly relayed: boolean;
}

/** Files on their way, in the vault and its shared folders together. */
export interface Transfer {
  /** Bytes may move now, so a time left can be told. */
  readonly active: boolean;
  readonly filesLeft: number;
  /** Of the files being fetched, those that arrived meanwhile included. */
  readonly bytesTotal: number;
  readonly bytesLeft: number;
}

export interface SyncStatus {
  /** The vault is on the network: it has another device, or is being given one. */
  readonly on: boolean;
  readonly syncing: boolean;
  /** Grows each time something arrived. */
  readonly arrivals: number;
  readonly filesLeft: number;
  readonly receiving: Transfer;
  /** What the other PCs said they still wait for from this one. */
  readonly sending: Transfer;
  /** The last sync with each device since the vault was unlocked. */
  readonly lastSyncs: readonly DeviceSync[];
  readonly pairing: PairingState;
}

function parsePairing(value: unknown): PairingState {
  const read: FieldReader = fields(value, "The pairing");
  const state: PairingState["state"] = read(
    "state",
    oneOf(["idle", "waiting", "asking", "sending", "added", "declined", "failed"]),
  );
  switch (state) {
    case "waiting":
      return { state, secondsLeft: read("secondsLeft", isNumber) };
    case "asking":
    case "added":
      return { state, name: read("name", isString) };
    case "failed":
      return { state, reason: read("reason", isString) };
    default:
      return { state };
  }
}

function parseDeviceSync(value: unknown): DeviceSync {
  const read: FieldReader = fields(value, "A sync");
  return {
    id: read("id", isString),
    at: read("at", isNumber),
    relayed: read("relayed", isBoolean),
  };
}

function parseTransfer(value: unknown): Transfer {
  const read: FieldReader = fields(value, "A transfer");
  return {
    active: read("active", isBoolean),
    filesLeft: read("filesLeft", isNumber),
    bytesTotal: read("bytesTotal", isNumber),
    bytesLeft: read("bytesLeft", isNumber),
  };
}

export function parseSync(value: unknown): SyncStatus {
  const read: FieldReader = fields(value, "The sync status");
  const parts: JsonObject = isObject(value) ? value : {};
  return {
    on: read("on", isBoolean),
    syncing: read("syncing", isBoolean),
    arrivals: read("arrivals", isNumber),
    filesLeft: read("filesLeft", isNumber),
    receiving: parseTransfer(parts["receiving"]),
    sending: parseTransfer(parts["sending"]),
    lastSyncs: parseList(parts["lastSyncs"], "The last syncs", parseDeviceSync),
    pairing: parsePairing(parts["pairing"]),
  };
}

export function parseInvitation(value: unknown): string {
  return fields(value, "The code")("code", isString);
}

/** The number to type on the PC that has the vault. */
export function parseJoinStarted(value: unknown): string {
  return fields(value, "The join reply")("number", isString);
}

/** A PC of the local network that adds another one now. */
export interface NearbyPc {
  readonly name: string;
  readonly code: string;
}

export function parseNearby(value: unknown): NearbyPc[] {
  return parseList(value, "The PCs nearby", (item: unknown): NearbyPc => {
    const read: FieldReader = fields(item, "A PC nearby");
    return { name: read("name", isString), code: read("code", isString) };
  });
}

export type JoinState =
  | { readonly state: "idle" | "waiting" | "arrived" | "joined" }
  | { readonly state: "failed"; readonly reason: string };

export function parseJoin(value: unknown): JoinState {
  const read: FieldReader = fields(value, "The join status");
  const state: JoinState["state"] = read(
    "state",
    oneOf(["idle", "waiting", "arrived", "joined", "failed"]),
  );
  return state === "failed" ? { state, reason: read("reason", isString) } : { state };
}

/** How the user may confirm it is them, and whether a confirmation still holds. */
export interface ReauthStatus {
  readonly hello: boolean;
  readonly fresh: boolean;
}

export function parseReauthStatus(value: unknown): ReauthStatus {
  const read: FieldReader = fields(value, "The confirmation status");
  return { hello: read("hello", isBoolean), fresh: read("fresh", isBoolean) };
}

const ROLES: readonly ["viewer", "editor", "owner"] = ["viewer", "editor", "owner"];

/** What a person may do in a shared folder. */
export type Role = (typeof ROLES)[number];

const isNullableRole: Guard<Role | null> = (value: unknown): value is Role | null =>
  value === null || oneOf(ROLES)(value);

/** A shared folder of the vault, as src/server/folders.rs lists it. */
export type SharedFolder = { readonly id: string; readonly name: string } & (
  | {
      readonly state: "open";
      /** What the user may do; null once removed from the folder. */
      readonly role: Role | null;
      /** Grows each time something arrives from someone else. */
      readonly arrivals: number;
      readonly filesLeft: number;
    }
  /** Older than this PC last saw, or it could not be opened. */
  | { readonly state: "older" | "failed"; readonly reason: string }
  /** Its files are gone from this PC. */
  | { readonly state: "missing" }
);

export interface Person {
  readonly id: string;
  /** Null before their first sync. */
  readonly name: string | null;
  /** Null for someone who was removed. */
  readonly role: Role | null;
  readonly isMe: boolean;
  readonly isFounder: boolean;
}

function parseSharedFolder(value: unknown): SharedFolder {
  const read: FieldReader = fields(value, "A shared folder");
  const named: { id: string; name: string } = {
    id: read("id", isString),
    name: read("name", isString),
  };
  const state: SharedFolder["state"] = read("state", oneOf(["open", "older", "failed", "missing"]));
  switch (state) {
    case "open":
      return {
        ...named,
        state,
        role: read("role", isNullableRole),
        arrivals: read("arrivals", isNumber),
        filesLeft: read("filesLeft", isNumber),
      };
    case "missing":
      return { ...named, state };
    default:
      return { ...named, state, reason: read("reason", isString) };
  }
}

export function parseSharedFolders(value: unknown): SharedFolder[] {
  return parseList(value, "The shared folders", parseSharedFolder);
}

export function parseMadeFolder(value: unknown): string {
  return fields(value, "The new shared folder")("id", isString);
}

/** Something a person did in a shared folder. */
export interface Deed {
  /** Null before the person said what to call them. */
  readonly who: string | null;
  readonly isMe: boolean;
  readonly action: DeedAction;
  /** The first item it was done to, or the person; null when it has no name here. */
  readonly subject: string | null;
  readonly count: number;
  /** Milliseconds since the epoch. */
  readonly at: number;
}

const DEED_ACTIONS: readonly [
  "added",
  "renamed",
  "moved",
  "trashed",
  "putBack",
  "deleted",
  "letIn",
  "changedRole",
  "removed",
  "namedFolder",
] = [
  "added",
  "renamed",
  "moved",
  "trashed",
  "putBack",
  "deleted",
  "letIn",
  "changedRole",
  "removed",
  "namedFolder",
];
export type DeedAction = (typeof DEED_ACTIONS)[number];

export function parseActivity(value: unknown): Deed[] {
  return parseList(value, "The activity", (item: unknown): Deed => {
    const read: FieldReader = fields(item, "A change");
    return {
      who: read("who", isNullableString),
      isMe: read("isMe", isBoolean),
      action: read("action", oneOf(DEED_ACTIONS)),
      subject: read("subject", isNullableString),
      count: read("count", isNumber),
      at: read("at", isNumber),
    };
  });
}

export function parsePeople(value: unknown): Person[] {
  return parseList(value, "The people", (item: unknown): Person => {
    const read: FieldReader = fields(item, "A person");
    return {
      id: read("id", isString),
      name: read("name", isNullableString),
      role: read("role", isNullableRole),
      isMe: read("isMe", isBoolean),
      isFounder: read("isFounder", isBoolean),
    };
  });
}
