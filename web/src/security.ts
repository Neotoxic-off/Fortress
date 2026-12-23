import {
  ApiError,
  changePassword,
  confirmRecoveryKey,
  fetchRekeyProgress,
  fetchStatus,
  recoverVault,
  replaceRecoveryKey,
  startRekey,
  takeRekeyedKey,
  testRecoveryKey,
} from "./api.js";
import { unlockKnowingly } from "./dialogs.js";
import { onSubmit, required, showMessage } from "./dom.js";
import { type PanelCopy, ProgressPanel } from "./imports.js";
import type { PasswordCheck } from "./model.js";
import { leavePane } from "./panes.js";
import {
  checkPasswordChange,
  checkRecovery,
  checkRecoveryKey,
  groupRecoveryKey,
  KeyDisplay,
  recoverySymbols,
  sheetDate,
  staleBackupMessage,
} from "./recovery.js";
import type { ImportProgress, NewRecoveryKey, Status } from "./schema.js";
import { clearNotice, errorMessage, reportError, showNotice, showToast } from "./toast.js";
import {
  describeRekey,
  PASSWORD_CHANGED_ADVICE,
  rekeyedAdvice,
  rekeyedMessage,
} from "./vaultcare.js";

const HTTP_UNAUTHORIZED: number = 401;
const UNCONFIRMED_KEY: string =
  "You did not confirm writing down your newest recovery key, the only one that works. Make another one now.";
const WRONG_PASSWORD: string = "Wrong password. Try again.";
const WRONG_KEY: string = "That recovery key does not open this vault.";

interface FormParts {
  readonly form: HTMLFormElement;
  readonly fields: readonly HTMLInputElement[];
  readonly submit: HTMLButtonElement;
  readonly error: HTMLElement;
  readonly hint: HTMLElement | null;
  readonly check: () => PasswordCheck;
  /** Shown when the server answers that the secret is wrong. */
  readonly unauthorized: string;
}

/** A form whose submit button waits for its check and for the request it sent. */
class GuardedForm {
  private readonly parts: FormParts;
  private busy: boolean = false;

  public constructor(parts: FormParts, work: () => Promise<void>) {
    this.parts = parts;
    for (const field of parts.fields) {
      field.addEventListener("input", () => {
        this.render();
      });
    }
    onSubmit(parts.form, () => {
      void this.run(work);
    });
  }

  /** Empties every field, which also takes the secrets out of the page. */
  public clear(): void {
    for (const field of this.parts.fields) field.value = "";
    showMessage(this.parts.error, "");
    this.render();
  }

  public render(): void {
    const check: PasswordCheck = this.parts.check();
    if (this.parts.hint !== null) this.parts.hint.textContent = check.hint;
    this.parts.submit.disabled = this.busy || !check.ready;
  }

  private async run(work: () => Promise<void>): Promise<void> {
    if (this.busy || !this.parts.check().ready) return;
    showMessage(this.parts.error, "");
    this.setBusy(true);
    try {
      await work();
    } catch (error: unknown) {
      const wrong: boolean = error instanceof ApiError && error.status === HTTP_UNAUTHORIZED;
      showMessage(this.parts.error, wrong ? this.parts.unauthorized : errorMessage(error));
    } finally {
      this.setBusy(false);
    }
  }

  private setBusy(busy: boolean): void {
    this.busy = busy;
    this.parts.submit.classList.toggle("is-busy", busy);
    this.parts.submit.setAttribute("aria-busy", String(busy));
    this.render();
  }
}

let keyDialogInstalled: boolean = false;
const keyDisplay: KeyDisplay = new KeyDisplay();

