import { ApiError, createVault, openVault, pickPaths } from "./api.js";
import { unlockKnowingly } from "./dialogs.js";
import { onSubmit, required, showMessage } from "./dom.js";
import {
  checkPassword,
  hintWithStrength,
  joinPath,
  unlockControls,
  type UnlockControls,
  VAULT_FOLDER_NAME,
  type PasswordCheck,
} from "./model.js";
import { JoinStep } from "./joining.js";
import { onPhone } from "./phone.js";
import { isInOneDrive } from "./onedrive.js";
import type { Status } from "./schema.js";
import { RecoverPanel, showRecoveryKey } from "./security.js";
import { errorMessage, reportError } from "./toast.js";

type WizardStep = "welcome" | "missing" | "location" | "password" | "join";

const HTTP_UNAUTHORIZED: number = 401;

function onClick(id: string, action: () => void): void {
  required(id, HTMLButtonElement).addEventListener("click", action);
}

/** The setup wizard and the lock screen: everything before the vault is open. */
export class Onboarding {
  private readonly onReady: () => void;
  private readonly steps: Readonly<Record<WizardStep, HTMLElement>> = {
    welcome: required("step-welcome", HTMLElement),
    missing: required("step-missing", HTMLElement),
    location: required("step-location", HTMLElement),
    password: required("step-password", HTMLElement),
    join: required("step-join", HTMLElement),
  };
  private readonly stepFocus: Readonly<Record<WizardStep, HTMLElement>> = {
    welcome: required("welcome-start", HTMLButtonElement),
    missing: required("missing-retry", HTMLButtonElement),
    location: required("location-next", HTMLButtonElement),
    password: required("password-new", HTMLInputElement),
    join: required("join-use-code", HTMLButtonElement),
  };
  private readonly locationPath: HTMLElement = required("location-path", HTMLElement);
  private readonly locationError: HTMLElement = required("location-error", HTMLElement);
  private readonly oneDriveWarning: HTMLElement = required("location-onedrive", HTMLElement);
  private readonly passwordField: HTMLInputElement = required("password-new", HTMLInputElement);
  private readonly confirmField: HTMLInputElement = required("password-confirm", HTMLInputElement);
  private readonly passwordHint: HTMLElement = required("password-hint", HTMLElement);
  private readonly passwordMeter: HTMLElement = required("password-meter", HTMLElement);
  private readonly passwordError: HTMLElement = required("password-error", HTMLElement);
  private readonly submitButton: HTMLButtonElement = required("password-submit", HTMLButtonElement);
  private readonly lockPanel: HTMLFormElement = required("unlock-form", HTMLFormElement);
  private readonly unlockField: HTMLInputElement = required("unlock-password", HTMLInputElement);
  private readonly unlockButton: HTMLButtonElement = required("unlock-submit", HTMLButtonElement);
  private readonly unlockStatus: HTMLElement = required("unlock-status", HTMLElement);
  private unlocking: boolean = false;
  private readonly unlockError: HTMLElement = required("unlock-error", HTMLElement);
  private readonly lockPath: HTMLElement = required("lock-path", HTMLElement);
  private readonly welcomeBack: HTMLButtonElement = required("welcome-back", HTMLButtonElement);
  private readonly recoverPanel: RecoverPanel;
  private readonly joinStep: JoinStep;
  private location: string = "";
  private oneDriveFolders: readonly string[] = [];
  private minimumLength: number = 0;
  private busy: boolean = false;

  /** `onOtherVault` shows this wizard in place of the lock screen; `onReady` goes back. */
  public constructor(onReady: () => void, onOtherVault: () => void) {
    this.onReady = onReady;
    onClick("other-vault-button", onOtherVault);
    this.recoverPanel = new RecoverPanel(this.lockPanel, onReady);
    this.joinStep = new JoinStep(() => {
      this.showStep("welcome");
    }, onReady);
    this.installWelcome();
    this.installMissing();
    this.installLocation();
    this.installPassword();
    onSubmit(this.lockPanel, () => {
      void this.unlock().catch((error: unknown) => {
        this.unlockFailed(error);
      });
    });
  }

  public showWizard(status: Status): void {
    this.location = status.defaultLocation;
    this.oneDriveFolders = status.oneDriveFolders;
    this.minimumLength = status.minPasswordLength;
    this.renderLocation();
    showMessage(this.locationError, "");
    this.clearPasswords();
    this.joinStep.reset(status);
    this.welcomeBack.hidden = !status.initialized;
    this.showStep("welcome");
  }

  /** The vault opened last is not where it was: its drive may be unplugged. */
  public showMissing(status: Status): void {
    this.showWizard(status);
    required("missing-path", HTMLElement).textContent = status.vaultPath ?? "";
    this.showStep("missing");
  }

  public showLock(status: Status): void {
    this.lockPath.textContent = status.vaultPath ?? "";
    this.recoverPanel.reset(status.minPasswordLength);
    showMessage(this.unlockError, "");
    this.unlockField.value = "";
    this.unlockField.focus();
  }

