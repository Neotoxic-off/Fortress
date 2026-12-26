import { describe, expect, it } from "vitest";
import {
  changedFields,
  countLogins,
  describeLoginImport,
  describeSkipped,
  listLogins,
  type Login,
  loginAdvice,
  spacedCode,
} from "./logins.js";
import { parseLoginCode, parseLogins } from "./schema.js";

function login(change: Partial<Login>): Login {
  return {
    id: "1",
    title: "Mail",
    username: "me",
    website: "https://mail.example",
    holds: ["title", "username", "password"],
    passwordAt: 1,
    weak: false,
    reused: false,
    ...change,
  };
}

const MAIL: Login = login({});
const BANK: Login = login({ id: "2", title: "Bank", website: "", weak: true });
const SHOP: Login = login({ id: "3", title: "shop", holds: ["title", "otp"], reused: true });
const ALL: readonly Login[] = [SHOP, MAIL, BANK];

describe("listLogins", () => {
  it("sorts by name whatever the case", () => {
    expect(listLogins(ALL, "all", "")).toEqual([BANK, MAIL, SHOP]);
  });

  it("wants every word, in any field", () => {
    expect(listLogins(ALL, "all", " EXAMPLE mail ")).toEqual([MAIL, SHOP]);
    expect(listLogins(ALL, "all", "bank example")).toEqual([]);
  });

  it("filters", () => {
    expect(listLogins(ALL, "weak", "")).toEqual([BANK]);
    expect(listLogins(ALL, "codes", "")).toEqual([SHOP]);
    expect(countLogins(ALL, "reused")).toBe(1);
  });
});

describe("loginAdvice", () => {
  it("says nothing of a good password", () => {
    expect(loginAdvice(MAIL)).toBe("");
  });

  it("names each problem", () => {
    expect(loginAdvice(BANK)).toContain("easy to guess");
    expect(loginAdvice(SHOP)).toContain("same password");
    expect(loginAdvice(login({ weak: true, reused: true }))).toContain("used elsewhere");
  });
});

describe("changedFields", () => {
  it("leaves out what did not change and what stayed empty", () => {
    const before: { title: string; notes: string } = { title: "Mail", notes: "old" };
    expect(changedFields(before, { title: "Mail", notes: "", password: "" })).toEqual({
      notes: "",
    });
  });

  it("keeps a new secret", () => {
    expect(changedFields({}, { title: "Mail", password: "x" })).toEqual({
      title: "Mail",
      password: "x",
    });
  });
});

describe("texts", () => {
  it("splits a code in two", () => {
    expect(spacedCode("123456")).toBe("123 456");
    expect(spacedCode("1234567")).toBe("1234 567");
  });

  it("tells what an import added", () => {
    expect(describeLoginImport({ found: 3, added: 3, skipped: 0 })).toBe("Added 3 of 3 logins.");
    expect(describeLoginImport({ found: 3, added: 1, skipped: 0 })).toContain("already here");
  });
});

describe("the answers of the server", () => {
  it("are read", () => {
    expect(parseLogins([MAIL])).toEqual([MAIL]);
  });

  it("are refused when a field is unknown or missing", () => {
    expect(() => parseLogins([{ ...MAIL, holds: ["pin"] }])).toThrow("unknown field");
    expect(() => parseLogins([{ ...MAIL, weak: undefined }])).toThrow("weak");
    expect(() => parseLoginCode({ code: "1", remaining: "2", period: 30 })).toThrow("remaining");
  });
});

describe("describeSkipped", () => {
  it.each([
    [0, ""],
    [1, "1 entry was not imported"],
    [3, "3 entries were not imported"],
  ])("%i left out says %j", (skipped: number, start: string) => {
    const said: string = describeSkipped({ found: 5, added: 5, skipped });
    expect(said.startsWith(start)).toBe(true);
    expect(said === "").toBe(skipped === 0);
  });
});
