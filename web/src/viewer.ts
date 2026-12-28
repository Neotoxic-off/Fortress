import { downloadUrl, fetchTextPreview, fetchTextStart, fileUrl, pdfUrl } from "./api.js";
import type { ViewerControl } from "./contracts.js";
import {
  button,
  cloneTemplate,
  element,
  forgetPreviewFont,
  icon,
  nameElement,
  nameNodes,
  required,
} from "./dom.js";
import {
  extensionLabel,
  extensionOf,
  fileKind,
  type FileKind,
  type FileNode,
  formatBytes,
  isPreviewable,
  type NodeId,
  paletteIndex,
  type PreviewKind,
  stripWindow,
  visibleText,
} from "./model.js";
import { parseMarkdown, renderMarkdown } from "./markdown.js";
import { guardCopy } from "./clipboard.js";
import { guardDownload } from "./reauth.js";
import { onPhone, type Point, swipeStep } from "./phone.js";
import { thumbnailUrl } from "./thumbs.js";
import { reportError } from "./toast.js";
import { KEY_ZOOM_FACTOR, PhotoZoom } from "./zoom.js";

/** What wry gives the page when the window handles its messages (src/window.rs). */
interface NativeIpc {
  postMessage(message: string): void;
}

declare global {
  interface Window {
    ipc?: NativeIpc;
  }
}

interface StageHooks {
  /** The media of the stage failed to load. */
  readonly fail: (event: Event) => void;
  /** The media of the stage played to its end. */
  readonly ended: (event: Event) => void;
}

type StageBuilder = (file: FileNode, hooks: StageHooks) => HTMLElement;

const STRIP_RADIUS: number = 12;
const AUDIO_HUES: number = 6;
/** Text past this size is cut, so a huge log cannot freeze the page. */
const TEXT_VIEW_BYTES: number = 512 * 1024;
const TRUNCATED_NOTE: string = "Showing the first 512 KB.";
const MARKDOWN_NAME: RegExp = /\.(md|markdown)$/i;
const TABLE_EXTENSIONS: ReadonlySet<string> = new Set(["csv", "tsv"]);
const ARROW_STEPS: ReadonlyMap<string, number> = new Map([
  ["ArrowLeft", -1],
  ["ArrowRight", 1],
]);
const SLIDE_MILLISECONDS: number = 4000;

/** `index` brought back into 0..length-1, so stepping wraps around. */
export function wrapIndex(index: number, length: number): number {
  return ((index % length) + length) % length;
}

/** The next photo of a slideshow, or null after the last one: slideshows do not loop. */
export function nextSlide(index: number, length: number): number | null {
  return index + 1 < length ? index + 1 : null;
}

/**
 * True when the focused element keeps `key` (lower case) for itself: a player keeps every key
 * but Escape, a button or link keeps Space to press it. `tagName` is the element's, upper case.
 */
export function keepsOwnKey(key: string, tagName: string): boolean {
  if (tagName === "VIDEO" || tagName === "AUDIO") return key !== "escape";
  return key === " " && (tagName === "BUTTON" || tagName === "A");
}

/** The message that asks the native window to enter or leave full screen. */
export function fullScreenMessage(on: boolean): string {
  return on ? "fullScreen:on" : "fullScreen:off";
}

/** "3 of 12", or the file size when the file is shown alone. */
export function counterText(index: number, count: number, size: number): string {
  if (count < 2) return formatBytes(size);
  return `${(index + 1).toLocaleString("en-US")} of ${count.toLocaleString("en-US")}`;
}

/** "MP3 · 4.2 MB", or only the size when the name has no extension. */
export function audioMeta(file: FileNode): string {
  return [extensionLabel(file.name), formatBytes(file.size)]
    .filter((part: string) => part !== "")
    .join(" · ");
}

/** The note shown above a text file cut at the preview limit, or null when it is whole. */
export function truncationNote(size: number): string | null {
  return size > TEXT_VIEW_BYTES ? TRUNCATED_NOTE : null;
}

export function isMarkdown(file: FileNode): boolean {
  return file.mime === "text/markdown" || MARKDOWN_NAME.test(file.name);
}

function playFrom(media: HTMLMediaElement, file: FileNode, hooks: StageHooks): void {
  media.src = fileUrl(file.id);
  media.controls = true;
  media.autoplay = true;
  media.addEventListener("error", hooks.fail);
}

