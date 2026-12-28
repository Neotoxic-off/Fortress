import { clearNotice, showNotice } from "./toast.js";

export const ONEDRIVE_VAULT_WARNING: string =
  "Your vault is inside OneDrive. Sync conflicts can damage it, and OneDrive keeps its own copies of the vault’s files. Keep the vault in a folder OneDrive does not sync: see “Backup and moving to another device” in the README.";

export const ONEDRIVE_IMPORT_WARNING: string =
  "Some imported originals were in OneDrive. Fortress deleted them from this device without overwriting them: OneDrive stores their bytes itself and may keep copies in its version history and online recycle bin. Delete them there too if they must be gone.";

/** Lowercase with backslashes and no trailing separator, as Windows compares paths. */
function comparable(path: string): string {
  return path.replaceAll("/", "\\").replace(/\\+$/, "").toLowerCase();
}

/** True when `path` is one of `folders` or inside one of them. */
export function isInOneDrive(path: string, folders: readonly string[]): boolean {
  const target: string = comparable(path);
  return folders
    .map(comparable)
    .some((folder: string) => target === folder || target.startsWith(`${folder}\\`));
}

/** Shows the notice about a vault inside OneDrive, or clears it once the vault is elsewhere. */
export function warnOneDriveVault(vaultPath: string | null, folders: readonly string[]): void {
  if (vaultPath !== null && isInOneDrive(vaultPath, folders))
    showNotice("onedrive-vault", ONEDRIVE_VAULT_WARNING);
  else clearNotice("onedrive-vault");
}
