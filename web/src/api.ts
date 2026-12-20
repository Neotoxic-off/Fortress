import type { NodeId, VaultNode } from "./model.js";
import {
  parseErrorMessage,
  parseImportProgress,
  parseNode,
  parseNodes,
  parseStatus,
  parseStringList,
  type ImportProgress,
  type Status,
} from "./schema.js";

export type PickMode = "files" | "folders" | "location";

const JSON_HEADERS: HeadersInit = { "Content-Type": "application/json" };
const TEXT_PREVIEW_BYTES = 2048;

export class ApiError extends Error {
  public override readonly name: string = "ApiError";
  public readonly status: number;

  public constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

async function failureMessage(response: Response): Promise<string> {
  const fallback = `The request failed with status ${String(response.status)}.`;
  const type = response.headers.get("Content-Type") ?? "";
  if (!type.includes("application/json")) return fallback;
  const body: unknown = await response.json();
  return parseErrorMessage(body) ?? fallback;
}

async function send(path: string, init?: RequestInit): Promise<Response> {
  const response = await fetch(path, init);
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

export function downloadUrl(id: NodeId): string {
  return `${fileUrl(id)}?download=true`;
}

export async function fetchStatus(): Promise<Status> {
  return parseStatus(await getJson("/api/status"));
}

/** Shows a native picker; the paths it returns may then be imported or used as a location. */
export async function pickPaths(mode: PickMode): Promise<string[]> {
  return parseStringList(await readJson(await post("/api/pick", { mode })));
}

export async function createVault(location: string, password: string): Promise<Status> {
  return parseStatus(await readJson(await post("/api/setup", { location, password })));
}

export async function openVault(path: string): Promise<Status> {
  return parseStatus(await readJson(await post("/api/open", { path })));
}

export async function unlockVault(password: string): Promise<void> {
  await post("/api/unlock", { password });
}

export async function lockVault(): Promise<void> {
  await post("/api/lock", {});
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

export async function deleteNodes(ids: readonly NodeId[]): Promise<void> {
  await post("/api/delete", { ids });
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

/** The stored JPEG thumbnail, or null when the item has none yet. */
export async function fetchThumbnail(id: NodeId): Promise<Blob | null> {
  const response = await fetch(thumbnailPath(id));
  if (response.status === 404) return null;
  if (!response.ok) throw new ApiError(response.status, await failureMessage(response));
  return response.blob();
}

export async function storeThumbnail(id: NodeId, image: Blob): Promise<void> {
  await send(thumbnailPath(id), { method: "PUT", body: image });
}

/** The first `bytes` bytes of a non-empty file, decoded as UTF-8. */
export async function fetchTextStart(id: NodeId, bytes: number): Promise<string> {
  const range = `bytes=0-${String(bytes - 1)}`;
  const response = await send(fileUrl(id), { headers: { Range: range } });
  return new TextDecoder().decode(await response.arrayBuffer());
}

/** The first 2 KB of a text file, decoded as UTF-8. */
export async function fetchTextPreview(id: NodeId): Promise<string> {
  return fetchTextStart(id, TEXT_PREVIEW_BYTES);
}
