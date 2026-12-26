import {
  answerPairing,
  cancelPairing,
  chooseRelay,
  fetchDevices,
  fetchStatus,
  fetchSync,
  inviteDevice,
  removeDevice,
  syncNow,
} from "./api.js";
import {
  arrivalLine,
  deviceDetail,
  deviceName,
  isRemovable,
  type PairingStep,
  type PairingView,
  pairingView,
  syncLine,
} from "./devices.js";
import { CodeEntry } from "./codeentry.js";
import { confirmRemoveDevice } from "./dialogs.js";
import {
  button,
  element,
  icon,
  nameElement,
  nameNodes,
  onSubmit,
  required,
  showMessage,
} from "./dom.js";
import { repeatInWindow } from "./idle.js";
import type { Device, DeviceList, SyncStatus } from "./schema.js";
import { errorMessage, reportError, showToast } from "./toast.js";
import { nowInSeconds } from "./vaultcare.js";

const PAIRING_POLL_MILLISECONDS: number = 1000;
const CLOSE_LABELS: Readonly<Record<PairingStep, string>> = {
  waiting: "Cancel",
  asking: "Cancel",
  sending: "Cancel",
  added: "Done",
  failed: "Close",
};
const NOT_THE_CREATOR: string =
  "Only the PC that created the vault can add or remove PCs. If it is lost, run Re-key Vault here: this PC then takes over.";

function setBusy(target: HTMLButtonElement, busy: boolean): void {
  target.disabled = busy;
  target.classList.toggle("is-busy", busy);
  target.setAttribute("aria-busy", String(busy));
}

/** The Devices section of Settings: the PCs that share this vault, and adding one. */
export class DevicesPanel {
  private readonly line: HTMLElement = required("sync-line", HTMLElement);
  private readonly rows: HTMLElement = required("device-list", HTMLElement);
  private readonly add: HTMLButtonElement = required("add-device-button", HTMLButtonElement);
  private readonly syncNow: HTMLButtonElement = required("sync-now-button", HTMLButtonElement);
  private readonly note: HTMLElement = required("devices-note", HTMLElement);
  private readonly relay: HTMLInputElement = required("relay-address", HTMLInputElement);
  private readonly relayError: HTMLElement = required("relay-error", HTMLElement);
  private readonly pairing: PairingDialog = new PairingDialog(() => {
    this.reload();
  });
  private list: DeviceList | null = null;
  private status: SyncStatus | null = null;
  /** What the rows say now. */
  private shown: string = "";

  public constructor() {
    this.add.addEventListener("click", () => {
      setBusy(this.add, true);
      void this.pairing
        .open()
        .catch(reportError)
        .finally(() => {
          setBusy(this.add, false);
        });
    });
    required("devices-upgrade-button", HTMLButtonElement).addEventListener("click", () => {
      required("upgrade-vault-button", HTMLButtonElement).click();
    });
    this.syncNow.addEventListener("click", () => {
      void syncNow().catch(reportError);
    });
    onSubmit(required("relay-form", HTMLFormElement), () => {
      void this.saveRelay().catch((error: unknown) => {
        showMessage(this.relayError, errorMessage(error));
      });
    });
  }

  /** Reads the list again; a vault of format 1 cannot have other devices. */
  public async refresh(): Promise<void> {
    const upgraded: boolean = (await fetchStatus()).logFormat;
    required("devices-content", HTMLElement).hidden = !upgraded;
    required("devices-upgrade", HTMLElement).hidden = upgraded;
    showMessage(this.note, "");
    if (!upgraded) return;
    [this.list, this.status] = await Promise.all([fetchDevices(), fetchSync()]);
    this.relay.value = this.list.relay ?? "";
    showMessage(this.relayError, "");
    this.render();
  }

  /** Follows the sync while the page polls it. */
  public show(status: SyncStatus): void {
    this.status = status;
    showMessage(required("sync-notice", HTMLElement), arrivalLine(status));
    this.render();
  }

  /** `refresh`, from a place that cannot wait for it. */
  public reload(): void {
    void this.refresh().catch(reportError);
  }

  private render(): void {
    const { list, status }: this = this;
    if (list === null || status === null) return;
    this.line.textContent = syncLine(status);
    this.syncNow.hidden = !status.on;
    this.add.hidden = !list.canManage;
    showMessage(this.note, list.canManage ? "" : NOT_THE_CREATOR);
    const shown: string = JSON.stringify([
      list,
      list.devices.map((device: Device) => deviceDetail(device, status, nowInSeconds())),
    ]);
    // Rows replaced under the pointer would lose its click.
    if (shown === this.shown) return;
    this.shown = shown;
    // A focused Remove button keeps its focus while only the times change.
    const focused: string | null = document.activeElement?.getAttribute("data-device") ?? null;
    this.rows.replaceChildren(
      ...list.devices.map((device: Device) => this.row(device, list.canManage, status)),
    );
    if (focused === null) return;
    this.rows.querySelector<HTMLButtonElement>(`[data-device="${CSS.escape(focused)}"]`)?.focus();
  }

  private row(device: Device, canManage: boolean, status: SyncStatus): HTMLElement {
    const row: HTMLDivElement = element("div", "settings-row");
    const text: HTMLDivElement = element("div", "settings-row-text");
    const detail: string = deviceDetail(device, status, nowInSeconds());
    text.append(
      nameElement("p", "settings-row-title", deviceName(device)),
      element("p", "settings-row-detail", detail),
    );
    row.append(icon("laptop", "icon device-icon"), text);
    if (isRemovable(device, canManage)) {
      const control: HTMLDivElement = element("div", "settings-control");
      const remove: HTMLButtonElement = button("button secondary", "Remove…", () => {
        void this.remove(device).catch(reportError);
      });
      remove.dataset["device"] = device.id;
      control.append(remove);
      row.append(control);
    }
    return row;
  }

