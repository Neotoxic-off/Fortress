import type { NodeId, VaultNode } from "./model.js";
import {
  parseDevices,
  parseErrorCode,
  parseErrorMessage,
  parseExplorerMenu,
  parseHandoffOffer,
  parseHandoffStarted,
  parseImportProgress,
  parseInvitation,
  parseJoin,
  parseNearby,
  parseJoinStarted,
  parseNode,
  parseNewRecoveryKey,
  parseNodes,
  parsePasswordChange,
  parsePreferences,
  parseReauthStatus,
  parseRecoveryKey,
  parseRekeyedKey,
  parseShortcutCount,
  parseSealStarted,
  parseStatus,
  parseStringList,
  parseSync,
  parseUpdateStatus,
  type DeviceList,
  type HandoffOffer,
  type HandoffStarted,
  type ImportProgress,
  type JoinState,
  type NearbyPc,
  type NewRecoveryKey,
  type Preferences,
  type ReauthStatus,
  type SealStarted,
  type Status,
  type SyncStatus,
  type UpdateStatus,
} from "./schema.js";

export type PickMode =
  "files" | "folders" | "location" | "export" | "backup" | "repair" | "package";

const JSON_HEADERS: HeadersInit = { "Content-Type": "application/json" };
const TEXT_PREVIEW_BYTES: number = 2048;

/** The server's answer to an action that needs the user to confirm it is them first. */
export const REAUTH_CODE: string = "reauth";
const HTTP_FORBIDDEN: number = 403;

export class ApiError extends Error {
  public override readonly name: string = "ApiError";
  public readonly status: number;
  /** Names a failure the page handles on its own, such as `REAUTH_CODE`. */
  public readonly code: string | null;

  public constructor(status: number, message: string, code: string | null = null) {
    super(message);
    this.status = status;
    this.code = code;
  }
}

/** True when the server refused until the user confirms it is them (src/server/reauth.rs). */
export function needsReauth(status: number, code: string | null): boolean {
  return status === HTTP_FORBIDDEN && code === REAUTH_CODE;
}

/** Asks the user to confirm it is them; resolves true once the server accepted it. */
export type ReauthPrompt = () => Promise<boolean>;

let reauthPrompt: ReauthPrompt | null = null;

/** Called when the server asks for a confirmation: the request is sent again once it is given. */
export function setReauthPrompt(prompt: ReauthPrompt): void {
  reauthPrompt = prompt;
}

async function failure(response: Response): Promise<ApiError> {
  const fallback: string = `The request failed with status ${String(response.status)}.`;
  const type: string = response.headers.get("Content-Type") ?? "";
  if (!type.includes("application/json")) return new ApiError(response.status, fallback);
  const body: unknown = await response.json();
  return new ApiError(response.status, parseErrorMessage(body) ?? fallback, parseErrorCode(body));
}

async function send(path: string, init?: RequestInit): Promise<Response> {
  const response: Response = await fetch(path, init);
  if (response.ok) return response;
  const refused: ApiError = await failure(response);
  if (
    needsReauth(refused.status, refused.code) &&
    reauthPrompt !== null &&
    (await reauthPrompt())
  ) {
    return sendOnce(path, init);
  }
  throw refused;
}

/** Without asking again: one confirmation per action. */
async function sendOnce(path: string, init?: RequestInit): Promise<Response> {
  const response: Response = await fetch(path, init);
  if (!response.ok) throw await failure(response);
  return response;
}

async function readJson(response: Response): Promise<unknown> {
  const body: unknown = await response.json();
  return body;
}

async function getJson(path: string): Promise<unknown> {
  return readJson(await send(path));
}

async function post(path: string, body: unknown): Promise<Response> {
  return send(path, { method: "POST", headers: JSON_HEADERS, body: JSON.stringify(body) });
}

function thumbnailPath(id: NodeId): string {
  return `/api/thumbs/${encodeURIComponent(id)}`;
}

export function fileUrl(id: NodeId): string {
  return `/api/files/${encodeURIComponent(id)}`;
}

/** Without the viewer's toolbar, so it shows no Save or Print button. */
export function pdfUrl(id: NodeId): string {
  return `${fileUrl(id)}#toolbar=0`;
}

export function downloadUrl(id: NodeId): string {
  return `${fileUrl(id)}?download=true`;
}

export async function fetchStatus(): Promise<Status> {
  return parseStatus(await getJson("/api/status"));
}

export async function fetchPreferences(): Promise<Preferences> {
  return parsePreferences(await getJson("/api/preferences"));
}

export async function fetchUpdate(): Promise<UpdateStatus> {
  return parseUpdateStatus(await getJson("/api/update"));
}

