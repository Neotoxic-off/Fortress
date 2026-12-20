import { fetchTextPreview } from "./api.js";
import { cloneTemplate, element, icon, required, type IconName } from "./dom.js";
import {
  extensionLabel,
  fileKind,
  formatBytes,
  formatCount,
  paletteIndex,
  type FileKind,
  type FileNode,
  type NodeId,
  type VaultNode,
} from "./model.js";
import { thumbnailUrl } from "./thumbs.js";

/** Draws a file's art at once, and optionally loads more when the tile nears the viewport. */
interface ArtKind {
  readonly draw: (art: HTMLElement, file: FileNode) => void;
  readonly load?: (art: HTMLElement, file: FileNode) => Promise<void>;
}

const LAZY_MARGIN = "200px";
const AUDIO_HUES = 6;

const ART_KINDS: Readonly<Record<FileKind, ArtKind>> = {
  image: { draw: markLoading, load: showThumbnail },
  video: { draw: drawVideo, load: showThumbnail },
  audio: { draw: drawAudio },
  pdf: { draw: drawPdf },
  text: { draw: markLoading, load: showSnippet },
  other: { draw: drawOther },
};

const FALLBACK_GLYPHS: Readonly<Record<FileKind, IconName>> = {
  image: "photos",
  video: "videos",
  audio: "audio",
  pdf: "documents",
  text: "documents",
  other: "file",
};

/** Keys that end inline renaming: true commits, false cancels. */
const RENAME_KEYS: Readonly<Record<string, boolean>> = { Enter: true, Escape: false };

const loaders = new Map<Element, () => Promise<void>>();
let observer: IntersectionObserver | null = null;

/** "12 items" or "Empty" under a folder, the size under a file. */
export function tileMeta(node: VaultNode, childCount: number): string {
  if (node.kind === "file") return formatBytes(node.size);
  return childCount === 0 ? "Empty" : formatCount(childCount, "item");
}

/** Length of the part of a name to preselect when renaming: files keep their extension. */
export function nameStemLength(name: string, isFile: boolean): number {
  return isFile && extensionLabel(name) !== "" ? name.lastIndexOf(".") : name.length;
}

export function createTile(node: VaultNode, meta: string): HTMLElement {
  const tile = element("div", "tile");
  tile.setAttribute("role", "option");
  tile.setAttribute("aria-selected", "false");
  tile.dataset["id"] = node.id;
  tile.title = node.name;
  tile.append(
    createArt(node),
    element("span", "tile-name", node.name),
    element("span", "tile-meta", meta),
  );
  return tile;
}

export function setSelected(tile: HTMLElement, selected: boolean): void {
  tile.classList.toggle("is-selected", selected);
  tile.setAttribute("aria-selected", String(selected));
}

/** The id of the tile an event happened in, or null outside every tile. */
export function tileIdAt(target: EventTarget | null): NodeId | null {
  const tile = target instanceof Element ? target.closest(".tile") : null;
  return tile instanceof HTMLElement ? (tile.dataset["id"] ?? null) : null;
}

/** Stops loading previews for tiles that are no longer shown. */
export function forgetTiles(): void {
  observer?.disconnect();
  loaders.clear();
}

/** Swaps the tile name for a field; resolves with the new name, or null when unchanged. */
export function editTileName(
  tile: HTMLElement,
  name: string,
  isFile: boolean,
): Promise<string | null> {
  const label = tile.querySelector(".tile-name");
  if (label === null) return Promise.resolve(null);
  const field = renameField(name);
  label.replaceWith(field);
  field.focus();
  field.setSelectionRange(0, nameStemLength(name, isFile));
  return new Promise((resolve: (renamed: string | null) => void) => {
    let done = false;
    const finish = (commit: boolean): void => {
      if (done) return;
      done = true;
      const typed = field.value.trim();
      const renamed = commit && typed !== "" && typed !== name ? typed : null;
      label.textContent = renamed ?? name;
      field.replaceWith(label);
      resolve(renamed);
    };
    field.addEventListener("blur", () => {
      finish(true);
    });
    field.addEventListener("keydown", (event: KeyboardEvent) => {
      onRenameKey(event, finish);
    });
  });
}