  private async remove(device: Device): Promise<void> {
    if (!(await confirmRemoveDevice(`Remove “${deviceName(device)}”?`))) return;
    await removeDevice(device.id);
    await this.refresh();
  }

  private async saveRelay(): Promise<void> {
    showMessage(this.relayError, "");
    const address: string = this.relay.value.trim();
    await chooseRelay(address === "" ? null : address);
    showToast(address === "" ? "Using the public relays." : "Using your relay.");
  }
}

/** The Add a PC dialog: what to do on the other PC, then the code it shows, then how it ended. */
class PairingDialog {
  private readonly dialog: HTMLDialogElement = required("pair-dialog", HTMLDialogElement);
  private readonly title: HTMLElement = required("pair-title", HTMLElement);
  private readonly message: HTMLElement = required("pair-message", HTMLElement);
  private readonly name: HTMLElement = required("pair-name", HTMLElement);
  private readonly error: HTMLElement = required("pair-error", HTMLElement);
  private readonly decline: HTMLButtonElement = required("pair-decline", HTMLButtonElement);
  private readonly retry: HTMLButtonElement = required("pair-retry", HTMLButtonElement);
  private readonly closeButton: HTMLButtonElement = required("pair-close", HTMLButtonElement);
  private readonly parts: readonly HTMLElement[] = Array.from(
    this.dialog.querySelectorAll<HTMLElement>("[data-step]"),
  );
  private readonly digits: CodeEntry = new CodeEntry(
    required("pair-digits", HTMLInputElement),
    (digits: string) => {
      void this.enter(digits);
    },
  );
  private readonly onEnd: () => void;
  private code: string = "";
  private step: PairingStep | null = null;
  private stopPolling: (() => void) | null = null;
  /** Counts the times the dialog closed, so a code that comes after that is taken back. */
  private closings: number = 0;

  public constructor(onEnd: () => void) {
    this.onEnd = onEnd;
    this.decline.addEventListener("click", () => {
      void answerPairing(null)
        .then(() => this.poll())
        .catch(reportError);
    });
    this.retry.addEventListener("click", () => {
      void this.tryAgain().catch(reportError);
    });
    this.closeButton.addEventListener("click", () => {
      this.dialog.close();
    });
    required("pair-copy", HTMLButtonElement).addEventListener("click", () => {
      void navigator.clipboard
        .writeText(this.code)
        .then(() => {
          showToast("Invitation copied. Paste it on the other PC.");
        })
        .catch(reportError);
    });
    this.dialog.addEventListener("close", () => {
      this.end();
    });
  }

  public async open(): Promise<void> {
    if (await this.invite()) this.dialog.showModal();
  }

  /** False when the dialog closed meanwhile. */
  private async invite(): Promise<boolean> {
    const closings: number = this.closings;
    const code: string = await inviteDevice();
    let sync: SyncStatus;
    try {
      sync = await fetchSync();
    } catch (error: unknown) {
      await cancelPairing();
      throw error;
    }
    if (closings !== this.closings) {
      await cancelPairing();
      return false;
    }
    this.code = code;
    this.step = null;
    this.show(sync.pairing);
    this.stop();
    this.stopPolling = repeatInWindow(() => {
      void this.poll().catch(reportError);
    }, PAIRING_POLL_MILLISECONDS);
    return true;
  }

  /** Only when the user asks: a code made again by itself would let a stranger guess on. */
  private async tryAgain(): Promise<void> {
    setBusy(this.retry, true);
    try {
      if (await this.invite()) this.closeButton.focus();
    } finally {
      setBusy(this.retry, false);
    }
  }

  private async poll(): Promise<void> {
    const { pairing }: SyncStatus = await fetchSync();
    if (this.dialog.open) this.show(pairing);
  }

  private show(pairing: SyncStatus["pairing"]): void {
    const view: PairingView = pairingView(pairing);
    if (view.step === this.step) return;
    this.step = view.step;
    this.dialog.dataset["shown"] = view.step;
    this.title.textContent = view.title;
    this.message.textContent = view.message;
    this.name.replaceChildren(...nameNodes(view.name ?? ""));
    this.name.hidden = view.name === null;
    showMessage(this.error, "");
    for (const part of this.parts) part.hidden = part.dataset["step"] !== view.step;
    this.closeButton.hidden = view.step === "asking";
    this.closeButton.textContent = CLOSE_LABELS[view.step];
    this.closeButton.classList.toggle("primary", view.step === "added");
    this.closeButton.classList.toggle("secondary", view.step !== "added");
    // The digits are gone, and the focus with them.
    if (view.step === "asking") this.digits.reset();
    else if (view.step !== "waiting" && this.dialog.open) this.closeButton.focus();
    if (view.step === "added" || view.step === "failed") this.stop();
  }

  private async enter(digits: string): Promise<void> {
    this.digits.hold();
    showMessage(this.error, "");
    try {
      await answerPairing(digits);
    } catch (error: unknown) {
      this.digits.reset();
      showMessage(this.error, errorMessage(error));
    }
    await this.poll().catch(reportError);
  }

  private stop(): void {
    this.stopPolling?.();
    this.stopPolling = null;
  }

  /** Takes the code back, whether it was used or not: a vault without another PC then leaves the
   * network at once. */
  private end(): void {
    this.stop();
    this.closings += 1;
    this.code = "";
    void cancelPairing().then(this.onEnd).catch(reportError);
  }
}
