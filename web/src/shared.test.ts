import { describe, expect, it } from "vitest";

import type { PairingView } from "./devices.js";
import type { PairingState, Person, Role, SharedFolder } from "./schema.js";
import {
  folderNote,
  invitationView,
  offeredRoles,
  type OpenFolder,
  openFolder,
  type Permissions,
  permissionsIn,
  personDetail,
  personName,
  writableFolders,
} from "./shared.js";
import type { Space } from "./space.js";

function open(id: string, role: Role | null, filesLeft: number = 0): OpenFolder {
  return { id, name: id, state: "open", role, arrivals: 0, filesLeft };
}

function person(overrides: Partial<Person>): Person {
  return { id: "p", name: "Ana", role: "editor", isMe: false, isFounder: false, ...overrides };
}

const missing: SharedFolder = { id: "gone", name: "Gone", state: "missing" };
const folders: readonly SharedFolder[] = [
  open("mine", "owner"),
  open("ours", "editor"),
  open("theirs", "viewer"),
  open("left", null),
  missing,
];

describe("permissionsIn", () => {
  it.each<[string, Space, Permissions]>([
    ["everything in the vault", null, { edit: true, purge: true }],
    ["everything to an owner", "mine", { edit: true, purge: true }],
    ["changes but no final deletion to an editor", "ours", { edit: true, purge: false }],
    ["nothing to a viewer", "theirs", { edit: false, purge: false }],
    ["nothing to someone removed", "left", { edit: false, purge: false }],
    ["nothing in a folder that is not open", "gone", { edit: false, purge: false }],
  ])("allows %s", (_case: string, space: Space, expected: Permissions) => {
    expect(permissionsIn(space, folders)).toEqual(expected);
  });
});

describe("openFolder", () => {
  it.each<[Space, string | undefined]>([
    ["mine", "mine"],
    ["gone", undefined],
    [null, undefined],
  ])("finds %s", (space: Space, expected: string | undefined) => {
    expect(openFolder(folders, space)?.id).toBe(expected);
  });
});

describe("writableFolders", () => {
  it("lists only those the user may change", () => {
    expect(writableFolders(folders).map((folder: OpenFolder) => folder.id)).toEqual([
      "mine",
      "ours",
    ]);
  });
});

describe("folderNote", () => {
  it.each<[string, OpenFolder, string]>([
    ["nothing to an editor", open("a", "editor"), ""],
    ["a viewer can only look", open("a", "viewer"), "View only"],
    ["files are on their way", open("a", "viewer", 2), "View only · 2 files still to arrive"],
    ["someone was removed", open("a", null), "You were removed, so nothing new arrives"],
  ])("says %s", (_case: string, folder: OpenFolder, expected: string) => {
    expect(folderNote(folder)).toBe(expected);
  });
});

describe("offeredRoles", () => {
  const founder: Person = person({ id: "f", role: "owner", isMe: true, isFounder: true });
  const owner: Person = person({ id: "o", role: "owner", isMe: true });
  const editor: Person = person({ id: "e", isMe: true });
  it.each<[string, Person, Person, readonly Role[]]>([
    ["the founder names owners", founder, person({}), ["viewer", "editor", "owner"]],
    [
      "the founder changes owners",
      founder,
      person({ role: "owner" }),
      ["viewer", "editor", "owner"],
    ],
    ["another owner names none", owner, person({}), ["viewer", "editor"]],
    ["another owner leaves owners alone", owner, person({ role: "owner" }), []],
    ["nobody changes the founder", owner, person({ role: "owner", isFounder: true }), []],
    ["an editor changes nobody", editor, person({}), []],
    ["nobody changes themselves", founder, founder, []],
    ["someone removed stays so", founder, person({ role: null }), []],
  ])("%s", (_case: string, me: Person, other: Person, expected: readonly Role[]) => {
    expect(offeredRoles(me, other)).toEqual(expected);
  });
});

describe("a person's row", () => {
  it("names someone who never synced", () => {
    expect(personName(person({ name: null }))).toBe("Not here yet");
  });

  it("tells the user and the founder apart", () => {
    expect(personDetail(person({ isMe: true, isFounder: true }))).toBe("You · Made this folder");
  });
});

describe("invitationView", () => {
  it.each<[PairingState, PairingView["step"], string | null]>([
    [{ state: "waiting", secondsLeft: 60 }, "waiting", "Trip"],
    [{ state: "asking", name: "Ana" }, "asking", "Ana"],
    [{ state: "sending" }, "sending", null],
    [{ state: "added", name: "Ana" }, "added", "Ana"],
    [{ state: "declined" }, "failed", null],
    [{ state: "idle" }, "failed", null],
  ])("shows a step for %o", (pairing: PairingState, step: string, name: string | null) => {
    const view: PairingView = invitationView(pairing, "Trip");
    expect([view.step, view.name]).toEqual([step, name]);
  });

  it("tells why it failed", () => {
    expect(invitationView({ state: "failed", reason: "Wrong code." }, "Trip").message).toBe(
      "Wrong code.",
    );
  });
});
