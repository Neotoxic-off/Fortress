/** "Fortress 0.1.0 (ab7bb35)", from the version the server sets on `<html>`; "Fortress" without one. */
export function versionLabel(version: string | undefined): string {
  return version === undefined || version === "" ? "Fortress" : `Fortress ${version}`;
}

/** Fills every `[data-version-label]` element with the app version. */
export function showVersion(): void {
  const label: string = versionLabel(document.documentElement.dataset["version"]);
  for (const element of document.querySelectorAll<HTMLElement>("[data-version-label]")) {
    element.textContent = label;
  }
}
