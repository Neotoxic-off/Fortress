import { element, icon, required } from "./dom.js";

const TOAST_MILLISECONDS = 4200;

export type ToastTone = "info" | "error";

export function showToast(message: string, tone: ToastTone = "info"): void {
  const toast = element("div", `toast toast-${tone}`);
  toast.setAttribute("role", tone === "error" ? "alert" : "status");
  toast.append(icon(tone === "error" ? "warning" : "check"), element("span", "", message));
  required("toasts", HTMLElement).append(toast);
  window.setTimeout(() => {
    toast.remove();
  }, TOAST_MILLISECONDS);
}

export function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : "Something went wrong.";
}

/** Shows a failed action to the user. */
export function reportError(error: unknown): void {
  showToast(errorMessage(error), "error");
}