  private installWelcome(): void {
    this.welcomeBack.addEventListener("click", this.onReady);
    onClick("welcome-start", () => {
      // The vault of the Android app has a single place, which no other app can open.
      if (onPhone()) this.askPassword();
      else this.showStep("location");
    });
    onClick("welcome-join", () => {
      this.joinStep.open();
      this.showStep("join");
    });
    onClick("welcome-open", () => {
      void this.openExisting().catch(reportError);
    });
  }

  private installMissing(): void {
    onClick("missing-retry", this.onReady);
    onClick("missing-open", () => {
      void this.openExisting().catch(reportError);
    });
    onClick("missing-setup", () => {
      this.showStep("welcome");
    });
  }

  private installLocation(): void {
    onClick("location-change", () => {
      void this.changeLocation().catch((error: unknown) => {
        showMessage(this.locationError, errorMessage(error));
      });
    });
    onClick("location-back", () => {
      this.showStep("welcome");
    });
    onClick("location-next", () => {
      this.askPassword();
    });
  }

  private askPassword(): void {
    this.clearPasswords();
    showMessage(this.passwordError, "");
    this.showStep("password");
  }

  private installPassword(): void {
    for (const field of [this.passwordField, this.confirmField]) {
      field.addEventListener("input", () => {
        this.renderCheck();
      });
    }
    onClick("password-back", () => {
      this.showStep(onPhone() ? "welcome" : "location");
    });
    onSubmit(required("password-form", HTMLFormElement), () => {
      void this.create().catch((error: unknown) => {
        showMessage(this.passwordError, errorMessage(error));
      });
    });
  }

  private showStep(step: WizardStep): void {
    for (const [name, section] of Object.entries(this.steps)) section.hidden = name !== step;
    this.stepFocus[step].focus();
  }

  private renderLocation(): void {
    this.locationPath.textContent = joinPath(this.location, VAULT_FOLDER_NAME);
    this.oneDriveWarning.hidden = !isInOneDrive(this.location, this.oneDriveFolders);
  }

  private async openExisting(): Promise<void> {
    const [path]: string[] = await pickPaths("location");
    if (path === undefined) return;
    await openVault(path);
    this.onReady();
  }

  private async changeLocation(): Promise<void> {
    showMessage(this.locationError, "");
    const [path]: string[] = await pickPaths("location");
    if (path === undefined) return;
    this.location = path;
    this.renderLocation();
  }

  private check(): PasswordCheck {
    return checkPassword(this.passwordField.value, this.confirmField.value, this.minimumLength);
  }

  private renderCheck(): void {
    const check: PasswordCheck = this.check();
    this.passwordHint.textContent = hintWithStrength(check);
    this.passwordMeter.style.setProperty("--ratio", String(check.strength));
    this.submitButton.disabled = this.busy || !check.ready;
  }

  private clearPasswords(): void {
    this.passwordField.value = "";
    this.confirmField.value = "";
    this.renderCheck();
  }

  private setBusy(busy: boolean): void {
    this.busy = busy;
    this.submitButton.classList.toggle("is-busy", busy);
    this.submitButton.setAttribute("aria-busy", String(busy));
    this.renderCheck();
  }

  private async create(): Promise<void> {
    if (this.busy || !this.check().ready) return;
    showMessage(this.passwordError, "");
    this.setBusy(true);
    try {
      const recoveryKey: string = await createVault(this.location, this.passwordField.value);
      this.clearPasswords();
      await showRecoveryKey(recoveryKey);
      this.onReady();
    } finally {
      this.setBusy(false);
    }
  }

  private async unlock(): Promise<void> {
    if (this.unlocking) return;
    showMessage(this.unlockError, "");
    this.setUnlocking(true);
    try {
      await unlockKnowingly(this.unlockField.value);
      this.unlockField.value = "";
      this.onReady();
    } finally {
      this.setUnlocking(false);
    }
  }

  /** Shows that the password is being checked, so a slow unlock is not taken for a missed click. */
  private setUnlocking(checking: boolean): void {
    this.unlocking = checking;
    const controls: UnlockControls = unlockControls(checking);
    this.unlockButton.disabled = controls.locked;
    this.unlockButton.classList.toggle("is-busy", controls.locked);
    this.unlockButton.setAttribute("aria-busy", String(controls.locked));
    this.unlockField.readOnly = controls.locked;
    showMessage(this.unlockStatus, controls.status);
  }

  private unlockFailed(error: unknown): void {
    const wrongPassword: boolean = error instanceof ApiError && error.status === HTTP_UNAUTHORIZED;
    showMessage(
      this.unlockError,
      wrongPassword ? "Wrong password. Try again." : errorMessage(error),
    );
    if (!wrongPassword) return;
    // Ends with the animation, whatever its length, and at once when motion is off.
    this.lockPanel.classList.add("is-shaking");
    const shaking: Promise<Animation>[] = this.lockPanel
      .getAnimations()
      .map((animation: Animation) => animation.finished);
    void Promise.allSettled(shaking).then(() => {
      this.lockPanel.classList.remove("is-shaking");
    });
    this.unlockField.select();
  }
}
