import type { FileNode, NodeId } from "./model.js";
import type { SharedFolder } from "./schema.js";
import type { Space } from "./space.js";

/** Full-window preview of photos, videos, audio, PDF and text (viewer.ts). */
export interface ViewerControl {
  readonly isOpen: boolean;
  /** Opens on `id`; the user can step through every file in `files`. */
  open(files: readonly FileNode[], id: NodeId): void;
  close(): void;
  handleKey(event: KeyboardEvent): void;
}

/** Background import of dropped or picked paths (imports.ts). */
export interface ImportControl {
  /** Starts importing `paths` into the folder `parent` of `space` (null: its top). */
  start(space: Space, parent: NodeId | null, paths: readonly string[]): Promise<void>;
  /** Starts importing the file `path` as the new version of `old`, which goes to the Trash. */
  replace(space: Space, old: NodeId, path: string): Promise<void>;
  /** Shows or hides the drop overlay naming the folder items will land in. */
  setDragging(active: boolean, targetName: string): void;
}

/** Background export of vault items to a folder picked in a native dialog (imports.ts). */
export interface ExportControl {
  /** Starts copying `ids`, unencrypted, into the picked folder `destination`. */
  start(
    space: Space,
    ids: readonly NodeId[],
    destination: string,
    cleanPhotos: boolean,
  ): Promise<void>;
}

/** Sealed share packages (share.ts). */
export interface ShareControl {
  /** Seals `ids` into one encrypted file that opens with a passphrase shown once. */
  seal(ids: readonly NodeId[]): Promise<void>;
  /** Picks a package and adds what it holds to the vault. */
  open(): Promise<void>;
}

/** A folder of the vault to share a copy of. */
export interface FolderSource {
  readonly name: string;
  /** What is right inside it. */
  readonly ids: readonly NodeId[];
}

/** Shared folders (sharedfolders.ts). */
export interface FolderControl {
  /** Asks for a name, makes a shared folder and copies `source` into it, if any. */
  create(source: FolderSource | null): void;
  /** Asks for an invitation, then joins. */
  join(): void;
  /** Shows who takes part. */
  showPeople(folder: string): Promise<void>;
  /** Opens one that is not open, once the user agreed, or says what is wrong with it. */
  resolve(folder: SharedFolder): Promise<void>;
  /** Removes the folder from this PC once the user agreed. */
  leave(folder: SharedFolder): Promise<void>;
  /** Copies items to the top of another space. */
  copy(ids: readonly NodeId[], from: Space, to: Space): Promise<void>;
}

/** The file browser: sidebar, toolbar, grid and every item action (browser.ts). */
export interface BrowserControl {
  /** Fetches the vault contents again and renders them. */
  reload(): Promise<void>;
  /** Forgets everything shown, after the vault locks. */
  reset(): void;
  handleKey(event: KeyboardEvent): void;
  /** Name of the folder a drop would import into. */
  dropTargetName(): string;
  /** Imports native paths into the folder on screen. */
  importPaths(paths: readonly string[]): void;
}

export interface BrowserServices {
  readonly viewer: ViewerControl;
  readonly imports: ImportControl;
  readonly exports: ExportControl;
  readonly shares: ShareControl;
  readonly folders: FolderControl;
  readonly onLock: () => void;
}
