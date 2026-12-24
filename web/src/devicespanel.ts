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
  deviceDetail,
  deviceName,
  isRemovable,
  type PairingView,
  pairingView,
  syncLine,
} from "./devices.js";
import { confirmRemoveDevice } from "./dialogs.js";
import { button, element, nameElement, nameNodes, onSubmit, required, showMessage } from "./dom.js";
import { repeatInWindow } from "./idle.js";
import type { Device, DeviceList, SyncStatus } from "./schema.js";
import { errorMessage, reportError, showToast } from "./toast.js";
import { nowInSeconds } from "./vaultcare.js";

const PAIRING_POLL_MILLISECONDS: number = 1000;
const NOT_UPGRADED: string =
  "To use this vault on several PCs, first upgrade it in Settings, under Vault.";
const NOT_THE_CREATOR: string =
  "Only the PC that created the vault can add or remove PCs. If it is lost, run Re-key Vault here: this PC then takes over.";

/** The Devices section of Settings: the PCs that share this vault, and adding one. */
export class DevicesPanel {
  private readonly line: HTMLElement = required("sync-line", HTMLElement);
  private readonly rows: HTMLElement = required("device-list", HTMLElement);
  private readonly add: HTMLButtonElement = required("add-device-button", HTMLButtonElement);
  private readonly note: HTMLElement = required("devices-note", HTMLElement);
  private readonly relay: HTMLInputElement = required("relay-address", HTMLInputElement);
  private readonly relayError: HTMLElement = required("relay-error", HTMLElement);
  private readonly pairing: PairingDialog = new PairingDialog(() => {
    this.reload();
  });
  private list: DeviceList | null = null;
  private status: SyncStatus | null = null;

  public constructor() {
    this.add.addEventListener("click", () => {
      this.add.disabled = true;
      void this.pairing
        .open()
        .catch(reportError)
        .finally(() => {
          this.add.disabled = false;
        });
    });
    required("sync-now-button", HTMLButtonElement).addEventListener("click", () => {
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
    showMessage(this.note, upgraded ? "" : NOT_UPGRADED);
    if (!upgraded) return;
    [this.list, this.status] = await Promise.all([fetchDevices(), fetchSync()]);
    this.relay.value = this.list.relay ?? "";
    showMessage(this.relayError, "");
    this.render();
  }

  /** Follows the sync while the page polls it. */
  public show(status: SyncStatus): void {
    this.status = status;
    this.render();
  }

  private reload(): void {
    void this.refresh().catch(reportError);
  }

  private render(): void {
    const { list, status }: this = this;
    if (list === null || status === null) return;
    this.line.textContent = syncLine(status);
    this.add.hidden = !list.canManage;
    showMessage(this.note, list.canManage ? "" : NOT_THE_CREATOR);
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
    row.append(text);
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

/** The Add Device dialog: the code, then the number to compare, then how it ended. */
class PairingDialog {
  private readonly dialog: HTMLDialogElement = required("pair-dialog", HTMLDialogElement);
  private readonly codeStep: HTMLElement = required("pair-code-step", HTMLElement);
  private readonly code: HTMLTextAreaElement = required("pair-code", HTMLTextAreaElement);
  private readonly message: HTMLElement = required("pair-message", HTMLElement);
  private readonly name: HTMLElement = required("pair-name", HTMLElement);
  private readonly number: HTMLElement = required("pair-number", HTMLElement);
  private readonly accept: HTMLButtonElement = required("pair-accept", HTMLButtonElement);
  private readonly decline: HTMLButtonElement = required("pair-decline", HTMLButtonElement);
  private readonly closeButton: HTMLButtonElement = required("pair-close", HTMLButtonElement);
  private readonly onEnd: () => void;
  private view: PairingView | null = null;
  private stopPolling: (() => void) | null = null;

  public constructor(onEnd: () => void) {
    this.onEnd = onEnd;
    this.accept.addEventListener("click", () => {
      this.answer(true);
    });
    this.decline.addEventListener("click", () => {
      this.answer(false);
    });
    this.closeButton.addEventListener("click", () => {
      this.dialog.close();
    });
    required("pair-copy", HTMLButtonElement).addEventListener("click", () => {
      void navigator.clipboard
        .writeText(this.code.value)
        .then(() => {
          showToast("Code copied.");
        })
        .catch(reportError);
    });
    this.dialog.addEventListener("close", () => {
      this.end();
    });
  }

  public async open(): Promise<void> {
    this.code.value = await inviteDevice();
    this.view = null;
    this.show((await fetchSync()).pairing);
    this.dialog.showModal();
    this.stopPolling = repeatInWindow(() => {
      void this.poll().catch(reportError);
    }, PAIRING_POLL_MILLISECONDS);
  }

  private async poll(): Promise<void> {
    const { pairing }: SyncStatus = await fetchSync();
    if (this.dialog.open) this.show(pairing);
  }

  private show(pairing: SyncStatus["pairing"]): void {
    const view: PairingView = pairingView(pairing);
    const asked: boolean = view.number !== null;
    const wasAsked: boolean = (this.view?.number ?? null) !== null;
    this.view = view;
    this.codeStep.hidden = !view.code;
    if (this.message.textContent !== view.message) this.message.textContent = view.message;
    this.name.replaceChildren(...nameNodes(view.name ?? ""));
    this.name.hidden = view.name === null;
    this.number.textContent = view.number ?? "";
    this.number.hidden = !asked;
    this.accept.hidden = !asked;
    this.decline.hidden = !asked;
    this.closeButton.hidden = asked;
    // Once accepted, the PC is being added: too late to take the code back.
    this.closeButton.disabled = pairing.state === "sending";
    this.closeButton.textContent = view.ended ? "Done" : "Cancel";
    // The safe answer has the focus: Enter must not add a PC no one looked at.
    if (asked && !wasAsked) this.decline.focus();
    if (view.ended) this.stop();
  }

  private answer(accepted: boolean): void {
    const number: string | null = this.view?.number ?? null;
    if (number === null) return;
    void answerPairing(number, accepted)
      .then(() => this.poll())
      .catch(reportError);
  }

  private stop(): void {
    this.stopPolling?.();
    this.stopPolling = null;
  }

  /** Takes the code back, whether it was used or not: a vault without another PC then leaves the
   * network at once. */
  private end(): void {
    this.stop();
    this.code.value = "";
    this.view = null;
    void cancelPairing().then(this.onEnd).catch(reportError);
  }
}
