import {
  ApiError,
  fetchReauthStatus,
  reauthWithHello,
  reauthWithPassword,
  setReauthPrompt,
} from "./api.js";
import { onSubmit, required, showMessage } from "./dom.js";
import type { ReauthStatus } from "./schema.js";
import { errorMessage, reportError } from "./toast.js";

const HTTP_UNAUTHORIZED: number = 401;
const CONFIRMED: string = "confirmed";
const CANCELLED: string = "cancelled";
const WRONG_PASSWORD: string = "That password is not right.";

interface ReauthParts {
  readonly dialog: HTMLDialogElement;
  readonly form: HTMLFormElement;
  readonly hello: HTMLButtonElement;
  readonly password: HTMLInputElement;
  readonly error: HTMLElement;
  readonly cancel: HTMLButtonElement;
  readonly submit: HTMLButtonElement;
}

let parts: ReauthParts | null = null;
/** One question at a time: requests refused meanwhile wait for the same answer. */
let asking: Promise<boolean> | null = null;

function reauthParts(): ReauthParts {
  parts ??= {
    dialog: required("reauth-dialog", HTMLDialogElement),
    form: required("reauth-form", HTMLFormElement),
    hello: required("reauth-hello", HTMLButtonElement),
    password: required("reauth-password", HTMLInputElement),
    error: required("reauth-error", HTMLElement),
    cancel: required("reauth-cancel", HTMLButtonElement),
    submit: required("reauth-submit", HTMLButtonElement),
  };
  return parts;
}

/** What the dialog says when a confirmation fails: a wrong password says so plainly. */
export function reauthFailure(error: unknown): string {
  const wrong: boolean = error instanceof ApiError && error.status === HTTP_UNAUTHORIZED;
  return wrong ? WRONG_PASSWORD : errorMessage(error);
}

/** Asks before each action the server refuses until the user confirms it is them. */
export function installReauth(): void {
  const { dialog, form, hello, password, cancel }: ReauthParts = reauthParts();
  onSubmit(form, () => {
    void confirmWith(() => reauthWithPassword(password.value));
  });
  hello.addEventListener("click", () => {
    void confirmWith(reauthWithHello);
  });
  cancel.addEventListener("click", () => {
    dialog.close(CANCELLED);
  });
  password.addEventListener("input", () => {
    render(false);
  });
  setReauthPrompt(askToConfirm);
}

/** Resolves true at once while a confirmation holds, else once the user confirmed. */
export async function confirmIdentity(): Promise<boolean> {
  const status: ReauthStatus = await fetchReauthStatus();
  return status.fresh || askToConfirm();
}

/** A download link that asks first: the server refuses the download until the user confirmed. */
export function guardDownload(link: HTMLAnchorElement): void {
  let confirmed: boolean = false;
  link.addEventListener("click", (event: MouseEvent) => {
    if (confirmed) {
      confirmed = false;
      return;
    }
    event.preventDefault();
    confirmIdentity()
      .then((granted: boolean) => {
        if (!granted) return;
        confirmed = true;
        link.click();
      })
      .catch(reportError);
  });
}

/** Closes the question, if open, as a cancel: a lock ends any confirmation anyway. */
export function dismissReauth(): void {
  const { dialog }: ReauthParts = reauthParts();
  if (dialog.open) dialog.close(CANCELLED);
}

function askToConfirm(): Promise<boolean> {
  asking ??= openDialog().finally(() => {
    asking = null;
  });
  return asking;
}

function openDialog(): Promise<boolean> {
  const { dialog, hello, password, error }: ReauthParts = reauthParts();
  password.value = "";
  hello.hidden = true;
  showMessage(error, "");
  render(false);
  dialog.returnValue = "";
  dialog.showModal();
  password.focus();
  fetchReauthStatus()
    .then((status: ReauthStatus) => {
      hello.hidden = !status.hello;
    })
    .catch(reportError);
  return new Promise((resolve: (confirmed: boolean) => void) => {
    dialog.addEventListener(
      "close",
      () => {
        password.value = "";
        resolve(dialog.returnValue === CONFIRMED);
      },
      { once: true },
    );
  });
}

async function confirmWith(confirm: () => Promise<void>): Promise<void> {
  const { dialog, error }: ReauthParts = reauthParts();
  showMessage(error, "");
  render(true);
  try {
    await confirm();
    dialog.close(CONFIRMED);
  } catch (failure: unknown) {
    showMessage(error, reauthFailure(failure));
  } finally {
    render(false);
  }
}

function render(busy: boolean): void {
  const { hello, password, submit }: ReauthParts = reauthParts();
  hello.disabled = busy;
  submit.disabled = busy || password.value === "";
  submit.classList.toggle("is-busy", busy);
  submit.setAttribute("aria-busy", String(busy));
}
