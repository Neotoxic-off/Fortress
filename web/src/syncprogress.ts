import { formatBytes, formatCount } from "./model.js";
import type { Transfer } from "./schema.js";

const MINUTE_SECONDS: number = 60;
const HOUR_SECONDS: number = 60 * MINUTE_SECONDS;
/** Minutes are shown up to here, hours past it. */
const MOST_MINUTES: number = 90;
/** The speed is measured over the last seconds, so an estimate follows a network that changes. */
const WINDOW_SECONDS: number = 30;
/** A speed measured over less would jump around; under two polls, which may come a bit early. */
const LEAST_SECONDS: number = 5;

interface Sample {
  readonly at: number;
  readonly bytesLeft: number;
}

/** Estimates when a transfer ends, from what the page polls. */
export class TimeEstimate {
  private samples: Sample[] = [];
  private bytesTotal: number = 0;

  /** Seconds left at `now`, itself in seconds; null while the speed is unknown or nothing moves. */
  public update({ active, bytesTotal, bytesLeft }: Transfer, now: number): number | null {
    const last: Sample | undefined = this.samples.at(-1);
    const isAnother: boolean =
      bytesTotal !== this.bytesTotal || (last !== undefined && bytesLeft > last.bytesLeft);
    if (!active || isAnother) this.samples = [];
    this.bytesTotal = bytesTotal;
    if (!active || bytesLeft === 0) return null;
    this.samples.push({ at: now, bytesLeft });
    const start: number = this.samples.findLastIndex(
      (sample: Sample) => now - sample.at >= WINDOW_SECONDS,
    );
    if (start > 0) this.samples = this.samples.slice(start);
    const first: Sample | undefined = this.samples[0];
    if (first === undefined || now - first.at < LEAST_SECONDS) return null;
    const arrived: number = first.bytesLeft - bytesLeft;
    return arrived === 0 ? null : (bytesLeft * (now - first.at)) / arrived;
  }
}

export function timeLeft(seconds: number): string {
  if (seconds < MINUTE_SECONDS) return "less than a minute left";
  const minutes: number = Math.ceil(seconds / MINUTE_SECONDS);
  if (minutes <= MOST_MINUTES) return `about ${formatCount(minutes, "minute")} left`;
  return `about ${formatCount(Math.round(seconds / HOUR_SECONDS), "hour")} left`;
}

/** How much is there, and how long the rest takes when `seconds` tells. */
export function progressLine(transfer: Transfer, seconds: number | null): string {
  const arrived: string = formatBytes(transfer.bytesTotal - transfer.bytesLeft);
  const line: string = `${arrived} of ${formatBytes(transfer.bytesTotal)}`;
  return seconds === null ? line : `${line} · ${timeLeft(seconds)}`;
}
