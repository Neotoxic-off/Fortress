import { describe, expect, it, vi } from "vitest";

import {
  CHECK_MILLISECONDS,
  CLOCK_JUMP_MILLISECONDS,
  HEARTBEAT_MILLISECONDS,
  IdleLock,
  shouldLock,
  type IdleCheck,
} from "./idle.js";

const LAST_ACTIVITY = 1_800_000_000_000;
const HOUR = 60 * 60 * 1000;
const LIMIT = 5 * 60 * 1000;
/** The latest a check may run after the previous one without counting as sleep. */
const LATEST_CHECK = CHECK_MILLISECONDS + CLOCK_JUMP_MILLISECONDS;

/** A visible page, checked on time, idle for `elapsed`. */
function idleFor(elapsed: number): IdleCheck {
  const now = LAST_ACTIVITY + elapsed;
  return {
    now,
    lastActivity: LAST_ACTIVITY,
    lastCheck: now - CHECK_MILLISECONDS,
    limit: LIMIT,
    mediaPlaying: false,
    importRunning: false,
    visible: true,
  };
}

/** A check that ran `late` after the previous one, a minute after the last activity. */
function checkedAfter(late: number, change: Partial<IdleCheck> = {}): IdleCheck {
  const now = LAST_ACTIVITY + 60_000;
  return { ...idleFor(60_000), lastCheck: now - late, ...change };
}

describe("shouldLock", () => {
  it.each<[string, IdleCheck, boolean]>([
    ["right after activity", idleFor(0), false],
    ["just under the limit", idleFor(LIMIT - 1), false],
    ["exactly at the limit", idleFor(LIMIT), true],
    ["just past the limit", idleFor(LIMIT + 1), true],
    ["after a night asleep", idleFor(8 * HOUR), true],
    ["past the limit while media plays", { ...idleFor(LIMIT), mediaPlaying: true }, false],
    ["past the limit while an import runs", { ...idleFor(LIMIT), importRunning: true }, false],
    ["at a one-minute limit", { ...idleFor(60_000), limit: 60_000 }, true],
    ["under a thirty-minute limit", { ...idleFor(29 * 60_000), limit: 30 * 60_000 }, false],
    ["a check exactly at the latest allowed", checkedAfter(LATEST_CHECK), false],
    ["a check later than that: the computer slept", checkedAfter(LATEST_CHECK + 1), true],
    ["a late check while media plays", checkedAfter(HOUR, { mediaPlaying: true }), true],
    ["a late check while an import runs", checkedAfter(HOUR, { importRunning: true }), false],
    ["a late check on a hidden, throttled page", checkedAfter(HOUR, { visible: false }), false],
  ])("%s", (_case: string, check: IdleCheck, expected: boolean) => {
    expect(shouldLock(check)).toBe(expected);
  });
});

/** What the fake window shows the lock; tests move the clock and fire the interval by hand. */
interface World {
  time: number;
  media: boolean;
  importing: boolean;
  visible: boolean;
  tick: (() => void) | null;
  intervalsStarted: number;
  idleCalls: number;
  heartbeats: number;
  errors: unknown[];
}

function idleLock(onIdle: () => Promise<void>): { world: World; lock: IdleLock } {
  const world: World = {
    time: LAST_ACTIVITY,
    media: false,
    importing: false,
    // Hidden, so the tests below can jump the clock between checks without it counting as sleep.
    visible: false,
    tick: null,
    intervalsStarted: 0,
    idleCalls: 0,
    heartbeats: 0,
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
    onActive: (): void => {
      world.heartbeats += 1;
    },
    importRunning: (): boolean => world.importing,
    mediaPlaying: (): boolean => world.media,
    visible: (): boolean => world.visible,
    limit: (): number => LIMIT,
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

  it("a visible page whose check comes a minute late, as after sleep, locks before the limit", () => {
    const { world, lock } = idleLock(locks);
    world.visible = true;
    lock.start();
    world.time += 60_000;
    fire(world);
    expect(world.idleCalls).toBe(1);
  });

  it("a visible page checked on time stays open", () => {
    const { world, lock } = idleLock(locks);
    world.visible = true;
    lock.start();
    world.time += CHECK_MILLISECONDS;
    fire(world);
    expect(world.idleCalls).toBe(0);
  });

  it.each<[string, Partial<World>]>([
    ["playing media", { media: true }],
    ["a running import", { importing: true }],
  ])(
    "%s counts as activity, so the limit starts over when it ends",
    (_case: string, busy: Partial<World>) => {
      const { world, lock } = idleLock(locks);
      lock.start();
      Object.assign(world, busy, { time: world.time + LIMIT });
      fire(world);
      Object.assign(world, {
        media: false,
        importing: false,
        time: world.time + LIMIT - 1,
      });
      fire(world);
      expect(world.idleCalls).toBe(0);
    },
  );

  it("onIdle fires once and stops the timer, even with activity afterwards", () => {
    const { world, lock } = idleLock(locks);
    lock.start();
    world.time += LIMIT;
    fire(world);
    lock.recordActivity();
    expect([world.idleCalls, world.tick]).toEqual([1, null]);
  });

  it("a failed onIdle restarts the timer and reports the error", async () => {
    const refused = new Error("Wait for the import to finish first.");
    const { world, lock } = idleLock(() => Promise.reject(refused));
    lock.start();
    world.time += LIMIT;
    fire(world);
    await vi.waitFor(() => {
      expect(world.errors).toEqual([refused]);
    });
    expect([world.intervalsStarted, world.tick === null]).toEqual([2, false]);
  });

  it("activity tells the server at most once per heartbeat interval", () => {
    const { world, lock } = idleLock(locks);
    lock.start();
    world.time += HEARTBEAT_MILLISECONDS - 1;
    lock.recordActivity();
    world.time += 1;
    lock.recordActivity();
    lock.recordActivity();
    expect(world.heartbeats).toBe(1);
  });

  it("playing media tells the server too, with no input", () => {
    const { world, lock } = idleLock(locks);
    lock.start();
    Object.assign(world, { media: true, time: world.time + HEARTBEAT_MILLISECONDS });
    fire(world);
    expect(world.heartbeats).toBe(1);
  });

  it("activity while stopped, as on the lock screen, tells the server nothing", () => {
    const { world, lock } = idleLock(locks);
    world.time += HOUR;
    lock.recordActivity();
    expect([world.heartbeats, world.idleCalls]).toEqual([0, 0]);
  });
});