export async function checkForUpdate(): Promise<UpdateStatus> {
  return parseUpdateStatus(await readJson(await post("/api/update/check", {})));
}

export async function installUpdate(): Promise<UpdateStatus> {
  return parseUpdateStatus(await readJson(await post("/api/update/install", {})));
}

export async function savePreferences(preferences: Preferences): Promise<Preferences> {
  const init: { method: string; headers: HeadersInit; body: string } = {
    method: "PUT",
    headers: JSON_HEADERS,
    body: JSON.stringify(preferences),
  };
  return parsePreferences(await readJson(await send("/api/preferences", init)));
}

/** Shows a native picker; the paths it returns may then be imported, used as a location or exported to. */
export async function pickPaths(mode: PickMode): Promise<string[]> {
  return parseStringList(await readJson(await post("/api/pick", { mode })));
}

/** Creates and unlocks the vault; returns its recovery key, which the server never shows again. */
export async function createVault(location: string, password: string): Promise<string> {
  return parseRecoveryKey(await readJson(await post("/api/setup", { location, password })));
}

/** Returns the `vault.json.bak` that still opens with the previous password, if any. */
export async function changePassword(current: string, password: string): Promise<string | null> {
  return parsePasswordChange(await readJson(await post("/api/password", { current, password })));
}

/** Returns a new recovery key; the previous one stops working, except in a stale backup it names. */
export async function replaceRecoveryKey(password: string): Promise<NewRecoveryKey> {
  return parseNewRecoveryKey(await readJson(await post("/api/recovery-key", { password })));
}

/**
 * Starts encrypting every file again with a new vault key; returns the recovery key that works
 * once that ends. The current recovery key works until then.
 */
export async function startRekey(password: string): Promise<ImportProgress> {
  return parseImportProgress(await readJson(await post("/api/rekey", { password })));
}

/** The recovery key a finished re-key made; the server hands it out once. */
export async function takeRekeyedKey(): Promise<string | null> {
  return parseRekeyedKey(await readJson(await post("/api/rekey/recovery-key", {})));
}

/** Records that the user wrote down the recovery key they were shown. */
/** Resolves when the key opens the vault; it changes nothing. */
export async function testRecoveryKey(recoveryKey: string): Promise<void> {
  await post("/api/recovery-key/test", { recoveryKey });
}

export async function confirmRecoveryKey(): Promise<void> {
  await post("/api/recovery-key/confirm", {});
}

export async function fetchRekeyProgress(): Promise<ImportProgress> {
  return parseImportProgress(await getJson("/api/rekey"));
}

/** Windows Recent shortcuts that still point to originals an import erased. */
export async function countRecentShortcuts(): Promise<number> {
  return parseShortcutCount(await getJson("/api/recent-shortcuts"));
}

/** Removes those shortcuts; returns how many. */
export async function removeRecentShortcuts(): Promise<number> {
  return parseShortcutCount(await readJson(await post("/api/recent-shortcuts", {})));
}

/** Sets a new password with the recovery key; the vault stays locked. */
export async function recoverVault(recoveryKey: string, password: string): Promise<void> {
  await post("/api/recover", { recoveryKey, password });
}

export async function openVault(path: string): Promise<Status> {
  return parseStatus(await readJson(await post("/api/open", { path })));
}

/** The server's answer to an unlock of a vault older than this PC last saw (src/server/error.rs). */
export const OLDER_COPY_CODE: string = "olderCopy";

/** Unlocks; `openOlder` opens a vault older than this PC last saw, which the user chose to. */
export async function unlockVault(password: string, openOlder: boolean = false): Promise<void> {
  await post("/api/unlock", { password, openOlder });
}

/** Converts the unlocked vault to format 2 (prerelease); it stays unlocked. */
export async function upgradeVault(): Promise<void> {
  await post("/api/upgrade", {});
}

export async function lockVault(): Promise<void> {
  await post("/api/lock", {});
}

/** The PCs of the vault. Slow on a large vault: `fetchSync` is the one to poll. */
export async function fetchDevices(): Promise<DeviceList> {
  return parseDevices(await getJson("/api/devices"));
}

export async function fetchSync(): Promise<SyncStatus> {
  return parseSync(await getJson("/api/sync"));
}

/** Syncs with every device now, rather than within half a minute. */
export async function syncNow(): Promise<void> {
  await post("/api/sync", {});
}

/** Makes the code another PC joins with; one made before stops working. */
export async function inviteDevice(): Promise<string> {
  return parseInvitation(await readJson(await post("/api/devices/invite", {})));
}

/** Lets in the PC that asks when it shows `number`; null turns it away. */
export async function answerPairing(number: string | null): Promise<void> {
  await post("/api/devices/answer", { number });
}