/** The dialog stays open until the user confirms writing the key down, even through Escape. */
function installKeyDialog(dialog: HTMLDialogElement, written: HTMLInputElement): void {
  if (keyDialogInstalled) return;
  keyDialogInstalled = true;
  const next: HTMLButtonElement = required("recovery-continue", HTMLButtonElement);
  written.addEventListener("change", () => {
    next.disabled = !written.checked;
  });
  next.addEventListener("click", () => {
    dialog.close();
  });
  required("recovery-print", HTMLButtonElement).addEventListener("click", () => {
    printRecoveryKey(required("recovery-key", HTMLElement).textContent);
  });
  dialog.addEventListener("cancel", (event: Event) => {
    event.preventDefault();
  });
  dialog.addEventListener("close", () => {
    if (keyDisplay.mustStay(written.checked)) dialog.showModal();
  });
}

/** Prints the key sheet alone (dialogs.css); the key leaves the page once printing is done. */
function printRecoveryKey(recoveryKey: string): void {
  required("recovery-sheet-date", HTMLElement).textContent = sheetDate(new Date());
  required("recovery-sheet-key", HTMLElement).textContent = recoveryKey;
  window.addEventListener("afterprint", clearRecoverySheet, { once: true });
  window.print();
}

function clearRecoverySheet(): void {
  required("recovery-sheet-key", HTMLElement).textContent = "";
}

/** Shows a new recovery key once; resolves to true when the user wrote it down, false when a lock hid it. */
export function showRecoveryKey(recoveryKey: string): Promise<boolean> {
  const dialog: HTMLDialogElement = required("recovery-dialog", HTMLDialogElement);
  const written: HTMLInputElement = required("recovery-written", HTMLInputElement);
  const shown: HTMLElement = required("recovery-key", HTMLElement);
  installKeyDialog(dialog, written);
  shown.textContent = recoveryKey;
  written.checked = false;
  keyDisplay.show();
  required("recovery-continue", HTMLButtonElement).disabled = true;
  dialog.showModal();
  written.focus();
  return new Promise((resolve: (confirmed: boolean) => void) => {
    const finish = (): void => {
      if (keyDisplay.mustStay(written.checked)) return;
      dialog.removeEventListener("close", finish);
      const confirmed: boolean = keyDisplay.closed();
      shown.textContent = "";
      if (confirmed) clearNotice("unconfirmed-recovery-key");
      resolve(confirmed);
    };
    dialog.addEventListener("close", finish);
  });
}

/** Shows a key that replaced another; the vault counts it as unconfirmed until it is written down. */
async function showReplacedKey(recoveryKey: string): Promise<void> {
  if (await showRecoveryKey(recoveryKey)) await confirmRecoveryKey();
}

/** Locking takes a key that is still shown off the screen, confirmed or not. */
export function dismissRecoveryKey(): void {
  if (!keyDisplay.dismiss()) return;
  required("recovery-key", HTMLElement).textContent = "";
  clearRecoverySheet();
  required("recovery-dialog", HTMLDialogElement).close();
}

/** True once after locking hid a recovery key the user had not confirmed. */
export function takeUnconfirmedRecoveryKey(): boolean {
  return keyDisplay.takeUnconfirmed();
}

/** Shows what to do about a `vault.json.bak` that still opens with old secrets, or clears it once gone. */
export function warnStaleBackup(path: string | null): void {
  if (path === null) clearNotice("stale-backup");
  else showNotice("stale-backup", staleBackupMessage(path));
}

class ChangePasswordDialog {
  private readonly dialog: HTMLDialogElement = required("password-dialog", HTMLDialogElement);
  private readonly current: HTMLInputElement = required("change-current", HTMLInputElement);
  private readonly password: HTMLInputElement = required("change-new", HTMLInputElement);
  private readonly confirmation: HTMLInputElement = required("change-confirm", HTMLInputElement);
  private readonly form: GuardedForm;
  private minimumLength: number = 0;

