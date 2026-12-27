import { describe, expect, it, vi } from "vitest";

import type { SyncStatus } from "./schema.js";
import { SyncWatch } from "./syncwatch.js";

function status(arrivals: number): SyncStatus {
  return {
    on: true,
    syncing: false,
    arrivals,
    filesLeft: 0,
    receiving: { active: false, filesLeft: 0, bytesTotal: 0, bytesLeft: 0 },
    sending: { active: false, filesLeft: 0, bytesTotal: 0, bytesLeft: 0 },
    lastSyncs: [],
    pairing: { state: "idle" },
  };
}

interface Bench {
  readonly watch: SyncWatch;
  readonly tick: () => Promise<void>;
  readonly reloads: () => number;
  readonly errors: unknown[];
}

function bench(answers: (SyncStatus | Error)[], mayReload: () => boolean = () => true): Bench {
  let run: () => void = (): void => undefined;
  let reloads: number = 0;
  const errors: unknown[] = [];
  const watch: SyncWatch = new SyncWatch({
    fetch: (): Promise<SyncStatus> => {
      const next: SyncStatus | Error = answers.shift() ?? status(0);
      return next instanceof Error ? Promise.reject(next) : Promise.resolve(next);
    },
    onStatus: vi.fn<(shown: SyncStatus) => void>(),
    onArrival: (): Promise<void> => {
      reloads += 1;
      return Promise.resolve();
    },
    mayReload,
    onError: (error: unknown): void => {
      errors.push(error);
    },
    repeat: (tick: () => void): (() => void) => {
      run = tick;
      return (): void => {
        run = (): void => undefined;
      };
    },
  });
  const tick = async (): Promise<void> => {
    run();
    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, 0);
    });
  };
  return { watch, tick, reloads: (): number => reloads, errors };
}

describe("SyncWatch", () => {
  it("lists the vault again only when something arrived", async () => {
    const { watch, tick, reloads }: Bench = bench([status(0), status(2), status(2), status(3)]);
    watch.start();
    const seen: number[] = [];
    for (let round: number = 0; round < 4; round += 1) {
      await tick();
      seen.push(reloads());
    }
    expect(seen).toEqual([0, 1, 1, 2]);
  });

  it("waits while the user is typing, then catches up", async () => {
    let typing: boolean = true;
    const { watch, tick, reloads }: Bench = bench([status(1), status(1)], () => !typing);
    watch.start();
    await tick();
    const during: number = reloads();
    typing = false;
    await tick();
    expect([during, reloads()]).toEqual([0, 1]);
  });

  it("goes on after a failed request", async () => {
    const { watch, tick, reloads, errors }: Bench = bench([new Error("offline"), status(1)]);
    watch.start();
    await tick();
    await tick();
    expect([errors.length, reloads()]).toEqual([1, 1]);
  });

  it("does nothing once stopped", async () => {
    const { watch, tick, reloads }: Bench = bench([status(1)]);
    watch.start();
    watch.stop();
    await tick();
    expect(reloads()).toBe(0);
  });
});