function photoStage(file: FileNode, hooks: StageHooks): HTMLElement {
  const photo: HTMLImageElement = element("img", "viewer-photo");
  photo.alt = visibleText(file.name);
  photo.decoding = "async";
  photo.addEventListener("load", () => {
    photo.classList.add("is-loaded");
  });
  photo.addEventListener("error", hooks.fail);
  photo.src = fileUrl(file.id);
  return photo;
}

function videoStage(file: FileNode, hooks: StageHooks): HTMLElement {
  const video: HTMLVideoElement = element("video", "viewer-video");
  video.playsInline = true;
  playFrom(video, file, hooks);
  return video;
}

function audioStage(file: FileNode, hooks: StageHooks): HTMLElement {
  const art: HTMLDivElement = element(
    "div",
    `audio-art hue-${String(paletteIndex(file.id, AUDIO_HUES))}`,
  );
  art.append(cloneTemplate("tpl-wave-art"));
  const player: HTMLAudioElement = element("audio", "audio-player");
  playFrom(player, file, hooks);
  player.addEventListener("ended", hooks.ended);
  const card: HTMLDivElement = element("div", "audio-card");
  card.append(
    art,
    nameElement("h3", "audio-title", file.name),
    element("p", "audio-meta", audioMeta(file)),
    player,
  );
  return card;
}

function pdfStage(file: FileNode): HTMLElement {
  // The web view of Android draws no PDF.
  if (onPhone()) return unavailable();
  const frame: HTMLIFrameElement = element("iframe", "viewer-pdf");
  frame.title = `PDF preview of ${visibleText(file.name)}`;
  frame.src = pdfUrl(file.id);
  return frame;
}

/** The sheet that shows what `load` gives, once it does. */
function sheetStage(file: FileNode, load: () => Promise<readonly Node[]>): HTMLElement {
  const sheet: HTMLDivElement = element("div", "viewer-text is-loading");
  // Focusable so the keyboard can scroll it.
  sheet.tabIndex = 0;
  sheet.setAttribute("aria-label", visibleText(file.name));
  load().then(
    (shown: readonly Node[]) => {
      sheet.classList.remove("is-loading");
      sheet.append(...shown);
    },
    (error: unknown) => {
      // A sheet already replaced by another file has no parent, so this does nothing then.
      sheet.replaceWith(unavailable());
      console.warn("Fortress: a preview could not be loaded.", error);
    },
  );
  return sheet;
}

function textStage(file: FileNode): HTMLElement {
  return sheetStage(file, async (): Promise<readonly Node[]> => {
    const text: string = file.size === 0 ? "" : await fetchTextStart(file.id, TEXT_VIEW_BYTES);
    const note: string | null = truncationNote(file.size);
    const shown: Node = await textElement(file, text);
    return note === null ? [shown] : [element("p", "text-note", note), shown];
  });
}

async function textElement(file: FileNode, text: string): Promise<Node> {
  if (TABLE_EXTENSIONS.has(extensionOf(file.name))) {
    return (await import("./documents.js")).tablePreview(text);
  }
  if (!isMarkdown(file)) return element("pre", "plain-text", text);
  const article: HTMLElement = element("article", "markdown");
  article.append(renderMarkdown(parseMarkdown(text)));
  return article;
}

/** The code that reads documents is loaded with the first one opened. */
function documentStage(file: FileNode): HTMLElement {
  return sheetStage(file, async (): Promise<readonly Node[]> =>
    (await import("./documents.js")).documentPreview(file),
  );
}

const STAGE_BUILDERS: Readonly<Record<PreviewKind, StageBuilder>> = {
  image: photoStage,
  video: videoStage,
  audio: audioStage,
  pdf: pdfStage,
  text: textStage,
  document: documentStage,
  archive: documentStage,
  font: documentStage,
};

function unavailable(): HTMLElement {
  const fallback: HTMLDivElement = element("div", "viewer-fallback");
  fallback.append(
    icon("file"),
    element("h3", "", "Preview not available"),
    element(
      "p",
      "",
      onPhone()
        ? "Fortress can’t show this format on a phone. Hold the file in its folder, then choose Export… to open it in another app."
        : "Fortress can’t show this format. Download an unencrypted copy to open it in another app.",
    ),
  );
  return fallback;
}

function stripLabel(file: FileNode): HTMLElement {
  return nameElement("span", "strip-label", file.name);
}

function stripPdf(): HTMLElement {
  const art: HTMLSpanElement = element("span", "strip-art");
  art.append(cloneTemplate("tpl-pdf-art"));
  return art;
}

