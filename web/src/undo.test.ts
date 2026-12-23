import { describe, expect, it } from "vitest";

import { UndoSlot } from "./undo.js";

/** A slot on a clock the test sets by hand. */
function slotAt(): { readonly slot: UndoSlot<string>; readonly clock: { now: number } } {
  const clock: { now: number } = { now: 1000 };
  return { slot: new UndoSlot<string>(() => clock.now), clock };
}

describe("UndoSlot", () => {
  it("gives back what it holds while it is valid", () => {
    const { slot, clock }: { readonly slot: UndoSlot<string>; readonly clock: { now: number } } =
      slotAt();
    slot.offer("put back", 500);
    clock.now = 1499;

    expect(slot.take()).toBe("put back");
  });

  it("gives nothing once its lifetime is over", () => {
    const { slot, clock }: { readonly slot: UndoSlot<string>; readonly clock: { now: number } } =
      slotAt();
    slot.offer("put back", 500);
    clock.now = 1500;

    expect(slot.take()).toBeNull();
  });

  it("gives a value only once", () => {
    const { slot }: { readonly slot: UndoSlot<string>; readonly clock: { now: number } } = slotAt();
    slot.offer("put back", 500);
    slot.take();

    expect(slot.take()).toBeNull();
  });

  it("keeps only the last action", () => {
    const { slot }: { readonly slot: UndoSlot<string>; readonly clock: { now: number } } = slotAt();
    slot.offer("put back", 500);
    slot.offer("move back", 500);

    expect(slot.take()).toBe("move back");
  });

  it("gives nothing when empty", () => {
    const { slot }: { readonly slot: UndoSlot<string>; readonly clock: { now: number } } = slotAt();

    expect(slot.take()).toBeNull();
  });

  it("clears to whatever it held, even expired, and is empty after", () => {
    const { slot, clock }: { readonly slot: UndoSlot<string>; readonly clock: { now: number } } =
      slotAt();
    slot.offer("put back", 500);
    clock.now = 9000;

    expect([slot.clear(), slot.clear()]).toEqual(["put back", null]);
  });
});
