import { fetchThumbnail, fileUrl, isHere, storeThumbnail } from "./api.js";
import { fileKind, type FileNode, type NodeId } from "./model.js";
import { currentSpace, type Space } from "./space.js";

export interface Size {
  readonly width: number;
  readonly height: number;
}

/** A thumbnail being loaded. */
interface Loading {
  readonly file: FileNode;
  /** Where the file is, even if another space is on screen by then. */
  readonly space: Space;
  readonly startedIn: number;
}

const FRAME_SECONDS: number = 1;
const MAX_EDGE: number = 480;
const JPEG_QUALITY: number = 0.85;
const CAPTURE_TIMEOUT_MILLISECONDS: number = 15_000;

const cache: Map<NodeId, Promise<string | null>> = new Map<NodeId, Promise<string | null>>();
/** The files without a thumbnail that were not on this PC when it was asked for. */
const missing: Set<NodeId> = new Set<NodeId>();
const createdUrls: Set<string> = new Set<string>();
let captures: Promise<void> = Promise.resolve();
/** Bumped on lock, so work started before it never hands out a URL. */
let generation: number = 0;

/** Where to grab a video frame: one second in, or the middle of shorter clips. */
export function frameTime(duration: number): number {
  return Number.isFinite(duration) ? Math.min(FRAME_SECONDS, duration / 2) : FRAME_SECONDS;
}

/** Scales `size` down so its longer edge is at most `maxEdge`, never up. */
export function fitWithin(size: Size, maxEdge: number): Size {
  const scale: number = Math.min(1, maxEdge / Math.max(size.width, size.height));
  return {
    width: Math.max(1, Math.round(size.width * scale)),
    height: Math.max(1, Math.round(size.height * scale)),
  };
}

/** A blob: URL of the item's thumbnail, or null when it has none and none can be made. */
export function thumbnailUrl(file: FileNode): Promise<string | null> {
  const cached: Promise<string | null> | undefined = cache.get(file.id);
  if (cached !== undefined) return cached;
  const pending: Promise<string | null> = loadThumbnail({
    file,
    space: currentSpace(),
    startedIn: generation,
  }).catch((error: unknown) => {
    if (cache.get(file.id) === pending) cache.delete(file.id);
    throw error;
  });
  cache.set(file.id, pending);
  return pending;
}

/** Lets the files that were not on this PC try again: they may have arrived since. */
export function retryMissingThumbnails(): void {
  for (const id of missing) cache.delete(id);
  missing.clear();
}

/** Revokes every thumbnail URL handed out, after the vault locks. */
export function forgetThumbnails(): void {
  generation += 1;
  for (const url of createdUrls) URL.revokeObjectURL(url);
  createdUrls.clear();
  missing.clear();
  cache.clear();
}

async function loadThumbnail(loading: Loading): Promise<string | null> {
  const { file, space, startedIn }: Loading = loading;
  const image: Blob | null =
    (await fetchThumbnail(file.id, space)) ?? (await captureIfVideo(loading));
  if (startedIn !== generation) return null;
  if (image === null) {
    if (!(await isHere(file.id, space))) missing.add(file.id);
    return null;
  }
  const url: string = URL.createObjectURL(image);
  createdUrls.add(url);
  return url;
}

function captureIfVideo(loading: Loading): Promise<Blob | null> {
  if (fileKind(loading.file) !== "video") return Promise.resolve(null);
  const capture: Promise<Blob | null> = captures.then(() => captureAndStore(loading));
  // The queue only runs captures one at a time; each caller still receives its own failure.
  captures = capture.then(
    () => undefined,
    () => undefined,
  );
  return capture;
}

async function captureAndStore({ file, space, startedIn }: Loading): Promise<Blob | null> {
  if (startedIn !== generation) return null;
  const frame: Blob | null = await captureFrame(fileUrl(file.id, space));
  if (frame !== null) await storeThumbnail(file.id, space, frame);
  return frame;
}

async function captureFrame(source: string): Promise<Blob | null> {
  const video: HTMLVideoElement = document.createElement("video");
  video.muted = true;
  video.preload = "auto";
  video.src = source;
  try {
    return await withTimeout(firstFrame(video), CAPTURE_TIMEOUT_MILLISECONDS);
  } finally {
    video.removeAttribute("src");
    video.load();
  }
}

async function firstFrame(video: HTMLVideoElement): Promise<Blob | null> {
  if (!(await nextEvent(video, "loadedmetadata"))) return null;
  if (video.videoWidth === 0 || video.videoHeight === 0) return null;
  video.currentTime = frameTime(video.duration);
  if (!(await nextEvent(video, "seeked"))) return null;
  return drawFrame(video);
}

/** True once `type` fires, false if the video fails first (unsupported codec, bad file). */
function nextEvent(video: HTMLVideoElement, type: "loadedmetadata" | "seeked"): Promise<boolean> {
  return new Promise((resolve: (happened: boolean) => void) => {
    const listening: AbortController = new AbortController();
    const settle = (happened: boolean): void => {
      listening.abort();
      resolve(happened);
    };
    video.addEventListener(
      type,
      () => {
        settle(true);
      },
      { signal: listening.signal },
    );
    video.addEventListener(
      "error",
      () => {
        settle(false);
      },
      { signal: listening.signal },
    );
  });
}

function withTimeout<T>(work: Promise<T>, milliseconds: number): Promise<T | null> {
  let timer: number = 0;
  const timeout: Promise<null> = new Promise<null>((resolve: (value: null) => void) => {
    timer = window.setTimeout(() => {
      resolve(null);
    }, milliseconds);
  });
  return Promise.race([work, timeout]).finally(() => {
    window.clearTimeout(timer);
  });
}

function drawFrame(video: HTMLVideoElement): Promise<Blob | null> {
  const size: Size = fitWithin({ width: video.videoWidth, height: video.videoHeight }, MAX_EDGE);
  const canvas: HTMLCanvasElement = document.createElement("canvas");
  canvas.width = size.width;
  canvas.height = size.height;
  const context: CanvasRenderingContext2D | null = canvas.getContext("2d");
  if (context === null) return Promise.resolve(null);
  context.drawImage(video, 0, 0, size.width, size.height);
  return new Promise((resolve: (blob: Blob | null) => void) => {
    canvas.toBlob(resolve, "image/jpeg", JPEG_QUALITY);
  });
}