  public constructor() {
    this.form = new GuardedForm(
      {
        form: required("change-form", HTMLFormElement),
        fields: [this.current, this.password, this.confirmation],
        submit: required("change-submit", HTMLButtonElement),
        error: required("change-error", HTMLElement),
        hint: required("change-hint", HTMLElement),
        check: (): PasswordCheck =>
          checkPasswordChange(
            this.current.value,
            this.password.value,
            this.confirmation.value,
            this.minimumLength,
          ),
        unauthorized: WRONG_PASSWORD,
      },
      () => this.save(),
    );
    closeOn("change-cancel", this.dialog);
    this.dialog.addEventListener("close", () => {
      this.form.clear();
    });
  }

  public open(minimumLength: number): void {
    this.minimumLength = minimumLength;
    this.form.clear();
    this.dialog.showModal();
    this.current.focus();
  }

  private async save(): Promise<void> {
    const staleBackup: string | null = await changePassword(
      this.current.value,
      this.password.value,
    );
    this.dialog.close();
    showToast("Password changed.");
    showNotice("backup-advice", PASSWORD_CHANGED_ADVICE);
    warnStaleBackup(staleBackup);
  }
}

/** Re-key Vault: confirmed with the password, then followed in its panel; shows the new recovery key once it ended. */
class RekeyDialog {
  private readonly dialog: HTMLDialogElement = required("rekey-dialog", HTMLDialogElement);
  private readonly password: HTMLInputElement = required("rekey-password", HTMLInputElement);
  private readonly panel: ProgressPanel;
  private readonly form: GuardedForm;
  private readonly onKeyNotShown: () => void;

  public constructor(onKeyNotShown: () => void) {
    this.onKeyNotShown = onKeyNotShown;
    this.panel = new ProgressPanel("rekey", this.copy(), () => Promise.resolve());
    this.form = new GuardedForm(
      {
        form: required("rekey-form", HTMLFormElement),
        fields: [this.password],
        submit: required("rekey-submit", HTMLButtonElement),
        error: required("rekey-error", HTMLElement),
        hint: null,
        check: (): PasswordCheck => ({ ready: this.password.value !== "", hint: "", strength: 0 }),
        unauthorized: WRONG_PASSWORD,
      },
      () => this.rekey(),
    );
    closeOn("rekey-cancel", this.dialog);
    this.dialog.addEventListener("close", () => {
      this.form.clear();
    });
  }

  /** True while a re-key is being followed to its end. */
  public get running(): boolean {
    return this.panel.running;
  }

  public open(): void {
    this.form.clear();
    this.dialog.showModal();
    this.password.focus();
  }

  private async rekey(): Promise<void> {
    const started: ImportProgress = await startRekey(this.password.value);
    this.dialog.close();
    leavePane("settings");
    clearNotice("rekey-pending");
    this.panel.follow(started, fetchRekeyProgress);
  }

  /** Follows a re-key that runs already, as after a reload of the page; false when none does. */
  public async resume(): Promise<boolean> {
    if (this.running) return true;
    const progress: ImportProgress = await fetchRekeyProgress();
    if (progress.running) this.panel.follow(progress, fetchRekeyProgress);
    return progress.running;
  }

  private copy(): PanelCopy {
    return {
      describe: describeRekey,
      done: (progress: ImportProgress): string => rekeyedMessage(progress.totalFiles),
      failedTitle: "Some files could not be re-encrypted",
      finished: (progress: ImportProgress): void => {
        void this.showNewKey(progress.failures.length).catch(reportError);
      },
    };
  }

  /**
   * A re-key that finished always has a new key, even past damaged files; one that did not has none.
   * The old recovery key no longer works then: a new one that cannot be shown must be replaced.
   */
  private async showNewKey(problems: number): Promise<void> {
    let recoveryKey: string | null;
    try {
      recoveryKey = await takeRekeyedKey();
    } catch (error: unknown) {
      this.onKeyNotShown();
      throw error;
    }
    if (recoveryKey === null) {
      if (problems === 0) this.onKeyNotShown();
      return;
    }
    showNotice("backup-advice", rekeyedAdvice(problems));
    await showReplacedKey(recoveryKey);
  }
}

