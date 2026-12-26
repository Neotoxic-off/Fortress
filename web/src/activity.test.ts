import { describe, expect, it } from "vitest";

import { deedText } from "./activity.js";
import type { Deed } from "./schema.js";

function deed(overrides: Partial<Deed>): Deed {
  return {
    who: "Marc",
    isMe: false,
    action: "added",
    subject: "sunset.jpg",
    count: 1,
    at: 0,
    ...overrides,
  };
}

describe("deedText", () => {
  it.each<[string, Partial<Deed>]>([
    ["Marc added “sunset.jpg”", {}],
    ["You added “sunset.jpg” and 1 more item", { isMe: true, count: 2 }],
    ["Someone added 3 items", { who: null, subject: null, count: 3 }],
    ["Marc renamed an item to “sunset.jpg”", { action: "renamed" }],
    ["Marc renamed “sunset.jpg” and 2 more items", { action: "renamed", count: 3 }],
    ["Marc moved “sunset.jpg”", { action: "moved" }],
    ["Marc moved “sunset.jpg” to the Trash", { action: "trashed" }],
    ["Marc put back “sunset.jpg”", { action: "putBack" }],
    ["Marc deleted “sunset.jpg” for good", { action: "deleted" }],
    ["Marc let in Lina", { action: "letIn", subject: "Lina" }],
    ["Marc let in someone", { action: "letIn", subject: null }],
    ["Marc changed what Lina may do", { action: "changedRole", subject: "Lina" }],
    ["Marc removed Lina", { action: "removed", subject: "Lina" }],
    ["Marc named the folder “Trip”", { action: "namedFolder", subject: "Trip" }],
  ])("says %s", (expected: string, overrides: Partial<Deed>) => {
    expect(deedText(deed(overrides))).toBe(expected);
  });
});
