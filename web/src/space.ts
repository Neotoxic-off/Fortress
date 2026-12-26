/** Where items live: null is the vault itself, else the id of a shared folder. */
export type Space = string | null;

let shown: Space = null;

/** The space on screen, which requests about items are for unless they name another. */
export function currentSpace(): Space {
  return shown;
}

export function enterSpace(space: Space): void {
  shown = space;
}

/** The address of `what`, such as "nodes", in `space` (`item_routes` in src/server.rs). */
export function spacePath(space: Space, what: string): string {
  return space === null ? `/api/${what}` : `/api/shared/${encodeURIComponent(space)}/${what}`;
}
