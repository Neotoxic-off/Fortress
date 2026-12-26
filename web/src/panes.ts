import { required } from "./dom.js";

/** The views that fill the window beside the sidebar; one shows at a time. */
export type Pane = "browser" | "passwords" | "settings" | "update";

const PANE_IDS: Readonly<Record<Pane, string>> = {
  browser: "browser-pane",
  passwords: "passwords-view",
  settings: "settings-view",
  update: "update-view",
};

export function showPane(pane: Pane): void {
  // Settings has a menu of its own: one column of choices at a time.
  required("sidebar", HTMLElement).hidden = pane === "settings";
  const passwords: HTMLElement = required("passwords-button", HTMLElement);
  passwords.classList.toggle("is-active", pane === "passwords");
  passwords.setAttribute("aria-current", String(pane === "passwords"));
  for (const [name, id] of Object.entries(PANE_IDS)) {
    required(id, HTMLElement).hidden = name !== pane;
  }
}

export function isPaneShown(pane: Pane): boolean {
  return !required(PANE_IDS[pane], HTMLElement).hidden;
}

/** Back to the files, only when `pane` is the one on screen. */
export function leavePane(pane: Pane): void {
  if (isPaneShown(pane)) showPane("browser");
}

/** A folder or library row in the sidebar always shows the files. */
export function installPanes(): void {
  for (const id of ["library-nav", "folder-tree"]) {
    required(id, HTMLElement).addEventListener("click", () => {
      showPane("browser");
    });
  }
}
