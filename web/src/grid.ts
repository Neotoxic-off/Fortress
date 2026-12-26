import { fetchTextPreview } from "./api.js";
import {
  cloneTemplate,
  element,
  icon,
  nameElement,
  nameNodes,
  required,
  type IconName,
} from "./dom.js";
import {
  extensionLabel,
  fileKind,
  formatBytes,
  formatCount,
  paletteIndex,
  type FileKind,
  type FileNode,
  type Marks,
  type NodeId,
  type VaultNode,
  visibleText,
} from "./model.js";
import { marksOf } from "./marks.js";
import { thumbnailUrl } from "./thumbs.js";

/** Draws a file's art at once, and optionally loads more when the tile nears the viewport. */
interface ArtKind {
  readonly draw?: (art: HTMLElement, file: FileNode) => void;
  readonly load?: (art: HTMLElement, file: FileNode) => Promise<void>;
}

const LAZY_MARGIN: string = "200px";
const AUDIO_HUES: number = 6;

const ART_KINDS: Readonly<Record<FileKind, ArtKind>> = {
  image: { load: showThumbnail },
  video: { draw: drawVideo, load: showThumbnail },
  audio: { draw: drawAudio },
  pdf: { draw: drawPdf },
  text: { load: showSnippet },
  document: { draw: drawGlyph },
  archive: { draw: drawGlyph },
  font: { draw: drawGlyph },
  other: { draw: drawGlyph },
};

export const FALLBACK_GLYPHS: Readonly<Record<FileKind, IconName>> = {
  image: "photos",
  video: "videos",
  audio: "audio",
  pdf: "documents",
  text: "documents",
  document: "documents",
  archive: "package",
  font: "file",
  other: "file",
};

/** The noun after the extension in the list view's Kind column: "JPEG image". */
const KIND_NOUNS: Readonly<Record<FileKind, string>> = {
  image: "image",
  video: "video",
  audio: "audio",
  pdf: "document",
  text: "document",
  document: "document",
  archive: "archive",
  font: "font",
  other: "file",
};

const MILLISECONDS_PER_SECOND: number = 1000;

/** Keys that end inline renaming: true commits, false cancels. */
const RENAME_KEYS: Readonly<Record<string, boolean>> = { Enter: true, Escape: false };

const loaders: Map<Element, () => Promise<void>> = new Map<Element, () => Promise<void>>();
let observer: IntersectionObserver | null = null;

export type ViewMode = "grid" | "list";

export interface DateFormats {
  readonly dateTime: Intl.DateTimeFormat;
  readonly time: Intl.DateTimeFormat;
}

export function dateFormats(locale: string | undefined): DateFormats {
  return {
    dateTime: new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }),
    time: new Intl.DateTimeFormat(locale, { timeStyle: "short" }),
  };
}

const LOCAL_DATES: DateFormats = dateFormats(undefined);

/** "Folder", "JPEG image", or "Image" when the name has no extension. */
export function kindLabel(node: VaultNode): string {
  if (node.kind === "folder") return "Folder";
  const noun: string = KIND_NOUNS[fileKind(node)];
  const extension: string = extensionLabel(node.name);
  if (extension !== "") return `${extension} ${noun}`;
  return `${noun.charAt(0).toUpperCase()}${noun.slice(1)}`;
}

/** "Today, 14:03" for today, otherwise the locale's medium date and short time; "" for no date. */
export function formatModified(
  seconds: number,
  now: Date,
  formats: DateFormats = LOCAL_DATES,
): string {
  const modified: Date = new Date(seconds * MILLISECONDS_PER_SECOND);
  if (Number.isNaN(modified.getTime())) return "";
  if (modified.toDateString() === now.toDateString()) {
    return `Today, ${formats.time.format(modified)}`;
  }
  return formats.dateTime.format(modified);
}

/** The DOM id of an item's tile, for `aria-activedescendant`. */
function tileElementId(id: NodeId): string {
  return `tile-${id}`;
}

/** "12 items" or "Empty" under a folder, the size under a file. */
export function tileMeta(node: VaultNode, childCount: number): string {
  if (node.kind === "file") return formatBytes(node.size);
  return childCount === 0 ? "Empty" : formatCount(childCount, "item");
}

/** Everything a tile shows: a tile whose signature is unchanged can stay on screen as it is. */
export function tileSignature(node: VaultNode, meta: string, now: Date): string {
  const file: (string | number)[] = node.kind === "file" ? [node.mime, node.size] : [];
  const date: string = formatModified(node.modified, now);
  return JSON.stringify([node.kind, node.name, node.modified, date, meta, marksOf(node), ...file]);
}

/** Length of the part of a name to preselect when renaming: files keep their extension. */
export function nameStemLength(name: string, isFile: boolean): number {
  return isFile && extensionLabel(name) !== "" ? name.lastIndexOf(".") : name.length;
}