class RecoveryKeyDialog {
  private readonly dialog: HTMLDialogElement = required("key-dialog", HTMLDialogElement);
  private readonly password: HTMLInputElement = required("key-password", HTMLInputElement);
  private readonly form: GuardedForm;
  private readonly onCreated: () => void;

  public constructor(onCreated: () => void) {
    this.onCreated = onCreated;
    this.form = new GuardedForm(
      {
        form: required("key-form", HTMLFormElement),
        fields: [this.password],
        submit: required("key-submit", HTMLButtonElement),
        error: required("key-error", HTMLElement),
        hint: null,
        check: (): PasswordCheck => ({ ready: this.password.value !== "", hint: "", strength: 0 }),
        unauthorized: WRONG_PASSWORD,
      },
      () => this.create(),
    );
    closeOn("key-cancel", this.dialog);
    this.dialog.addEventListener("close", () => {
      this.form.clear();
    });
  }

  public open(replacing: boolean): void {
    required("key-title", HTMLElement).textContent = replacing
      ? "Replace Recovery Key"
      : "Create Recovery Key";
    required("key-replaced", HTMLElement).hidden = !replacing;
    this.form.clear();
    this.dialog.showModal();
    this.password.focus();
  }

  private async create(): Promise<void> {
    const created: NewRecoveryKey = await replaceRecoveryKey(this.password.value);
    this.dialog.close();
    this.onCreated();
    warnStaleBackup(created.staleBackup);
    await showReplacedKey(created.recoveryKey);
  }
}

/** Test Recovery Key: tells whether the key the user wrote down opens the vault. */
class TestKeyDialog {
  private readonly dialog: HTMLDialogElement = required("test-key-dialog", HTMLDialogElement);
  private readonly key: HTMLInputElement = required("test-key", HTMLInputElement);
  private readonly form: GuardedForm;

  public constructor() {
    this.form = new GuardedForm(
      {
        form: required("test-key-form", HTMLFormElement),
        fields: [this.key],
        submit: required("test-key-submit", HTMLButtonElement),
        error: required("test-key-error", HTMLElement),
        hint: required("test-key-hint", HTMLElement),
        check: (): PasswordCheck => checkRecoveryKey(this.key.value),
        unauthorized: WRONG_KEY,
      },
      () => this.test(),
    );
    groupOnChange(this.key);
    closeOn("test-key-cancel", this.dialog);
    this.dialog.addEventListener("close", () => {
      this.form.clear();
    });
  }

  public open(): void {
    this.form.clear();
    this.dialog.showModal();
    this.key.focus();
  }

  private async test(): Promise<void> {
    await testRecoveryKey(this.key.value);
    this.dialog.close();
    showToast("That recovery key opens this vault. Keep it safe.");
  }
}

/** Shows a typed recovery key the way Fortress writes it, once the field is left. */
function groupOnChange(key: HTMLInputElement): void {
  key.addEventListener("change", () => {
    const symbols: string | null = recoverySymbols(key.value);
    if (symbols !== null) key.value = groupRecoveryKey(symbols);
  });
}

function closeOn(buttonId: string, dialog: HTMLDialogElement): void {
  required(buttonId, HTMLButtonElement).addEventListener("click", () => {
    dialog.close();
  });
}

/** The Security section of Settings: change the password, create or replace the recovery key. */
export class SecuritySettings {
  private readonly keyButton: HTMLButtonElement = required(
    "recovery-key-button",
    HTMLButtonElement,
  );
  private readonly testButton: HTMLButtonElement = required("test-key-button", HTMLButtonElement);
  private readonly testDialog: TestKeyDialog = new TestKeyDialog();
  private readonly changeDialog: ChangePasswordDialog = new ChangePasswordDialog();
  private readonly keyDialog: RecoveryKeyDialog = new RecoveryKeyDialog(() => {
    this.showHasKey(true);
  });
  private readonly rekeyDialog: RekeyDialog = new RekeyDialog(() => {
    this.warnUnconfirmedKey();
  });
  private minimumLength: number = 0;
  private hasKey: boolean = false;