export async function cancelPairing(): Promise<void> {
  await post("/api/devices/cancel", {});
}

export async function removeDevice(id: string): Promise<void> {
  await post("/api/devices/remove", { id });
}

/** The user's own relay, or null for the public ones. */
export async function chooseRelay(relay: string | null): Promise<void> {
  await post("/api/devices/relay", { relay });
}

/** The PCs that wait for this one to join; it listens for a few seconds. */
export async function fetchNearby(): Promise<NearbyPc[]> {
  return parseNearby(await getJson("/api/join/nearby"));
}

/** Uses a code of another PC; returns the number to type there. */
export async function startJoin(code: string, location: string): Promise<string> {
  return parseJoinStarted(await readJson(await post("/api/join", { code, location })));
}

export async function fetchJoin(): Promise<JoinState> {
  return parseJoin(await getJson("/api/join"));
}

/** Takes in the vault that arrived. */
export async function confirmJoin(): Promise<JoinState> {
  return parseJoin(await readJson(await post("/api/join/confirm", {})));
}

/** Answers `joined` when it came too late. */
export async function cancelJoin(): Promise<JoinState> {
  return parseJoin(await readJson(await post("/api/join/cancel", {})));
}

/** From here until the vault locks, the server answers for these files and nothing else. */
export async function showOnly(ids: readonly NodeId[]): Promise<void> {
  await post("/api/show", { ids });
}

export async function fetchNodes(): Promise<VaultNode[]> {
  return parseNodes(await getJson("/api/nodes"));
}

export async function createFolder(parent: NodeId | null, name: string): Promise<VaultNode> {
  return parseNode(await readJson(await post("/api/folders", { parent, name })));
}

export async function renameNode(id: NodeId, name: string): Promise<void> {
  await post(`/api/nodes/${encodeURIComponent(id)}/rename`, { name });
}

export async function moveNodes(ids: readonly NodeId[], parent: NodeId | null): Promise<void> {
  await post("/api/move", { ids, parent });
}

export async function trashNodes(ids: readonly NodeId[]): Promise<void> {
  await post("/api/trash", { ids });
}

export async function restoreNodes(ids: readonly NodeId[]): Promise<void> {
  await post("/api/restore", { ids });
}

/** Deletes trashed items for good. */
export async function purgeNodes(ids: readonly NodeId[]): Promise<void> {
  await post("/api/purge", { ids });
}

export async function startImport(
  parent: NodeId | null,
  paths: readonly string[],
): Promise<ImportProgress> {
  return parseImportProgress(await readJson(await post("/api/import", { parent, paths })));
}

export async function fetchImportProgress(): Promise<ImportProgress> {
  return parseImportProgress(await getJson("/api/import"));
}

/** Answers "Skip them?" for the files the vault already holds: true imports them anyway. */
export async function answerDuplicates(importAnyway: boolean): Promise<ImportProgress> {
  return parseImportProgress(
    await readJson(await post("/api/import/duplicates", { import: importAnyway })),
  );
}

/** Stops the import after the file in hand and drops the items still queued. */
export async function cancelImport(): Promise<ImportProgress> {
  return parseImportProgress(await readJson(await post("/api/import/cancel", {})));
}

/**
 * Copies items unencrypted into `destination`, a folder picked with `pickPaths("export")`;
 * `cleanPhotos` removes location and camera details from JPEG, PNG and WebP photos.
 */
export async function startExport(
  ids: readonly NodeId[],
  destination: string,
  cleanPhotos: boolean,
): Promise<ImportProgress> {
  const body: { ids: readonly string[]; destination: string; cleanPhotos: boolean } = {
    ids,
    destination,
    cleanPhotos,
  };
  return parseImportProgress(await readJson(await post("/api/export", body)));
}

export async function fetchExportProgress(): Promise<ImportProgress> {
  return parseImportProgress(await getJson("/api/export"));
}

/** Stops the export after the file in hand and drops the exports still queued. */
export async function cancelExport(): Promise<ImportProgress> {
  return parseImportProgress(await readJson(await post("/api/export/cancel", {})));
}

/** Decrypts every file in the background to find damage; nothing is changed. */
export async function startCheck(): Promise<ImportProgress> {
  return parseImportProgress(await readJson(await post("/api/check", {})));
}

export async function fetchCheckProgress(): Promise<ImportProgress> {
  return parseImportProgress(await getJson("/api/check"));
}

/** Mirrors the vault into `destination`, a folder picked with `pickPaths("backup")`. */
/** Null backs up into the folder of the last backup. */
export async function startBackup(destination: string | null): Promise<ImportProgress> {
  return parseImportProgress(await readJson(await post("/api/backup", { destination })));
}