function stripThumbnail(file: FileNode): HTMLElement {
  const thumbnail: HTMLImageElement = element("img");
  thumbnail.alt = "";
  thumbnail.loading = "lazy";
  thumbnail.decoding = "async";
  void thumbnailUrl(file)
    .then((url: string | null) => {
      if (url === null) thumbnail.replaceWith(stripLabel(file));
      else thumbnail.src = url;
    })
    .catch(reportError);
  return thumbnail;
}

export class Viewer implements ViewerControl {
  private readonly root: HTMLElement = required("viewer", HTMLElement);
  private readonly closeButton: HTMLButtonElement = required("viewer-close", HTMLButtonElement);
  private readonly title: HTMLElement = required("viewer-title", HTMLElement);
  private readonly counter: HTMLElement = required("viewer-counter", HTMLElement);
  private readonly download: HTMLAnchorElement = required("viewer-download", HTMLAnchorElement);
  private readonly stage: HTMLElement = required("viewer-stage", HTMLElement);
  private readonly strip: HTMLElement = required("viewer-strip", HTMLElement);
  private readonly previous: HTMLButtonElement = required("viewer-prev", HTMLButtonElement);
  private readonly next: HTMLButtonElement = required("viewer-next", HTMLButtonElement);
  private readonly play: HTMLButtonElement = required("viewer-play", HTMLButtonElement);
  private files: readonly FileNode[] = [];
  private index: number = 0;
  /** The list the strip was built from, and the part of it the strip shows. */
  private stripFiles: readonly FileNode[] = [];
  private stripShown: readonly [number, number] = [0, 0];
  private returnFocus: HTMLElement | null = null;
  /** Zoom of the photo on stage; null for any other kind. */
  private zoom: PhotoZoom | null = null;
  private slideTimer: number | null = null;
  private fullScreen: boolean = false;
  /** What closing does during Show Only These, where there is nothing to go back to. */
  private leaveOnly: (() => void) | null = null;
  /** Keys without Ctrl, Alt or Cmd, by `event.key` in lower case. */
  private readonly keys: Readonly<Record<string, () => void>> = {
    escape: (): void => {
      this.leave();
    },
    " ": (): void => {
      this.leave();
    },
    f: (): void => {
      this.setFullScreen(!this.fullScreen);
    },
    s: (): void => {
      this.startSlideshow();
    },
    "+": (): void => {
      this.zoom?.zoomBy(KEY_ZOOM_FACTOR);
    },
    "=": (): void => {
      this.zoom?.zoomBy(KEY_ZOOM_FACTOR);
    },
    "-": (): void => {
      this.zoom?.zoomBy(1 / KEY_ZOOM_FACTOR);
    },
    "0": (): void => {
      this.zoom?.reset();
    },
  };
  /** Where a finger went down on the stage; null while no swipe can start. */
  private swipeFrom: Point | null = null;
  /** First lines of the text files in the filmstrip, kept while the viewer is open. */
  private readonly snippets: Map<NodeId, Promise<string>> = new Map<NodeId, Promise<string>>();
  private readonly hooks: StageHooks = {
    fail: (event: Event): void => {
      if (this.isOnStage(event)) this.stage.replaceChildren(unavailable());
    },
    ended: (event: Event): void => {
      if (this.isOnStage(event) && this.index < this.files.length - 1) this.show(this.index + 1);
    },
  };

  public constructor() {
    guardDownload(this.download);
    guardCopy(this.root);
    this.closeButton.addEventListener("click", () => {
      this.leave();
    });
    this.previous.addEventListener("click", () => {
      this.step(-1);
    });
    this.next.addEventListener("click", () => {
      this.step(1);
    });
    this.play.addEventListener("click", () => {
      this.startSlideshow();
    });
    this.wireSwipe();
    // Any click stops a slideshow, and does nothing else.
    this.root.addEventListener(
      "click",
      (event: MouseEvent) => {
        if (this.slideTimer === null) return;
        event.preventDefault();
        event.stopPropagation();
        this.stopSlideshow();
      },
      true,
    );
  }

  /** A finger across the stage shows the file beside, unless it moves or zooms a photo. */
  private wireSwipe(): void {
    this.stage.addEventListener("pointerdown", (event: PointerEvent) => {
      const single: boolean = event.pointerType === "touch" && event.isPrimary;
      this.swipeFrom = single && !this.isZoomed() ? { x: event.clientX, y: event.clientY } : null;
    });
    this.stage.addEventListener("pointercancel", () => {
      this.swipeFrom = null;
    });
    this.stage.addEventListener("pointerup", (event: PointerEvent) => {
      const from: Point | null = this.swipeFrom;
      this.swipeFrom = null;
      if (from === null || this.isZoomed()) return;
      const step: -1 | 0 | 1 = swipeStep(from, { x: event.clientX, y: event.clientY });
      if (step !== 0) this.step(step);
    });
  }

