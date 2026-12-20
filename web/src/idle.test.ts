import { describe, expect, it, vi } from "vitest";

import { IDLE_LIMIT_MILLISECONDS, IdleLock, shouldLock } from "./idle.js";

const LAST_ACTIVITY = 1_800_000_000_000;
const HOUR = 60 * 60 * 1000;

describe("shouldLock", () => {
  it.each<[string, number, boolean, boolean, boolean]>([
    ["right after activity", 0, false, false, false],
    ["just under the limit", IDLE_LIMIT_MILLISECONDS - 1, false, false, false],
    ["exactly at the limit", IDLE_LIMIT_MILLISECONDS, false, false, true],
    ["just past the limit", IDLE_LIMIT_MILLISECONDS + 1, false, false, true],
    ["after a night asleep", 8 * HOUR, false, false, true],
    ["past the limit while media plays", IDLE_LIMIT_MILLISECONDS, true, false, false],
    ["past the limit while an import runs", IDLE_LIMIT_MILLISECONDS, false, true, false],
  ])(
    "%s",
    (
      _case: string,
      elapsed: number,
      mediaPlaying: boolean,
      importRunning: boolean,
      expected: boolean,
    ) => {
      const check = {
        now: LAST_ACTIVITY + elapsed,
        lastActivity: LAST_ACTIVITY,
        mediaPlaying,
        importRunning,
      };
      expect(shouldLock(check)).toBe(expected);
    },
  );
});

/** What the fake window shows the lock; tests move the clock and fire the interval by hand. */
interface World {
  time: number;
  media: boolean;
  importing: boolean;
  tick: (() => void) | null;
  intervalsStarted: number;
  idleCalls: number;
  errors: unknown[];
}

function idleLock(onIdle: () => Promise<void>): { world: World; lock: IdleLock } {
  const world: World = {
    time: LAST_ACTIVITY,
    media: false,
    importing: false,
    tick: null,
    intervalsStarted: 0,
    idleCalls: 0,
    errors: [],
  };
  const lock = new IdleLock({
    onIdle: (): Promise<void> => {
      world.idleCalls += 1;
      return onIdle();
    },
    onError: (error: unknown): void => {
      world.errors.push(error);
    },
    importRunning: (): boolean => world.importing,
    mediaPlaying: (): boolean => world.media,
    now: (): number => world.time,
    repeat: (tick: () => void): (() => void) => {
      world.intervalsStarted += 1;
      world.tick = tick;
      return (): void => {
        world.tick = null;
      };
    },
  });
  return { world, lock };
}

function fire(world: World): void {
  if (world.tick === null) throw new Error("the idle timer is not running");
  world.tick();
}

const locks = (): Promise<void> => Promise.resolve();

describe("IdleLock", () => {
  it("start twice reuses one interval, and start after stop begins a new one", () => {
    const { world, lock } = idleLock(locks);
    lock.start();
    lock.start();
    lock.stop();
    const stoppedTick = world.tick;
    lock.start();
    expect([world.intervalsStarted, stoppedTick]).toEqual([2, null]);
  });

  it("activity after the limit, as on wake from sleep, locks at once", () => {
    const { world, lock } = idleLock(locks);
    lock.start();
    world.time += 8 * HOUR;
    lock.recordActivity();
    expect(world.idleCalls).toBe(1);
  });

  it.each<[string, Partial<World>]>([
    ["playing media", { media: true }],
    ["a running import", { importing: true }],
  ])(
    "%s counts as activity, so the limit starts over when it ends",
    (_case: string, busy: Partial<World>) => {
      const { world, lock } = idleLock(locks);
      lock.start();
      Object.assign(world, busy, { time: world.time + IDLE_LIMIT_MILLISECONDS });
      fire(world);
      Object.assign(world, {
        media: false,
        importing: false,
        time: world.time + IDLE_LIMIT_MILLISECONDS - 1,
      });
      fire(world);
      expect(world.idleCalls).toBe(0);
    },
  );

  it("onIdle fires once and stops the timer, even with activity afterwards", () => {
    const { world, lock } = idleLock(locks);
    lock.start();
    world.time += IDLE_LIMIT_MILLISECONDS;
    fire(world);
    lock.recordActivity();
    expect([world.idleCalls, world.tick]).toEqual([1, null]);
  });

  it("a failed onIdle restarts the timer and reports the error", async () => {
    const refused = new Error("Wait for the import to finish first.");
    const { world, lock } = idleLock(() => Promise.reject(refused));
    lock.start();
    world.time += IDLE_LIMIT_MILLISECONDS;
    fire(world);
    await vi.waitFor(() => {
      expect(world.errors).toEqual([refused]);
    });
    expect([world.intervalsStarted, world.tick === null]).toEqual([2, false]);
  });
});