/** A grid tile, which is also a list row: the kind and date cells show only in list view. */
export function createTile(node: VaultNode, meta: string, now: Date): HTMLElement {
  const tile: HTMLDivElement = element("div", "tile");
  tile.setAttribute("role", "option");
  tile.setAttribute("aria-selected", "false");
  tile.id = tileElementId(node.id);
  tile.dataset["id"] = node.id;
  tile.title = visibleText(node.name);
  const { color, starred, tags }: Marks = marksOf(node);
  if (color !== null && node.kind === "folder") tile.dataset["color"] = color;
  if (tags.length > 0) tile.title += `\n${tags.map(visibleText).join(", ")}`;
  const art: HTMLElement = createArt(node);
  if (starred) art.append(starBadge());
  tile.append(
    art,
    nameElement("span", "tile-name", node.name),
    element("span", "tile-kind", kindLabel(node)),
    element("span", "tile-meta", meta),
    element("span", "tile-date", formatModified(node.modified, now)),
  );
  return tile;
}

function starBadge(): HTMLElement {
  const badge: HTMLSpanElement = element("span", "star-badge");
  badge.setAttribute("role", "img");
  badge.setAttribute("aria-label", "Starred");
  badge.append(icon("star"));
  return badge;
}

export function setSelected(tile: HTMLElement, selected: boolean): void {
  tile.classList.toggle("is-selected", selected);
  tile.setAttribute("aria-selected", String(selected));
}

/** The id of the tile an event happened in, or null outside every tile. */
export function tileIdAt(target: EventTarget | null): NodeId | null {
  const tile: Element | null = target instanceof Element ? target.closest(".tile") : null;
  return tile instanceof HTMLElement ? (tile.dataset["id"] ?? null) : null;
}

/** Stops loading previews for tiles that are no longer shown. */
export function forgetTiles(tiles: Iterable<HTMLElement>): void {
  for (const tile of tiles) {
    const art: Element | null = tile.querySelector(".art");
    if (art === null) continue;
    observer?.unobserve(art);
    loaders.delete(art);
  }
}

/** Swaps the tile name for a field; resolves with the new name, or null when unchanged. */
export function editTileName(
  tile: HTMLElement,
  name: string,
  isFile: boolean,
): Promise<string | null> {
  const label: Element | null = tile.querySelector(".tile-name");
  if (label === null) return Promise.resolve(null);
  const field: HTMLInputElement = renameField(name);
  label.replaceWith(field);
  field.focus();
  field.setSelectionRange(0, nameStemLength(name, isFile));
  return new Promise((resolve: (renamed: string | null) => void) => {
    let done: boolean = false;
    const finish = (commit: boolean): void => {
      if (done) return;
      done = true;
      const typed: string = field.value.trim();
      const renamed: string | null = commit && typed !== "" && typed !== name ? typed : null;
      label.replaceChildren(...nameNodes(renamed ?? name));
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
  const field: HTMLInputElement = element("input", "rename-field");
  field.type = "text";
  field.value = name;
  field.spellcheck = false;
  field.autocomplete = "off";
  field.setAttribute("aria-label", "Name");
  return field;
}

function onRenameKey(event: KeyboardEvent, finish: (commit: boolean) => void): void {
  const commit: boolean | undefined = RENAME_KEYS[event.key];
  if (commit === undefined) return;
  event.preventDefault();
  event.stopPropagation();
  finish(commit);
}

function createArt(node: VaultNode): HTMLElement {
  if (node.kind === "folder") {
    const art: HTMLDivElement = element("div", "art art-folder");
    art.append(cloneTemplate("tpl-folder-art"), checkMark());
    return art;
  }
  const kind: FileKind = fileKind(node);
  const art: HTMLDivElement = element("div", `art art-${kind}`);
  const { draw, load }: ArtKind = ART_KINDS[kind];
  draw?.(art, node);
  art.append(checkMark());
  if (load !== undefined) {
    // The shimmer starts with the load: a tile far below the screen would animate for nothing.
    watch(art, () => {
      art.classList.add("is-loading");
      return load(art, node);
    });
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
    const load: (() => Promise<void>) | undefined = entry.isIntersecting
      ? loaders.get(entry.target)
      : undefined;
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

function drawVideo(art: HTMLElement): void {
  const badge: HTMLSpanElement = element("span", "play-badge");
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

function drawGlyph(art: HTMLElement, file: FileNode): void {
  art.append(glyph(fileKind(file)));
  const extension: string = extensionLabel(file.name);
  if (extension !== "") art.append(element("span", "badge", extension));
}

function glyph(kind: FileKind): SVGSVGElement {
  return icon(FALLBACK_GLYPHS[kind], "icon art-glyph");
}

async function showThumbnail(art: HTMLElement, file: FileNode): Promise<void> {
  try {
    const url: string | null = await thumbnailUrl(file);
    if (url === null) {
      art.classList.add("no-thumb");
      art.prepend(glyph(fileKind(file)));
      return;
    }
    const image: HTMLImageElement = element("img", "thumb");
    image.alt = "";
    image.src = url;
    // Decoded first, so it fades in whole instead of after an empty frame. One that does not
    // decode still takes its place, as the browser shows a broken picture.
    await image.decode().catch(() => undefined);
    art.prepend(image);
  } finally {
    art.classList.remove("is-loading");
  }
}

async function showSnippet(art: HTMLElement, file: FileNode): Promise<void> {
  const text: string = await fetchTextPreview(file.id).finally(() => {
    art.classList.remove("is-loading");
  });
  // An empty file, or one that is not really text, still looks like a file.
  if (text.trim() === "") {
    art.classList.add("no-thumb");
    art.prepend(glyph(fileKind(file)));
    return;
  }
  art.prepend(element("pre", "snippet", text));
}
