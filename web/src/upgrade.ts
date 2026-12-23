import { required } from "./dom.js";
import type { Status } from "./schema.js";

/** What the Upgrade Vault row of Settings › Vault shows. */
export type UpgradeRow = "hidden" | "offered" | "upgraded";

/** The answer to the Upgrade Vault question. */
export type UpgradeChoice = "backup" | "upgrade" | "cancel";

/** The server's reason for refusing what format 2 does not do yet. */
export const NOT_IN_FORMAT: string = "This is not available in this vault format yet.";

export const UPGRADED_NOTE: string =
  "Upgraded. Back up, repair and re-key are not available in this vault format yet.";

export const UPGRADED_MESSAGE: string = "Vault upgraded.";

/** The button of the question that gives each answer. */
const BUTTONS: Readonly<Record<UpgradeChoice, string>> = {
  backup: "upgrade-backup",
  upgrade: "upgrade-confirm",
  cancel: "upgrade-cancel",
};

const CHOICES: readonly UpgradeChoice[] = ["backup", "upgrade", "cancel"];

/**
 * Offered while a vault of format 1 is open and the prerelease opt-in is on; a vault of format 2
 * says why some vault actions are unavailable, opt-in or not.
 */
export function upgradeRow(
  status: Pick<Status, "unlocked" | "format2Preview" | "logFormat">,
): UpgradeRow {
  if (!status.unlocked) return "hidden";
  if (status.logFormat) return "upgraded";
  return status.format2Preview ? "offered" : "hidden";
}

/** The answer a closed question gives: Escape, or any value no button sets, cancels. */
export function upgradeChoice(returnValue: string): UpgradeChoice {
  return CHOICES.find((choice: UpgradeChoice) => choice === returnValue) ?? "cancel";
}

/** Each button of the question closes it with its answer. */
export function installUpgradeDialog(): void {
  const dialog: HTMLDialogElement = required("upgrade-dialog", HTMLDialogElement);
  for (const choice of CHOICES) {
    required(BUTTONS[choice], HTMLButtonElement).addEventListener("click", () => {
      dialog.close(choice);
    });
  }
}

/** Asks whether to back up first, upgrade or cancel. */
export function askUpgrade(): Promise<UpgradeChoice> {
  const dialog: HTMLDialogElement = required("upgrade-dialog", HTMLDialogElement);
  dialog.returnValue = "";
  dialog.showModal();
  required(BUTTONS.cancel, HTMLButtonElement).focus();
  return new Promise((resolve: (choice: UpgradeChoice) => void) => {
    dialog.addEventListener(
      "close",
      () => {
        resolve(upgradeChoice(dialog.returnValue));
      },
      { once: true },
    );
  });
}
