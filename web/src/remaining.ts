import { formatCount } from "./model.js";

/** Speed is measured over the last stretch, so the estimate follows a slower disk or network. */
const WINDOW_MILLISECONDS: number = 15_000;
/** Too little to tell a speed from before that. */
const SHORTEST_MILLISECONDS: number = 2_000;
/** The job was paused, say for a question: what came before says nothing of its speed. */
const GAP_MILLISECONDS: number = 5_000;
const SECOND: number = 1_000;
const MINUTE: number = 60 * SECOND;
const HOUR: number = 60 * MINUTE;
const SECONDS_STEP: number = 10;

interface Sample {
  readonly at: number;
  readonly done: number;
}

/** Estimates how long a job still takes from how fast its bytes went lately. */
export class RemainingTime {
  private samples: Sample[] = [];

  /** Milliseconds left as of `now`; null while there is no telling. */
  public record(now: number, done: number, total: number): number | null {
    const last: Sample | undefined = this.samples.at(-1);
    if (last !== undefined && (now - last.at > GAP_MILLISECONDS || done < last.done))
      this.samples = [];
    this.samples.push({ at: now, done });
    this.samples = this.samples.filter(({ at }: Sample) => now - at <= WINDOW_MILLISECONDS);
    const first: Sample = this.samples[0] ?? { at: now, done };
    const elapsed: number = now - first.at;
    const moved: number = done - first.done;
    if (elapsed < SHORTEST_MILLISECONDS || moved <= 0 || done >= total) return null;
    return ((total - done) * elapsed) / moved;
  }
}

/** "About 2 minutes left", rounded so that it does not change at each look; empty for null. */
export function remainingText(milliseconds: number | null): string {
  if (milliseconds === null) return "";
  if (milliseconds < SECONDS_STEP * SECOND) return "A few seconds left";
  const seconds: number = Math.ceil(milliseconds / SECOND / SECONDS_STEP) * SECONDS_STEP;
  if (seconds < MINUTE / SECOND) return `About ${formatCount(seconds, "second")} left`;
  const minutes: number = Math.round(milliseconds / MINUTE);
  if (minutes < HOUR / MINUTE) return `About ${formatCount(Math.max(1, minutes), "minute")} left`;
  return `About ${formatCount(Math.round(milliseconds / HOUR), "hour")} left`;
}
