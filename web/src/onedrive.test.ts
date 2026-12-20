import { describe, expect, it } from "vitest";

import { isInOneDrive } from "./onedrive.js";

const FOLDERS: readonly string[] = ["C:\\Users\\me\\OneDrive", "D:\\OneDrive - Contoso\\"];

describe("isInOneDrive", () => {
  it.each([
    ["C:\\Users\\me\\OneDrive", true],
    ["C:\\Users\\me\\OneDrive\\Documents\\Fortress Vault", true],
    ["c:/users/ME/onedrive/photos/beach.jpg", true],
    ["D:\\OneDrive - Contoso\\report.pdf", true],
    ["C:\\Users\\me\\OneDrive - Contoso\\notes.txt", false],
    ["C:\\Users\\me\\OneDriveBackup\\notes.txt", false],
    ["C:\\Users\\me\\Documents", false],
    ["", false],
  ])("tells whether %j is inside OneDrive: %s", (path: string, expected: boolean) => {
    expect(isInOneDrive(path, FOLDERS)).toBe(expected);
  });

  it("finds nothing without OneDrive folders", () => {
    expect(isInOneDrive("C:\\Users\\me\\OneDrive\\a.jpg", [])).toBe(false);
  });
});
