import type { NodeId, VaultNode } from "./model.js";
import {
  parseErrorMessage,
  parseExplorerMenu,
  parseHandoffOffer,
  parseHandoffStarted,
  parseImportProgress,
  parseNode,
  parseNewRecoveryKey,
  parseNodes,
  parsePasswordChange,
  parsePreferences,
  parseRecoveryKey,
  parseRekeyedKey,
  parseShortcutCount,
  parseSealStarted,
  parseStatus,
  parseStringList,
  parseUpdateStatus,
  type HandoffOffer,
  type HandoffStarted,
  type ImportProgress,
  type NewRecoveryKey,
  type Preferences,
  type SealStarted,
  type Status,
  type UpdateStatus,
} from "./schema.js";

export type PickMode =
  "files" | "folders" | "location" | "export" | "backup" | "repair" | "package";

const JSON_HEADERS: HeadersInit = { "Content-Type": "application/json" };
const TEXT_PREVIEW_BYTES: number = 2048;

export class ApiError extends Error {
  public override readonly name: string = "ApiError";
  public readonly status: number;

  public constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

async function failureMessage(response: Response): Promise<string> {
  const fallback: string = `The request failed with status ${String(response.status)}.`;
  const type: string = response.headers.get("Content-Type") ?? "";
  if (!type.includes("application/json")) return fallback;
  const body: unknown = await response.json();
  return parseErrorMessage(body) ?? fallback;
}

async function send(path: string, init?: RequestInit): Promise<Response> {
  const response: Response = await fetch(path, init);
  if (!response.ok) throw new ApiError(response.status, await failureMessage(response));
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

export async function unlockVault(password: string): Promise<void> {
  await post("/api/unlock", { password });
}

/** Converts the unlocked vault to format 2 (prerelease); it stays unlocked. */
export async function upgradeVault(): Promise<void> {
  await post("/api/upgrade", {});
}

export async function lockVault(): Promise<void> {
  await post("/api/lock", {});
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
  if (!response.ok) throw new ApiError(response.status, await failureMessage(response));
  return response.blob();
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
