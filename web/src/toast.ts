import { button, element, icon, required } from "./dom.js";

/** How long a toast, and the Undo it may offer, stays. */
export const TOAST_MILLISECONDS: number = 4200;

export type ToastTone = "info" | "error";

/** Topics of notices: toasts that stay until the user dismisses them or the cause goes away. */
export type NoticeTopic =
  | "unconfirmed-recovery-key"
  | "stale-backup"
  | "onedrive-vault"
  | "onedrive-import"
  | "backup-advice"
  | "rekey-pending"
  | "recent-shortcuts";

export interface ToastAction {
  readonly label: string;
  readonly run: () => void;
}

/** Notices the status reports again after unlock, so leaving the app drops them. */
const REPORTED_AFTER_UNLOCK: readonly NoticeTopic[] = [
  "stale-backup",
  "onedrive-vault",
  "rekey-pending",
];

/** Notices change sides as screens do. */
export interface NoticeChange<T> {
  /** Leave the page. */
  readonly dropped: readonly T[];
  /** Stay on the board, shown on the app screen and hidden elsewhere. */
  readonly kept: readonly T[];
}

/**
 * One notice per topic: showing a topic again replaces its notice instead of stacking a copy.
 * Notices show on the app screen only, never over the lock screen.
 */
export class NoticeBoard<T> {
  private readonly shown: Map<NoticeTopic, T> = new Map<NoticeTopic, T>();
  private onApp: boolean = true;

  public get visible(): boolean {
    return this.onApp;
  }

  /** Follows the visible screen; leaving the app drops the notices the status reports again. */
  public setOnApp(onApp: boolean): NoticeChange<T> {
    this.onApp = onApp;
    const dropped: NonNullable<T>[] = onApp
      ? []
      : REPORTED_AFTER_UNLOCK.flatMap((topic: NoticeTopic) => this.clear(topic) ?? []);
    return { dropped, kept: [...this.shown.values()] };
  }

  /** Records `notice` for `topic`; returns the notice it replaces, which must leave the page. */
  public show(topic: NoticeTopic, notice: T): T | undefined {
    const replaced: T | undefined = this.shown.get(topic);
    this.shown.set(topic, notice);
    return replaced;
  }

  /** Forgets the topic's notice; returns it, so it can leave the page. */
  public clear(topic: NoticeTopic): T | undefined {
    const shown: T | undefined = this.shown.get(topic);
    this.shown.delete(topic);
    return shown;
  }
}

const notices: NoticeBoard<HTMLElement> = new NoticeBoard<HTMLElement>();

/** Fades the toast out, then takes it off the page; at once when it is hidden or motion is off. */
function leave(toast: HTMLElement): void {
  toast.classList.add("is-leaving");
  const fading: Promise<Animation>[] = toast
    .getAnimations()
    .map((animation: Animation) => animation.finished);
  void Promise.allSettled(fading).then(() => {
    toast.remove();
  });
}

function toastElement(message: string, tone: ToastTone): HTMLDivElement {
  const toast: HTMLDivElement = element("div", `toast toast-${tone}`);
  toast.setAttribute("role", tone === "error" ? "alert" : "status");
  toast.append(icon(tone === "error" ? "warning" : "check"), element("span", "", message));
  return toast;
}

/** Shows a toast for `TOAST_MILLISECONDS`; returns what removes it sooner. */
export function showToast(
  message: string,
  tone: ToastTone = "info",
  action?: ToastAction,
): () => void {
  const toast: HTMLDivElement = toastElement(message, tone);
  const dismiss = (): void => {
    leave(toast);
  };
  if (action !== undefined) {
    toast.classList.add("toast-action");
    toast.append(
      button("button secondary small", action.label, () => {
        dismiss();
        action.run();
      }),
    );
  }
  required("toasts", HTMLElement).append(toast);
  window.setTimeout(dismiss, TOAST_MILLISECONDS);
  return dismiss;
}

/** An error toast that stays, across screens, until dismissed or cleared with `clearNotice`. */
export function showNotice(topic: NoticeTopic, message: string, action?: ToastAction): void {
  const toast: HTMLDivElement = toastElement(message, "error");
  toast.classList.add("toast-notice");
  toast.hidden = !notices.visible;
  if (action !== undefined)
    toast.append(button("button secondary small", action.label, action.run));
  const dismiss: HTMLButtonElement = button("round-button small", "", () => {
    leave(toast);
  });
  dismiss.setAttribute("aria-label", "Dismiss");
  dismiss.append(icon("close"));
  toast.append(dismiss);
  notices.show(topic, toast)?.remove();
  required("toasts", HTMLElement).append(toast);
}

/** Shows notices on the app screen and hides them on any other; see `NoticeBoard.setOnApp`. */
export function showNoticesOnApp(onApp: boolean): void {
  const change: NoticeChange<HTMLElement> = notices.setOnApp(onApp);
  for (const notice of change.dropped) notice.remove();
  for (const notice of change.kept) notice.hidden = !onApp;
}

export function clearNotice(topic: NoticeTopic): void {
  notices.clear(topic)?.remove();
}

export function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : "Something went wrong.";
}

/** Shows a failed action to the user. */
export function reportError(error: unknown): void {
  showToast(errorMessage(error), "error");
}
