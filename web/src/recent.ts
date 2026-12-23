import { countRecentShortcuts, removeRecentShortcuts } from "./api.js";
import { formatCount } from "./model.js";
import { clearNotice, reportError, showNotice, showToast } from "./toast.js";

/** What the notice after an import says about the shortcuts Windows Recent keeps. */
export function recentShortcutsMessage(count: number): string {
  return `Windows Recent still lists ${formatCount(count, "shortcut")} to the originals you imported. Jump lists and the thumbnail cache are not covered.`;
}

export function removedShortcutsMessage(count: number): string {
  return `Removed ${formatCount(count, "shortcut")} from Windows Recent.`;
}

async function removeShortcuts(): Promise<void> {
  const removed: number = await removeRecentShortcuts();
  clearNotice("recent-shortcuts");
  showToast(removedShortcutsMessage(removed));
}

/** After an import, offers to remove the Windows Recent shortcuts to the originals it erased. */
export async function offerRecentCleanup(): Promise<void> {
  const count: number = await countRecentShortcuts();
  if (count === 0) return;
  showNotice("recent-shortcuts", recentShortcutsMessage(count), {
    label: "Remove",
    run: (): void => {
      void removeShortcuts().catch(reportError);
    },
  });
}
