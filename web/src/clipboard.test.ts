import { describe, expect, it } from "vitest";

import { ApiError } from "./api.js";
import { type CopySteps, copyOut } from "./clipboard.js";

/** Steps that record what ran; `allowed` false makes the server refuse. */
interface Recorded {
  readonly steps: CopySteps;
  readonly ran: string[];
}

function recorded(confirmed: boolean, allowed: boolean): Recorded {
  const ran: string[] = [];
  const steps: CopySteps = {
    confirm: async (): Promise<boolean> => {
      ran.push("confirm");
      return Promise.resolve(confirmed);
    },
    allow: async (): Promise<void> => {
      ran.push("allow");
      if (!allowed) throw new ApiError(403, "Confirm it is you first.", "reauth");
      return Promise.resolve();
    },
    write: async (text: string): Promise<void> => {
      ran.push(`write ${text}`);
      return Promise.resolve();
    },
  };
  return { steps, ran };
}

describe("copyOut", () => {
  it.each<[string, string, boolean, string[]]>([
    ["the text once confirmed and allowed", "secret", true, ["confirm", "allow", "write secret"]],
    ["nothing when the user cancels", "secret", false, ["confirm"]],
    ["nothing when nothing is selected", "", true, []],
  ])("copies %s", async (_: string, text: string, confirmed: boolean, expected: string[]) => {
    const { steps, ran }: Recorded = recorded(confirmed, true);
    await copyOut(text, steps);
    expect(ran).toEqual(expected);
  });

  it("writes nothing when the server refuses", async () => {
    const { steps, ran }: Recorded = recorded(true, false);
    await expect(copyOut("secret", steps)).rejects.toThrow("Confirm it is you first.");
    expect(ran).toEqual(["confirm", "allow"]);
  });
});
