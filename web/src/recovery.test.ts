import type { PasswordCheck } from "./model.js";
import { describe, expect, it } from "vitest";

import {
  checkPasswordChange,
  checkRecovery,
  groupRecoveryKey,
  KeyDisplay,
  recoverySymbols,
  sheetDate,
  staleBackupMessage,
} from "./recovery.js";

const KEY: string = "0123-4567-89AB-CDEF-GHJK-MNPQ-RSTV-WXYZ-0123-4567-89AB-CDEF-GHJ0";
const SYMBOLS: string = KEY.replaceAll("-", "");
const PASSWORD: string = "correct horse battery staple";
const MINIMUM: number = 15;

describe("recoverySymbols", () => {
  it.each<[string, string]>([
    ["the key as shown", KEY],
    ["lower case", KEY.toLowerCase()],
    ["no dashes", SYMBOLS],
    ["spaces and line breaks", KEY.replaceAll("-", " \n ")],
    ["the letter O for zero", KEY.replaceAll("0", "O")],
    ["the letters I and l for one", KEY.replace("1", "I").replaceAll("1", "l")],
  ])("reads %s", (_: string, text: string): void => {
    expect(recoverySymbols(text)).toBe(SYMBOLS);
  });

  it.each<[string, string]>([
    ["the letter U", "U"],
    ["punctuation", "AB!C"],
    ["a letter that upper-cases to two", "ß"],
  ])("refuses %s", (_: string, text: string): void => {
    expect(recoverySymbols(text)).toBeNull();
  });

  it("reads an empty text as no symbols", () => {
    expect(recoverySymbols("")).toBe("");
  });
});

describe("groupRecoveryKey", () => {
  it.each<[string, string, string]>([
    ["a whole key", SYMBOLS, KEY],
    ["a partial last group", "ABCDEF", "ABCD-EF"],
    ["nothing", "", ""],
  ])("groups %s", (_: string, symbols: string, grouped: string): void => {
    expect(groupRecoveryKey(symbols)).toBe(grouped);
  });
});

describe("checkRecovery", () => {
  it("is ready with a whole key and a confirmed password", () => {
    expect(checkRecovery(KEY, PASSWORD, PASSWORD, MINIMUM).ready).toBe(true);
  });

  it.each<[string, string, string, string, string]>([
    ["a stray character", "U", PASSWORD, PASSWORD, "A recovery key holds only letters and digits."],
    ["a short key", KEY.slice(1), PASSWORD, PASSWORD, "51 of 52 recovery key characters."],
    ["a short password", KEY, "short", "short", "10 more characters needed."],
    ["an unconfirmed password", KEY, PASSWORD, `${PASSWORD}!`, "The passwords don’t match."],
  ])(
    "is not ready with %s",
    (_: string, key: string, password: string, confirmation: string, hint: string): void => {
      const check: PasswordCheck = checkRecovery(key, password, confirmation, MINIMUM);

      expect(check).toMatchObject({ ready: false, hint });
    },
  );
});

describe("checkPasswordChange", () => {
  it("is ready with the current password and a confirmed new one", () => {
    expect(checkPasswordChange("old", PASSWORD, PASSWORD, MINIMUM).ready).toBe(true);
  });

  it("asks for the current password first", () => {
    const check: PasswordCheck = checkPasswordChange("", PASSWORD, PASSWORD, MINIMUM);

    expect(check).toMatchObject({ ready: false, hint: "Enter your current password." });
  });

  it("checks the new password like setup does", () => {
    const check: PasswordCheck = checkPasswordChange("old", "short", "short", MINIMUM);

    expect(check).toMatchObject({ ready: false, hint: "10 more characters needed." });
  });
});

describe("KeyDisplay", () => {
  it("keeps a shown key until it is confirmed", () => {
    const display: KeyDisplay = new KeyDisplay();
    display.show();

    expect([display.mustStay(false), display.mustStay(true)]).toEqual([true, false]);
  });

  it("lets nothing stay once the key is closed", () => {
    const display: KeyDisplay = new KeyDisplay();
    display.show();
    display.closed();

    expect(display.mustStay(false)).toBe(false);
  });

  it("dismisses a shown key and reports it unconfirmed once", () => {
    const display: KeyDisplay = new KeyDisplay();
    display.show();

    const dismissed: boolean = display.dismiss();

    expect([dismissed, display.mustStay(false)]).toEqual([true, false]);
    expect([display.takeUnconfirmed(), display.takeUnconfirmed()]).toEqual([true, false]);
  });

  it("tells a confirmed close from one a lock forced", () => {
    const confirmed: KeyDisplay = new KeyDisplay();
    confirmed.show();
    const locked: KeyDisplay = new KeyDisplay();
    locked.show();
    locked.dismiss();

    expect([confirmed.closed(), locked.closed()]).toEqual([true, false]);
  });

  it("dismisses nothing when no key is shown", () => {
    const display: KeyDisplay = new KeyDisplay();

    expect([display.dismiss(), display.takeUnconfirmed()]).toEqual([false, false]);
  });

  it("reports a confirmed key as confirmed", () => {
    const display: KeyDisplay = new KeyDisplay();
    display.show();
    display.closed();

    expect([display.dismiss(), display.takeUnconfirmed()]).toEqual([false, false]);
  });
});

describe("staleBackupMessage", () => {
  it("names the copy to delete by hand", () => {
    const message: string = staleBackupMessage("C:\\Vault\\vault.json.bak");

    expect(message).toBe(
      "Fortress couldn't update vault.json.bak. It still opens with your old password or recovery key. Delete it by hand: C:\\Vault\\vault.json.bak.",
    );
  });
});

describe("sheetDate", () => {
  it("writes the day in words, as a printed sheet reads", () => {
    expect(sheetDate(new Date(2026, 11, 23))).toBe("December 23, 2026");
  });
});