function renameField(name: string): HTMLInputElement {
  const field = element("input", "rename-field");
  field.type = "text";
  field.value = name;
  field.spellcheck = false;
  field.autocomplete = "off";
  field.setAttribute("aria-label", "Name");
  return field;
}

function onRenameKey(event: KeyboardEvent, finish: (commit: boolean) => void): void {
  const commit = RENAME_KEYS[event.key];
  if (commit === undefined) return;
  event.preventDefault();
  event.stopPropagation();
  finish(commit);
}

function createArt(node: VaultNode): HTMLElement {
  if (node.kind === "folder") {
    const art = element("div", "art art-folder");
    art.append(cloneTemplate("tpl-folder-art"), checkMark());
    return art;
  }
  const kind = fileKind(node.mime);
  const art = element("div", `art art-${kind}`);
  const { draw, load } = ART_KINDS[kind];
  draw(art, node);
  art.append(checkMark());
  if (load !== undefined) {
    watch(art, () => load(art, node));
  }
  return art;
}

function checkMark(): SVGSVGElement {
  return icon("check", "icon tile-check");
}

function watch(art: HTMLElement, load: () => Promise<void>): void {
  observer ??= new IntersectionObserver(loadVisible, {
    root: required("grid", HTMLElement),
    rootMargin: LAZY_MARGIN,
  });
  loaders.set(art, load);
  observer.observe(art);
}

function loadVisible(entries: IntersectionObserverEntry[], watcher: IntersectionObserver): void {
  for (const entry of entries) {
    const load = entry.isIntersecting ? loaders.get(entry.target) : undefined;
    if (load === undefined) continue;
    loaders.delete(entry.target);
    watcher.unobserve(entry.target);
    const target: Element = entry.target;
    void load().catch((error: unknown) => {
      showPreviewFailure(target, error);
    });
  }
}

/** A missing preview is not worth a toast per tile: show the fallback art and log why. */
function showPreviewFailure(art: Element, error: unknown): void {
  art.classList.remove("is-loading");
  art.classList.add("no-thumb");
  console.warn("Fortress: a preview could not be loaded.", error);
}

function markLoading(art: HTMLElement): void {
  art.classList.add("is-loading");
}

function drawVideo(art: HTMLElement): void {
  markLoading(art);
  const badge = element("span", "play-badge");
  badge.append(icon("play"));
  art.append(badge);
}

function drawAudio(art: HTMLElement, file: FileNode): void {
  art.classList.add(`hue-${String(paletteIndex(file.id, AUDIO_HUES))}`);
  art.append(cloneTemplate("tpl-wave-art"));
}

function drawPdf(art: HTMLElement): void {
  art.append(cloneTemplate("tpl-pdf-art"));
}

function drawOther(art: HTMLElement, file: FileNode): void {
  art.append(glyph("other"));
  const extension = extensionLabel(file.name);
  if (extension !== "") art.append(element("span", "badge", extension));
}

function glyph(kind: FileKind): SVGSVGElement {
  return icon(FALLBACK_GLYPHS[kind], "icon art-glyph");
}

async function showThumbnail(art: HTMLElement, file: FileNode): Promise<void> {
  const url = await thumbnailUrl(file).finally(() => {
    art.classList.remove("is-loading");
  });
  if (url === null) {
    art.classList.add("no-thumb");
    art.prepend(glyph(fileKind(file.mime)));
    return;
  }
  const image = element("img", "thumb");
  image.alt = "";
  image.decoding = "async";
  image.src = url;
  art.prepend(image);
}

async function showSnippet(art: HTMLElement, file: FileNode): Promise<void> {
  const text = await fetchTextPreview(file.id).finally(() => {
    art.classList.remove("is-loading");
  });
  art.prepend(element("pre", "snippet", text));
}
