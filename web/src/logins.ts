import type { NodeId } from "./model.js";

/** The parts of a login the server knows (core/src/vault/logins.rs). */
export type LoginField = "title" | "username" | "password" | "website" | "notes" | "otp";
export const LOGIN_FIELDS: readonly LoginField[] = [
  "title",
  "username",
  "password",
  "website",
  "notes",
  "otp",
];

/** What may be copied: the code, never the secret it is made from. */
export type CopiedField = "username" | "password" | "website" | "notes" | "code";

/** A login as the list shows it: nothing secret. */
export interface Login {
  readonly id: NodeId;
  readonly title: string;
  readonly username: string;
  readonly website: string;
  /** The fields that have a value. */
  readonly holds: readonly LoginField[];
  /** When the password was set, in milliseconds since 1970. */
  readonly passwordAt: number | null;
  readonly weak: boolean;
  readonly reused: boolean;
}

export type LoginChange = Partial<Readonly<Record<LoginField, string>>>;

export interface PastPassword {
  readonly at: number;
  readonly password: string;
}

export interface OneTimeCode {
  readonly code: string;
  /** Seconds the code still holds, out of `period`. */
  readonly remaining: number;
  readonly period: number;
}

export interface LoginImport {
  readonly found: number;
  readonly added: number;
  /** Entries that are no login, such as cards. */
  readonly skipped: number;
}

export interface PasswordRecipe {
  readonly length: number;
  readonly digits: boolean;
  readonly symbols: boolean;
}

export const LOGIN_FILTERS: readonly ["all", "codes", "weak", "reused"] = [
  "all",
  "codes",
  "weak",
  "reused",
];
export type LoginFilter = (typeof LOGIN_FILTERS)[number];

const FILTERS: Readonly<Record<LoginFilter, (login: Login) => boolean>> = {
  all: (): boolean => true,
  codes: (login: Login): boolean => login.holds.includes("otp"),
  weak: (login: Login): boolean => login.weak,
  reused: (login: Login): boolean => login.reused,
};

/** The logins that pass the filter and hold every word of the search, by name. */
export function listLogins(logins: readonly Login[], filter: LoginFilter, query: string): Login[] {
  const words: string[] = query.toLowerCase().split(/\s+/u).filter(Boolean);
  return logins
    .filter((login: Login) => {
      const text: string = `${login.title} ${login.username} ${login.website}`.toLowerCase();
      return FILTERS[filter](login) && words.every((word: string) => text.includes(word));
    })
    .sort(
      (left: Login, right: Login) =>
        left.title.localeCompare(right.title) || left.username.localeCompare(right.username),
    );
}

export function countLogins(logins: readonly Login[], filter: LoginFilter): number {
  return logins.filter(FILTERS[filter]).length;
}

/** What is wrong with the password of a login; empty when nothing is. */
export function loginAdvice(login: Login): string {
  if (login.weak && login.reused) {
    return "This password is easy to guess and used elsewhere. Change it on the website.";
  }
  if (login.weak) return "This password is easy to guess. Change it on the website.";
  if (login.reused) return "Another login has the same password. Change it on the website.";
  return "";
}

/** A code in two halves, easier to read and type: "123 456". */
export function spacedCode(code: string): string {
  const half: number = Math.ceil(code.length / 2);
  return `${code.slice(0, half)} ${code.slice(half)}`;
}

/** Only the fields the user changed; those left as they were are not sent. */
export function changedFields(before: LoginChange, after: LoginChange): LoginChange {
  const changed: [LoginField, string][] = LOGIN_FIELDS.flatMap(
    (field: LoginField): [LoginField, string][] => {
      const value: string | undefined = after[field];
      return value === undefined || value === (before[field] ?? "") ? [] : [[field, value]];
    },
  );
  return Object.fromEntries(changed);
}

export function describeLoginImport(imported: LoginImport): string {
  const known: number = imported.found - imported.added;
  const added: string = `Added ${String(imported.added)} of ${String(imported.found)} logins.`;
  return known === 0 ? added : `${added} The others were already here.`;
}

/** What erasing the export would lose; empty when every entry is in the vault. */
export function describeSkipped({ skipped }: LoginImport): string {
  if (skipped === 0) return "";
  const entries: string = skipped === 1 ? "1 entry was" : `${String(skipped)} entries were`;
  return `${entries} not imported, such as a card or one without a name: this file is the only copy.`;
}