  public constructor() {
    required("change-password-button", HTMLButtonElement).addEventListener("click", () => {
      this.changeDialog.open(this.minimumLength);
    });
    this.keyButton.addEventListener("click", () => {
      this.keyDialog.open(this.hasKey);
    });
    this.testButton.addEventListener("click", () => {
      this.testDialog.open();
    });
    required("rekey-button", HTMLButtonElement).addEventListener("click", () => {
      this.rekeyDialog.open();
    });
  }

  /** True while a re-key is being followed to its end. */
  public get running(): boolean {
    return this.rekeyDialog.running;
  }

  /** Opens Re-key Vault directly, as the notice about an unfinished re-key offers. */
  public rekey(): void {
    this.rekeyDialog.open();
  }

  /** Follows a running re-key again; false when none runs. */
  public resumeRekey(): Promise<boolean> {
    return this.rekeyDialog.resume();
  }

  /** Stays until a fresh key was shown and confirmed. */
  public warnUnconfirmedKey(): void {
    showNotice("unconfirmed-recovery-key", UNCONFIRMED_KEY, {
      label: "Replace Recovery Key…",
      run: (): void => {
        this.keyDialog.open(true);
      },
    });
  }

  public async refresh(): Promise<void> {
    const status: Status = await fetchStatus();
    this.minimumLength = status.minPasswordLength;
    this.showHasKey(status.hasRecoveryKey);
  }

  private showHasKey(hasKey: boolean): void {
    this.hasKey = hasKey;
    this.testButton.hidden = !hasKey;
    this.keyButton.textContent = hasKey ? "Replace Recovery Key…" : "Create Recovery Key…";
  }
}

/** The lock screen's "Forgot password?" form: the recovery key sets a new password, then unlocks. */
export class RecoverPanel {
  private readonly lockForm: HTMLFormElement;
  private readonly panel: HTMLFormElement = required("recover-form", HTMLFormElement);
  private readonly key: HTMLInputElement = required("recover-key", HTMLInputElement);
  private readonly password: HTMLInputElement = required("recover-new", HTMLInputElement);
  private readonly confirmation: HTMLInputElement = required("recover-confirm", HTMLInputElement);
  private readonly form: GuardedForm;
  private readonly onUnlocked: () => void;
  private minimumLength: number = 0;

  public constructor(lockForm: HTMLFormElement, onUnlocked: () => void) {
    this.lockForm = lockForm;
    this.onUnlocked = onUnlocked;
    this.form = new GuardedForm(
      {
        form: this.panel,
        fields: [this.key, this.password, this.confirmation],
        submit: required("recover-submit", HTMLButtonElement),
        error: required("recover-error", HTMLElement),
        hint: required("recover-hint", HTMLElement),
        check: (): PasswordCheck =>
          checkRecovery(
            this.key.value,
            this.password.value,
            this.confirmation.value,
            this.minimumLength,
          ),
        unauthorized: WRONG_KEY,
      },
      () => this.recover(),
    );
    this.installButtons();
  }

  /** Back to the password field, with every field emptied. */
  public reset(minimumLength: number): void {
    this.minimumLength = minimumLength;
    this.form.clear();
    this.panel.hidden = true;
    this.lockForm.hidden = false;
  }

  private installButtons(): void {
    required("forgot-button", HTMLButtonElement).addEventListener("click", () => {
      this.form.clear();
      this.lockForm.hidden = true;
      this.panel.hidden = false;
      this.key.focus();
    });
    required("recover-back", HTMLButtonElement).addEventListener("click", () => {
      this.reset(this.minimumLength);
    });
    groupOnChange(this.key);
  }

  private async recover(): Promise<void> {
    await recoverVault(this.key.value, this.password.value);
    await unlockKnowingly(this.password.value);
    this.form.clear();
    this.onUnlocked();
  }
}
