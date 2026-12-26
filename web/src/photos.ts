import {
  compareNames,
  fileKind,
  formatCount,
  isFile,
  liveNodes,
  type FileNode,
  type VaultNode,
} from "./model.js";

/** How the Photos view splits its timeline: a header per year, per month, or none. */
export type PhotoGrouping = "years" | "months" | "all";

export interface PhotoSection {
  /** "2026" or "December 2026". */
  readonly label: string;
  readonly files: readonly FileNode[];
}

interface Dated {
  readonly file: FileNode;
  readonly time: number;
}

export const PHOTOS_NAME: string = "Photos";
export const PHOTO_GROUPINGS: readonly PhotoGrouping[] = ["years", "months", "all"];
export const DEFAULT_GROUPING: PhotoGrouping = "months";

const MILLISECONDS_PER_SECOND: number = 1000;
const TAKEN_PATTERN: RegExp = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}$/u;
const MONTH_LABEL: Intl.DateTimeFormat = new Intl.DateTimeFormat("en-US", {
  month: "long",
  year: "numeric",
});

/** Photos and videos; SVG drawings are not photos. */
export function isPhoto(node: VaultNode): node is FileNode {
  if (!isFile(node)) return false;
  const kind: string = fileKind(node);
  return kind === "image" || kind === "video";
}

/** A camera's "YYYY-MM-DDTHH:MM:SS", read in local time, in milliseconds; null when not a date. */
export function parseTaken(taken: string): number | null {
  if (!TAKEN_PATTERN.test(taken)) return null;
  const time: number = Date.parse(taken);
  if (Number.isNaN(time)) return null;
  // Date.parse rolls "02-30" over into March: a real date reads back as the same day.
  return localDay(new Date(time)) === taken.slice(0, "YYYY-MM-DD".length) ? time : null;
}

function localDay(date: Date): string {
  const month: string = String(date.getMonth() + 1).padStart(2, "0");
  const day: string = String(date.getDate()).padStart(2, "0");
  return `${String(date.getFullYear()).padStart(4, "0")}-${month}-${day}`;
}

/** The last moment a Date holds: past it, formatting one throws. */
const LATEST_TIME: number = 8.64e15;

/** When the photo was taken, else when the file was last modified, in milliseconds. */
export function photoTime(file: FileNode): number {
  const taken: number | null = file.taken === null ? null : parseTaken(file.taken);
  return taken ?? Math.min(file.modified * MILLISECONDS_PER_SECOND, LATEST_TIME);
}

/** Every photo and video outside the Trash whose name holds `query`, newest first, ties by name. */
export function photoTimeline(nodes: readonly VaultNode[], query: string): FileNode[] {
  const needle: string = query.trim().toLocaleLowerCase();
  return liveNodes(nodes)
    .filter(isPhoto)
    .filter((file: FileNode) => file.name.toLocaleLowerCase().includes(needle))
    .map((file: FileNode): Dated => ({ file, time: photoTime(file) }))
    .sort((left: Dated, right: Dated) => {
      return right.time - left.time || compareNames(left.file.name, right.file.name);
    })
    .map((dated: Dated) => dated.file);
}

/** "December 2026". */
export function monthLabel(time: number): string {
  return MONTH_LABEL.format(new Date(time));
}

export function yearLabel(time: number): string {
  return String(new Date(time).getFullYear());
}

/** The timeline cut at each local year or month; none for All Photos, which has no headers. */
export function photoSections(
  timeline: readonly FileNode[],
  grouping: PhotoGrouping,
): PhotoSection[] {
  if (grouping === "all") return [];
  const label: (time: number) => string = grouping === "years" ? yearLabel : monthLabel;
  const sections: { label: string; files: FileNode[] }[] = [];
  for (const file of timeline) {
    const name: string = label(photoTime(file));
    const last: { label: string; files: FileNode[] } | undefined = sections.at(-1);
    if (last?.label === name) last.files.push(file);
    else sections.push({ label: name, files: [file] });
  }
  return sections;
}

/** "12 photos · 2 videos", or "Empty". */
export function photoCount(files: readonly FileNode[]): string {
  const videos: number = files.filter((file: FileNode) => fileKind(file) === "video").length;
  const photos: number = files.length - videos;
  const parts: string[] = [
    photos > 0 ? formatCount(photos, "photo") : "",
    videos > 0 ? formatCount(videos, "video") : "",
  ].filter((part: string) => part !== "");
  return parts.length === 0 ? "Empty" : parts.join(" · ");
}
