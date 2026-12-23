import { checkPassword, type PasswordCheck } from "./model.js";

/** Whether a shown recovery key may close, and whether locking hid one before it was confirmed. */
export class KeyDisplay {
  private shown: boolean = false;
  private unconfirmed: boolean = false;

  public show(): void {
    this.shown = true;
  }

  /** True while a shown key is not confirmed yet: closing it must not lose it. */
  public mustStay(confirmed: boolean): boolean {
    return this.shown && !confirmed;
  }

  /** Closes the display; true when the user confirmed the key, false when `dismiss` hid it first. */
  public closed(): boolean {
    const confirmed: boolean = this.shown;
    this.shown = false;
    return confirmed;
  }

  /** Hides a shown key for good, as locking does; false when none is shown. */
  public dismiss(): boolean {
    if (!this.shown) return false;
    this.shown = false;
    this.unconfirmed = true;
    return true;
  }

  /** True once after a key was dismissed before the user confirmed writing it down. */
  public takeUnconfirmed(): boolean {
    const unconfirmed: boolean = this.unconfirmed;
    this.unconfirmed = false;
    return unconfirmed;
  }
}

/** The date on a printed recovery key: "December 23, 2026". */
export function sheetDate(date: Date): string {
  return date.toLocaleDateString("en-US", { dateStyle: "long" });
}

/** What to do about a `vault.json.bak` that Fortress could neither update nor remove. */
export function staleBackupMessage(path: string): string {
  return `Fortress couldn't update vault.json.bak. It still opens with your old password or recovery key. Delete it by hand: ${path}.`;
}

/** Crockford base32, as core/src/recovery.rs writes the key. */
const ALPHABET: string = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const SUBSTITUTES: Readonly<Record<string, string>> = { O: "0", I: "1", L: "1" };
const SEPARATOR: RegExp = /^[\s-]$/u;
const GROUP: RegExp = /.{1,4}/gu;
export const RECOVERY_KEY_SYMBOLS: number = 52;

/** The key's symbols with case, spaces and dashes ignored, O read as 0 and I or L as 1; null when a character cannot be in a key. */
export function recoverySymbols(text: string): string | null {
  const symbols: string[] = Array.from(text)
    .filter((character: string) => !SEPARATOR.test(character))
    .map((character: string) => character.toUpperCase())
    .map((character: string) => SUBSTITUTES[character] ?? character);
  const valid: boolean = symbols.every(
    (symbol: string) => symbol.length === 1 && ALPHABET.includes(symbol),
  );
  return valid ? symbols.join("") : null;
}

/** Dash-separated groups of 4, the way Fortress shows a key. */
export function groupRecoveryKey(symbols: string): string {
  return (symbols.match(GROUP) ?? []).join("-");
}

function notReady(hint: string): PasswordCheck {
  return { ready: false, hint, strength: 0 };
}

/** Ready once every character of a recovery key is typed. */
export function checkRecoveryKey(key: string): PasswordCheck {
  const symbols: string | null = recoverySymbols(key);
  if (symbols === null) return notReady("A recovery key holds only letters and digits.");
  if (symbols.length !== RECOVERY_KEY_SYMBOLS) {
    const count: string = `${String(symbols.length)} of ${String(RECOVERY_KEY_SYMBOLS)}`;
    return notReady(`${count} recovery key characters.`);
  }
  return { ready: true, hint: "", strength: 0 };
}

/** The lock screen's reset form: a whole recovery key, then a new password typed twice. */
export function checkRecovery(
  key: string,
  password: string,
  confirmation: string,
  minimum: number,
): PasswordCheck {
  const typed: PasswordCheck = checkRecoveryKey(key);
  return typed.ready ? checkPassword(password, confirmation, minimum) : typed;
}

/** The Change Password form: the current password, then a new one typed twice. */
export function checkPasswordChange(
  current: string,
  password: string,
  confirmation: string,
  minimum: number,
): PasswordCheck {
  if (current === "") return notReady("Enter your current password.");
  return checkPassword(password, confirmation, minimum);
}
