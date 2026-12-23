import { describe, expect, it, type Mock, vi } from "vitest";

import {
  afterFirstImportNote,
  handoffDetail,
  HandoffPrompt,
  handoffQuestion,
  handoffRow,
  type HandoffSources,
  leftOutMessage,
  saveToggle,
  type Toggle,
  visibleText,
} from "./explorer.js";
import type { HandoffItem, HandoffOffer, ImportFailure } from "./schema.js";

const VAULT: ImportFailure = { path: "C:\\Docs\\Vault", reason: "It is the vault." };
const GONE: ImportFailure = { path: "C:\\gone.txt", reason: "It is gone." };

const FILE: HandoffItem = { path: "C:\\a.txt", sentAs: null, folder: false };
const FOLDER: HandoffItem = { path: "C:\\Trip", sentAs: null, folder: true };

function offer(id: string, items: readonly HandoffItem[] = [FILE]): HandoffOffer {
  return { id, items, refused: [] };
}

/** Sources that offer `offers` in turn and record what the prompt does with them. */
function sources(
  offers: readonly HandoffOffer[],
  answer: () => Promise<boolean | null>,
): { readonly sources: HandoffSources; readonly log: string[] } {
  const waiting: HandoffOffer[] = [...offers];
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
  it.each<[string, readonly HandoffItem[], string, string]>([
    ["one file", [FILE], "Add 1 item to Unsorted?", "Its original is erased once encrypted."],
    [
      "files",
      [FILE, FILE],
      "Add 2 items to Unsorted?",
      "Their originals are erased once encrypted.",
    ],
    [
      "one folder",
      [FOLDER],
      "Add 1 folder to Unsorted?",
      "The folder is added with everything inside. Their originals are erased once encrypted.",
    ],
    [
      "files and folders",
      [FILE, FOLDER, FOLDER],
      "Add 3 items to Unsorted?",
      "Folders are added with everything inside. Their originals are erased once encrypted.",
    ],
  ])(
    "asks about %s",
    (_: string, items: readonly HandoffItem[], question: string, detail: string) => {
      expect(handoffQuestion(offer("1", items))).toBe(question);
      expect(handoffDetail(offer("1", items))).toBe(detail);
    },
  );

  it("adds what is left out to the detail", () => {
    expect(handoffDetail({ ...offer("1"), refused: [VAULT] })).toBe(
      "Its original is erased once encrypted. “\u2068Vault\u2069” can’t be added. It is the vault.",
    );
  });

  it.each<[string, readonly ImportFailure[], string]>([
    ["nothing", [], ""],
    ["one item", [VAULT], "“\u2068Vault\u2069” can’t be added. It is the vault."],
    [
      "several items",
      [VAULT, GONE],
      "2 items can’t be added, such as “\u2068Vault\u2069”. It is the vault.",
    ],
  ])("tells %s left out", (_: string, refused: readonly ImportFailure[], expected: string) => {
    expect(leftOutMessage(refused)).toBe(expected);
  });
});

describe("handoffRow", () => {
  it.each<[string, HandoffItem, ReturnType<typeof handoffRow>]>([
    ["a file", FILE, { name: "a.txt", path: "C:\\a.txt", note: "", sentAs: "" }],
    [
      "a folder",
      FOLDER,
      { name: "Trip", path: "C:\\Trip", note: "Folder, with everything inside", sentAs: "" },
    ],
    [
      "an item reached through a link",
      { ...FILE, sentAs: "C:\\link\\a.txt" },
      { name: "a.txt", path: "C:\\a.txt", note: "", sentAs: "C:\\link\\a.txt" },
    ],
    [
      "a disguised program",
      { ...FILE, path: "C:\\photo\u202Egpj.exe" },
      {
        name: "photo[U+202E]gpj.exe",
        path: "C:\\photo[U+202E]gpj.exe",
        note: "",
        sentAs: "",
      },
    ],
  ])("describes %s", (_: string, item: HandoffItem, expected: ReturnType<typeof handoffRow>) => {
    expect(handoffRow(item)).toEqual(expected);
  });
});

describe("visibleText", () => {
  it.each<[string, string]>([
    ["it's été 日本 (50%).txt", "it's été 日本 (50%).txt"],
    ["a\nb\u0085", "a[U+000A]b[U+0085]"],
    ["\u200F\u2066x\u2069", "[U+200F][U+2066]x[U+2069]"],
  ])("writes %j as %j", (text: string, expected: string) => {
    expect(visibleText(text)).toBe(expected);
  });
});

