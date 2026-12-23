import { allowCopy } from "./api.js";
import { confirmIdentity } from "./reauth.js";
import { reportError } from "./toast.js";

/** The steps a copy out of the viewer takes, injected so tests run without a page. */
export interface CopySteps {
  /** True at once within a confirmation, else once the user confirmed; false if cancelled. */
  readonly confirm: () => Promise<boolean>;
  /** The server's agreement, refused outside the grace of a confirmation. */
  readonly allow: () => Promise<void>;
  readonly write: (text: string) => Promise<void>;
}

const PAGE_STEPS: CopySteps = {
  confirm: confirmIdentity,
  allow: allowCopy,
  write: async (text: string): Promise<void> => navigator.clipboard.writeText(text),
};

/** Copies `text` only after the user confirmed it is them and the server agreed. */
export async function copyOut(text: string, steps: CopySteps): Promise<void> {
  if (text === "" || !(await steps.confirm())) return;
  await steps.allow();
  await steps.write(text);
}

/**
 * Text shown in `root` leaves only through `copyOut`: copy and cut are held back, and dragging
 * or the context menu, which would copy without asking, do nothing.
 */
export function guardCopy(root: HTMLElement): void {
  const hold = (event: ClipboardEvent): void => {
    const text: string | null = selectedIn(root);
    if (text === null) return;
    event.preventDefault();
    copyOut(text, PAGE_STEPS).catch(reportError);
  };
  document.addEventListener("copy", hold);
  document.addEventListener("cut", hold);
  for (const name of ["dragstart", "contextmenu"] as const) {
    root.addEventListener(name, (event: Event) => {
      event.preventDefault();
    });
  }
}

/** The selected text when the selection touches `root`, else null. */
function selectedIn(root: HTMLElement): string | null {
  const selection: Selection | null = document.getSelection();
  if (selection === null || selection.rangeCount === 0) return null;
  return selection.getRangeAt(0).intersectsNode(root) ? selection.toString() : null;
}
