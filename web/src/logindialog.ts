import { generatePassword, revealLogin, saveLogin } from "./api.js";
import { required, showMessage } from "./dom.js";
import {
  changedFields,
  type Login,
  LOGIN_FIELDS,
  type LoginChange,
  type LoginField,
} from "./logins.js";
import type { NodeId } from "./model.js";
import { oneAtATime } from "./share.js";
import { errorMessage } from "./toast.js";

type FieldInput = HTMLInputElement | HTMLTextAreaElement;

const NEW_PLACEHOLDERS: LoginChange = { password: "", otp: "Secret or otpauth:// address" };
/** Secrets are not shown again to be edited: an empty field keeps the one saved. */
const KEPT: string = "Unchanged";
const SECRET_FIELDS: readonly LoginField[] = ["password", "otp"];

function inputOf(field: LoginField): FieldInput {
  const id: string = field === "title" ? "login-name" : `login-${field}`;
  return field === "notes" ? required(id, HTMLTextAreaElement) : required(id, HTMLInputElement);
}

/** What the fields hold before the user types; null when they did not confirm it is them. */
async function savedFields(login: Login | null): Promise<LoginChange> {
  if (login === null) return {};
  const notes: string = login.holds.includes("notes") ? await revealLogin(login.id, "notes") : "";
  return { title: login.title, username: login.username, website: login.website, notes };
}

function fill(login: Login | null, saved: LoginChange): void {
  for (const field of LOGIN_FIELDS) {
    const input: FieldInput = inputOf(field);
    input.value = saved[field] ?? "";
    const kept: boolean = SECRET_FIELDS.includes(field) && (login?.holds.includes(field) ?? false);
    input.placeholder = kept ? KEPT : (NEW_PLACEHOLDERS[field] ?? "");
  }
}

/** The change the user typed; an empty secret means it stays as it is. */
function typed(saved: LoginChange): LoginChange {
  const values: LoginChange = Object.fromEntries(
    LOGIN_FIELDS.map((field: LoginField) => [field, inputOf(field).value]),
  );
  return changedFields(saved, values);
}

function forget(): void {
  for (const field of LOGIN_FIELDS) inputOf(field).value = "";
}

async function generate(): Promise<void> {
  const password: HTMLInputElement = required("login-password", HTMLInputElement);
  password.value = await generatePassword({
    length: required("generate-length", HTMLInputElement).valueAsNumber,
    digits: required("generate-digits", HTMLInputElement).checked,
    symbols: required("generate-symbols", HTMLInputElement).checked,
  });
  // A password just made is not yet anyone's: seeing it helps to trust it.
  password.type = "text";
}

function hidePassword(): void {
  required("login-password", HTMLInputElement).type = "password";
}

function showLength(): void {
  required("generate-length-value", HTMLElement).textContent = required(
    "generate-length",
    HTMLInputElement,
  ).value;
}

/**
 * Adds a login, or edits `login`; resolves with its id once saved, null when cancelled. Does not
 * open once `session`, which ends when the vault locks, is over.
 */
export async function editLogin(login: Login | null, session: AbortSignal): Promise<NodeId | null> {
  const saved: LoginChange = await savedFields(login);
  if (session.aborted) return null;
  const dialog: HTMLDialogElement = required("login-dialog", HTMLDialogElement);
  const error: HTMLElement = required("login-error", HTMLElement);
  const listening: AbortController = new AbortController();
  const { signal }: AbortController = listening;
  let result: NodeId | null = null;

  const fail = (reason: unknown): void => {
    showMessage(error, errorMessage(reason));
  };
  const save: () => Promise<void> = oneAtATime(async (): Promise<void> => {
    showMessage(error, "");
    const change: LoginChange = typed(saved);
    const changed: boolean = Object.keys(change).length > 0;
    result = login !== null && !changed ? login.id : await saveLogin(login?.id ?? null, change);
    dialog.close();
  });
  const remake = (): void => {
    showMessage(error, "");
    generate().catch(fail);
  };

  required("login-title", HTMLElement).textContent = login === null ? "New Login" : "Edit Login";
  hidePassword();
  fill(login, saved);
  showMessage(error, "");
  showLength();
  required("login-form", HTMLFormElement).addEventListener(
    "submit",
    (event: SubmitEvent) => {
      event.preventDefault();
      save().catch(fail);
    },
    { signal },
  );
  required("login-generate", HTMLButtonElement).addEventListener("click", remake, { signal });
  required("generate-length", HTMLInputElement).addEventListener("input", showLength, { signal });
  required("generate-length", HTMLInputElement).addEventListener("change", remake, { signal });
  for (const id of ["generate-digits", "generate-symbols"]) {
    required(id, HTMLInputElement).addEventListener("change", remake, { signal });
  }
  window.addEventListener("blur", hidePassword, { signal });
  required("login-cancel", HTMLButtonElement).addEventListener(
    "click",
    () => {
      dialog.close();
    },
    { signal },
  );
  dialog.showModal();
  required("login-name", HTMLInputElement).focus();
  return new Promise((resolve: (id: NodeId | null) => void) => {
    dialog.addEventListener(
      "close",
      () => {
        listening.abort();
        forget();
        resolve(result);
      },
      { once: true },
    );
  });
}