export async function startRepair(source: string): Promise<ImportProgress> {
  return parseImportProgress(await readJson(await post("/api/repair", { source })));
}

export async function fetchRepairProgress(): Promise<ImportProgress> {
  return parseImportProgress(await getJson("/api/repair"));
}

export async function fetchBackupProgress(): Promise<ImportProgress> {
  return parseImportProgress(await getJson("/api/backup"));
}

/** Seals items into a share package in `destination`, a folder picked with `pickPaths("export")`. */
export async function startSeal(ids: readonly NodeId[], destination: string): Promise<SealStarted> {
  return parseSealStarted(await readJson(await post("/api/share", { ids, destination })));
}

/** Opens a package picked with `pickPaths("package")` into a new top folder named `folder`. */
export async function openPackage(
  path: string,
  passphrase: string,
  folder: string,
): Promise<ImportProgress> {
  const body: { path: string; passphrase: string; folder: string } = { path, passphrase, folder };
  return parseImportProgress(await readJson(await post("/api/share/open", body)));
}

export async function fetchShareProgress(): Promise<ImportProgress> {
  return parseImportProgress(await getJson("/api/share"));
}

/** Whether Explorer's right-click menu shows Add to Fortress. */
export async function fetchExplorerMenu(): Promise<boolean> {
  return parseExplorerMenu(await getJson("/api/explorer-menu"));
}

export async function saveExplorerMenu(enabled: boolean): Promise<boolean> {
  const init: { method: string; headers: HeadersInit; body: string } = {
    method: "PUT",
    headers: JSON_HEADERS,
    body: JSON.stringify({ enabled }),
  };
  return parseExplorerMenu(await readJson(await send("/api/explorer-menu", init)));
}

/** The next items sent from Explorer to ask about, or null; refused while the vault is locked. */
export async function fetchHandoff(): Promise<HandoffOffer | null> {
  return parseHandoffOffer(await getJson("/api/handoff"));
}

/** Imports the offered items into Unsorted. */
export async function confirmHandoff(id: string): Promise<HandoffStarted> {
  return parseHandoffStarted(await readJson(await post("/api/handoff/confirm", { id })));
}

/** Forgets the offered items; the files stay as they are. */
export async function declineHandoff(id: string): Promise<void> {
  await post("/api/handoff/decline", { id });
}

/** The stored JPEG thumbnail, or null when the item has none yet. */
export async function fetchThumbnail(id: NodeId): Promise<Blob | null> {
  const response: Response = await fetch(thumbnailPath(id));
  if (response.status === 404) return null;
  if (!response.ok) throw await failure(response);
  return response.blob();
}

/** False for a file listed here that has not arrived from another PC. */
export async function isHere(id: NodeId): Promise<boolean> {
  return (await fetch(fileUrl(id), { method: "HEAD" })).ok;
}

export async function storeThumbnail(id: NodeId, image: Blob): Promise<void> {
  await send(thumbnailPath(id), { method: "PUT", body: image });
}

/** The first `bytes` bytes of a non-empty file, decoded as UTF-8. */
export async function fetchTextStart(id: NodeId, bytes: number): Promise<string> {
  const range: string = `bytes=0-${String(bytes - 1)}`;
  const response: Response = await send(fileUrl(id), { headers: { Range: range } });
  return new TextDecoder().decode(await response.arrayBuffer());
}

/** The first 2 KB of a text file, decoded as UTF-8. */
export async function fetchTextPreview(id: NodeId): Promise<string> {
  return fetchTextStart(id, TEXT_PREVIEW_BYTES);
}

export async function fetchReauthStatus(): Promise<ReauthStatus> {
  return parseReauthStatus(await getJson("/api/reauth"));
}

/** Resolves once the server checked the password; a wrong one fails with status 401. */
export async function reauthWithPassword(password: string): Promise<void> {
  await sendOnce("/api/reauth", {
    method: "POST",
    headers: JSON_HEADERS,
    body: JSON.stringify({ password }),
  });
}

/** The server shows the Windows Hello prompt itself and resolves once Windows confirmed the user. */
export async function reauthWithHello(): Promise<void> {
  await sendOnce("/api/reauth", {
    method: "POST",
    headers: JSON_HEADERS,
    body: JSON.stringify({ hello: true }),
  });
}

/** Media playing counts as the user being there, though Windows sees no input meanwhile. */
export async function reportMediaPlaying(): Promise<void> {
  await post("/api/media", {});
}

/** Resolves once the server lets the page copy text it shows; asks the user first if needed. */
export async function allowCopy(): Promise<void> {
  await post("/api/clipboard", {});
}