describe("HandoffPrompt", () => {
  it.each<[string, boolean, readonly string[]]>([
    ["accepts", true, ["ask 1", "accept 1", "ask 2", "accept 2"]],
    ["declines", false, ["ask 1", "decline 1", "ask 2", "decline 2"]],
  ])(
    "%s each waiting batch in turn",
    async (_: string, answer: boolean, expected: readonly string[]) => {
      const { sources: from, log }: { readonly sources: HandoffSources; readonly log: string[] } =
        sources([offer("1"), offer("2")], () => Promise.resolve(answer));
      await new HandoffPrompt(from).open();
      expect(log).toEqual(expected);
    },
  );

  it("asks nothing before the vault is on screen", async () => {
    const { sources: from, log }: { readonly sources: HandoffSources; readonly log: string[] } =
      sources([offer("1")], () => Promise.resolve(true));
    await new HandoffPrompt(from).ask();
    expect(log).toEqual([]);
  });

  it("stops without an answer when the vault locks during the question", async () => {
    const { sources: from, log }: { readonly sources: HandoffSources; readonly log: string[] } =
      sources([offer("1"), offer("2")], () => {
        prompt.close();
        return Promise.resolve(null);
      });
    const prompt: HandoffPrompt = new HandoffPrompt(from);
    await prompt.open();
    expect(log).toEqual(["ask 1"]);
  });

  it("shows no question when the vault locks while the batch is being fetched", async () => {
    const { sources: from, log }: { readonly sources: HandoffSources; readonly log: string[] } =
      sources([offer("1")], () => Promise.resolve(true));
    const prompt: HandoffPrompt = new HandoffPrompt(from);
    const opened: Promise<void> = prompt.open();
    prompt.close();
    await opened;
    expect(log).toEqual([]);
  });

  it("looks again when a batch arrives while it is finishing", async () => {
    const { sources: from, log }: { readonly sources: HandoffSources; readonly log: string[] } =
      sources([], () => Promise.resolve(true));
    const fetchNext: Mock<() => Promise<HandoffOffer | null>> = vi
      .fn<HandoffSources["fetchNext"]>()
      .mockResolvedValue(null)
      .mockResolvedValueOnce(null)
      .mockResolvedValueOnce(offer("late"));
    const prompt: HandoffPrompt = new HandoffPrompt({ ...from, fetchNext });
    const opened: Promise<void> = prompt.open();
    await prompt.ask();
    await opened;
    expect(log).toEqual(["ask late", "accept late"]);
  });

  it("reports a batch that holds nothing to add, then drops it", async () => {
    const refused: { refused: ImportFailure[]; id: string; items: readonly HandoffItem[] } = {
      ...offer("1", []),
      refused: [VAULT],
    };
    const { sources: from, log }: { readonly sources: HandoffSources; readonly log: string[] } =
      sources([refused], () => Promise.resolve(true));
    await new HandoffPrompt(from).open();
    expect(log).toEqual(["“\u2068Vault\u2069” can’t be added. It is the vault.", "decline 1"]);
  });
});

describe("saveToggle", () => {
  it("is disabled while saving, then shows what was saved", async () => {
    const toggle: Toggle = { checked: true, disabled: false };
    const saving: Promise<void> = saveToggle(toggle, (enabled: boolean) =>
      Promise.resolve(enabled),
    );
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

describe("afterFirstImportNote", () => {
  it("asks about the batch once the first-import sheet is agreed to", async () => {
    const ask: Mock<(offer: HandoffOffer) => Promise<boolean | null>> = vi.fn(() =>
      Promise.resolve(true),
    );
    const answer: boolean | null = await afterFirstImportNote(
      () => Promise.resolve(true),
      ask,
    )(offer("a"));
    expect(answer).toBe(true);
    expect(ask).toHaveBeenCalledWith(offer("a"));
  });

  it("leaves the batch waiting without asking when the sheet is cancelled", async () => {
    const ask: Mock<(offer: HandoffOffer) => Promise<boolean | null>> = vi.fn(() =>
      Promise.resolve(true),
    );
    const answer: boolean | null = await afterFirstImportNote(
      () => Promise.resolve(false),
      ask,
    )(offer("a"));
    expect(answer).toBeNull();
    expect(ask).not.toHaveBeenCalled();
  });
});