  private isZoomed(): boolean {
    return this.stage.querySelector(".is-zoomed") !== null;
  }

  /** Back on a phone. */
  public goBack(): boolean {
    if (!this.isOpen) return false;
    if (this.slideTimer === null) this.leave();
    else this.stopSlideshow();
    return true;
  }

  public get isOpen(): boolean {
    return !this.root.hidden;
  }

  public get isPlaying(): boolean {
    return this.slideTimer !== null;
  }

  /** Show Only These is on screen. */
  public get showsOnly(): boolean {
    return this.leaveOnly !== null;
  }

  /** Shows `files` alone, with no copy to save; closing calls `leave` and stays until `close`. */
  public openOnly(files: readonly FileNode[], id: NodeId, leave: () => void): void {
    this.setLeaveOnly(leave);
    this.open(files, id);
  }

  public open(files: readonly FileNode[], id: NodeId): void {
    const index: number = files.findIndex((file: FileNode) => file.id === id);
    if (index < 0) throw new Error(`The viewer was asked to open ${id}, which is not in its list.`);
    if (!this.isOpen) {
      this.returnFocus =
        document.activeElement instanceof HTMLElement ? document.activeElement : null;
    }
    this.files = files;
    this.root.hidden = false;
    this.show(index);
    this.closeButton.focus();
  }

  public close(): void {
    if (!this.isOpen) return;
    this.setLeaveOnly(null);
    this.stopSlideshow();
    this.setFullScreen(false);
    this.root.hidden = true;
    this.title.textContent = "";
    forgetPreviewFont();
    this.zoom = null;
    this.stage.replaceChildren();
    this.strip.replaceChildren();
    this.stripFiles = [];
    this.files = [];
    this.snippets.clear();
    this.returnFocus?.focus();
    this.returnFocus = null;
  }

  public handleKey(event: KeyboardEvent): void {
    if (this.slideTimer !== null) {
      // Any key stops a slideshow, and does nothing else.
      event.preventDefault();
      this.stopSlideshow();
      return;
    }
    const action: (() => void) | undefined = this.keyAction(event);
    if (action === undefined) return;
    event.preventDefault();
    action();
  }

  private leave(): void {
    if (this.leaveOnly === null) this.close();
    else this.leaveOnly();
  }

  private setLeaveOnly(leave: (() => void) | null): void {
    this.leaveOnly = leave;
    this.root.classList.toggle("is-only", leave !== null);
    this.closeButton.setAttribute("aria-label", leave === null ? "Close" : "Lock Vault");
  }

  private keyAction(event: KeyboardEvent): (() => void) | undefined {
    const key: string = event.key.toLowerCase();
    const tagName: string = event.target instanceof Element ? event.target.tagName : "";
    if (keepsOwnKey(key, tagName)) return undefined;
    const delta: number | undefined = ARROW_STEPS.get(event.key);
    if (delta !== undefined) {
      return (): void => {
        this.step(delta);
      };
    }
    if (event.ctrlKey || event.metaKey || event.altKey) return undefined;
    return this.keys[key];
  }

  private setFullScreen(on: boolean): void {
    if (this.fullScreen === on) return;
    this.fullScreen = on;
    // Full screen has no title bar: CSS hides it and moves the screens up.
    document.documentElement.toggleAttribute("data-full-screen", on);
    window.ipc?.postMessage(fullScreenMessage(on));
  }

  /** Slideshows show photos only, so the play button is there only among photos. */
  private canPlay(): boolean {
    const file: FileNode | undefined = this.files[this.index];
    return this.files.length > 1 && file !== undefined && fileKind(file) === "image";
  }

  private startSlideshow(): void {
    if (!this.canPlay() || this.slideTimer !== null) return;
    this.slideTimer = window.setInterval(() => {
      this.advanceSlide();
    }, SLIDE_MILLISECONDS);
    this.root.classList.add("is-playing");
  }

  private advanceSlide(): void {
    const next: number | null = nextSlide(this.index, this.files.length);
    if (next === null) this.stopSlideshow();
    else this.show(next);
  }

  private stopSlideshow(): void {
    if (this.slideTimer !== null) window.clearInterval(this.slideTimer);
    this.slideTimer = null;
    this.root.classList.remove("is-playing");
  }

