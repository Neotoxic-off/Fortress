import { describe, expect, it, vi } from "vitest";

import {
  handoffDetail,
  HandoffPrompt,
  handoffQuestion,
  type HandoffSources,
  leftOutMessage,
  saveToggle,
  type Toggle,
} from "./explorer.js";
import type { HandoffOffer, ImportFailure } from "./schema.js";

const VAULT: ImportFailure = { path: "C:\\Docs\\Vault", reason: "It is the vault." };
const GONE: ImportFailure = { path: "C:\\gone.txt", reason: "It is gone." };

function offer(id: string, paths: readonly string[] = ["C:\\a.txt"]): HandoffOffer {
  return { id, paths, refused: [] };
}

/** Sources that offer `offers` in turn and record what the prompt does with them. */
function sources(
  offers: readonly HandoffOffer[],
  answer: () => Promise<boolean | null>,
): { readonly sources: HandoffSources; readonly log: string[] } {
  const waiting = [...offers];
  const log: string[] = [];
  return {
    log,
    sources: {
      fetchNext: () => Promise.resolve(waiting.shift() ?? null),
      ask: (asked: HandoffOffer): Promise<boolean | null> => {
        log.push(`ask ${asked.id}`);
        return answer();
      },
      accept: (accepted: HandoffOffer): Promise<void> => {
        log.push(`accept ${accepted.id}`);
        return Promise.resolve();
      },
      decline: (id: string): Promise<void> => {
        log.push(`decline ${id}`);
        return Promise.resolve();
      },
      refuse: (message: string): void => {
        log.push(message);
      },
    },
  };
}

describe("handoff wording", () => {
  it.each<[readonly string[], string, string]>([
    [["a"], "Add 1 item to Unsorted?", "Its original is erased once encrypted."],
    [["a", "b", "c"], "Add 3 items to Unsorted?", "Their originals are erased once encrypted."],
  ])("asks about %j", (paths: readonly string[], question: string, detail: string) => {
    expect(handoffQuestion(offer("1", paths))).toBe(question);
    expect(handoffDetail(offer("1", paths))).toBe(detail);
  });

  it("adds what is left out to the detail", () => {
    expect(handoffDetail({ ...offer("1"), refused: [VAULT] })).toBe(
      "Its original is erased once encrypted. “Vault” can’t be added. It is the vault.",
    );
  });

  it.each<[string, readonly ImportFailure[], string]>([
    ["nothing", [], ""],
    ["one item", [VAULT], "“Vault” can’t be added. It is the vault."],
    ["several items", [VAULT, GONE], "2 items can’t be added, such as “Vault”. It is the vault."],
  ])("tells %s left out", (_: string, refused: readonly ImportFailure[], expected: string) => {
    expect(leftOutMessage(refused)).toBe(expected);
  });
});

describe("HandoffPrompt", () => {
  it.each<[string, boolean, readonly string[]]>([
    ["accepts", true, ["ask 1", "accept 1", "ask 2", "accept 2"]],
    ["declines", false, ["ask 1", "decline 1", "ask 2", "decline 2"]],
  ])(
    "%s each waiting batch in turn",
    async (_: string, answer: boolean, expected: readonly string[]) => {
      const { sources: from, log } = sources([offer("1"), offer("2")], () =>
        Promise.resolve(answer),
      );
      await new HandoffPrompt(from).open();
      expect(log).toEqual(expected);
    },
  );

  it("asks nothing before the vault is on screen", async () => {
    const { sources: from, log } = sources([offer("1")], () => Promise.resolve(true));
    await new HandoffPrompt(from).ask();
    expect(log).toEqual([]);
  });

  it("stops without an answer when the vault locks during the question", async () => {
    const { sources: from, log } = sources([offer("1"), offer("2")], () => {
      prompt.close();
      return Promise.resolve(null);
    });
    const prompt = new HandoffPrompt(from);
    await prompt.open();
    expect(log).toEqual(["ask 1"]);
  });

  it("shows no question when the vault locks while the batch is being fetched", async () => {
    const { sources: from, log } = sources([offer("1")], () => Promise.resolve(true));
    const prompt = new HandoffPrompt(from);
    const opened = prompt.open();
    prompt.close();
    await opened;
    expect(log).toEqual([]);
  });

  it("looks again when a batch arrives while it is finishing", async () => {
    const { sources: from, log } = sources([], () => Promise.resolve(true));
    const fetchNext = vi
      .fn<HandoffSources["fetchNext"]>()
      .mockResolvedValue(null)
      .mockResolvedValueOnce(null)
      .mockResolvedValueOnce(offer("late"));
    const prompt = new HandoffPrompt({ ...from, fetchNext });
    const opened = prompt.open();
    await prompt.ask();
    await opened;
    expect(log).toEqual(["ask late", "accept late"]);
  });

  it("only reports a batch that holds nothing to add", async () => {
    const refused = { ...offer("1", []), refused: [VAULT] };
    const { sources: from, log } = sources([refused], () => Promise.resolve(true));
    await new HandoffPrompt(from).open();
    expect(log).toEqual(["“Vault” can’t be added. It is the vault."]);
  });
});

describe("saveToggle", () => {
  it("is disabled while saving, then shows what was saved", async () => {
    const toggle: Toggle = { checked: true, disabled: false };
    const saving = saveToggle(toggle, (enabled: boolean) => Promise.resolve(enabled));
    expect(toggle.disabled).toBe(true);
    await saving;
    expect(toggle).toEqual({ checked: true, disabled: false });
  });

  it("goes back when the save fails", async () => {
    const toggle: Toggle = { checked: true, disabled: false };
    const refused = (): Promise<boolean> => Promise.reject(new Error("no registry"));
    await expect(saveToggle(toggle, refused)).rejects.toThrow("no registry");
    expect(toggle).toEqual({ checked: false, disabled: false });
  });
});
