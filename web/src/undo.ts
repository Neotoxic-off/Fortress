interface Held<T> {
  readonly value: T;
  /** Milliseconds, on the slot's clock, after which the value can no longer be taken. */
  readonly until: number;
}

/** The last action that can be undone, valid while its toast is on screen. */
export class UndoSlot<T> {
  private held: Held<T> | null = null;
  private readonly now: () => number;

  public constructor(now: () => number) {
    this.now = now;
  }

  /** Holds `value` for `lifetime` milliseconds, in place of whatever was held. */
  public offer(value: T, lifetime: number): void {
    this.held = { value, until: this.now() + lifetime };
  }

  /** The held value while it is valid, or null; either way the slot is empty after. */
  public take(): T | null {
    const held: Held<T> | null = this.held;
    this.held = null;
    return held !== null && this.now() < held.until ? held.value : null;
  }

  /** Empties the slot; returns what it held, valid or not, so its toast can leave. */
  public clear(): T | null {
    const held: Held<T> | null = this.held;
    this.held = null;
    return held === null ? null : held.value;
  }
}