  private step(delta: number): void {
    if (this.files.length < 2) return;
    this.show(wrapIndex(this.index + delta, this.files.length));
  }

  private show(index: number): void {
    const file: FileNode | undefined = this.files[index];
    if (file === undefined) return;
    this.index = index;
    this.renderBar(file);
    this.renderStage(file);
    this.renderStrip();
  }

  private renderBar(file: FileNode): void {
    const single: boolean = this.files.length < 2;
    this.title.replaceChildren(...nameNodes(file.name));
    this.counter.textContent = counterText(this.index, this.files.length, file.size);
    this.download.href = downloadUrl(file.id);
    this.download.download = file.name;
    this.previous.hidden = single;
    this.next.hidden = single;
    this.play.hidden = !this.canPlay();
  }

  private renderStage(file: FileNode): void {
    const kind: FileKind = fileKind(file);
    this.root.dataset["kind"] = kind;
    const shown: HTMLElement = isPreviewable(kind)
      ? STAGE_BUILDERS[kind](file, this.hooks)
      : unavailable();
    this.zoom = shown instanceof HTMLImageElement ? new PhotoZoom(shown, this.stage) : null;
    this.stage.replaceChildren(shown);
    if (this.showsOnly) {
      // The player's own menu offers Download otherwise.
      this.stage.querySelector("video, audio")?.setAttribute("controlslist", "nodownload");
    }
  }

  /** True when the event comes from what the stage shows now, not from a file left behind. */
  private isOnStage(event: Event): boolean {
    return event.currentTarget instanceof Node && this.stage.contains(event.currentTarget);
  }

  private renderStrip(): void {
    const many: boolean = this.files.length > 1;
    this.strip.hidden = !many;
    if (!many) {
      this.strip.replaceChildren();
      return;
    }
    const keepFocus: boolean = this.strip.contains(document.activeElement);
    const [start, end]: readonly [number, number] = this.stripShown;
    const rebuilt: boolean =
      this.files !== this.stripFiles || this.index < start || this.index >= end;
    if (rebuilt) this.fillStrip();
    this.strip.querySelector('[aria-current="true"]')?.removeAttribute("aria-current");
    const current: Element | null = this.strip.children.item(this.index - this.stripShown[0]);
    if (!(current instanceof HTMLElement)) return;
    current.setAttribute("aria-current", "true");
    // A new strip jumps into place; within the same strip, the current item glides there.
    const behavior: ScrollBehavior = rebuilt ? "instant" : "auto";
    current.scrollIntoView({ block: "nearest", inline: "center", behavior });
    if (keepFocus) current.focus();
  }

  /** Builds the strip anew, around the current file: a long list shows only part of it. */
  private fillStrip(): void {
    const [start, end]: [number, number] = stripWindow(this.files.length, this.index, STRIP_RADIUS);
    const items: HTMLButtonElement[] = this.files
      .slice(start, end)
      .map((file: FileNode, offset: number) => this.stripItem(file, start + offset));
    this.strip.replaceChildren(...items);
    this.stripFiles = this.files;
    this.stripShown = [start, end];
  }

  private stripItem(file: FileNode, index: number): HTMLButtonElement {
    const item: HTMLButtonElement = button("strip-item", "", () => {
      this.show(index);
    });
    item.setAttribute("aria-label", visibleText(file.name));
    item.append(this.stripArt(file));
    return item;
  }

  private stripArt(file: FileNode): HTMLElement {
    switch (fileKind(file)) {
      case "image":
      case "video":
        return stripThumbnail(file);
      case "pdf":
        return stripPdf();
      case "text":
        return this.stripSnippet(file);
      case "audio":
      case "document":
      case "archive":
      case "font":
      case "other":
        return stripLabel(file);
    }
  }

  private stripSnippet(file: FileNode): HTMLElement {
    const art: HTMLSpanElement = element("span", "strip-art");
    const snippet: HTMLPreElement = element("pre", "snippet");
    art.append(snippet);
    let loading: Promise<string> | undefined = this.snippets.get(file.id);
    if (loading === undefined) {
      loading = fetchTextPreview(file.id);
      this.snippets.set(file.id, loading);
    }
    loading.then(
      (text: string) => {
        snippet.textContent = text;
      },
      (error: unknown) => {
        art.replaceWith(stripLabel(file));
        console.warn("Fortress: a filmstrip preview could not be loaded.", error);
      },
    );
    return art;
  }
}
