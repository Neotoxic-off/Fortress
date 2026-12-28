import {
  chooseRelay,
  fetchDevices,
  fetchStatus,
  fetchSync,
  inviteDevice,
  removeDevice,
  syncNow,
} from "./api.js";
import {
  canChangeOthers,
  deviceDetail,
  deviceName,
  isRemovable,
  isRenamable,
  pairingView,
  syncLine,
} from "./devices.js";
import { confirmRemoveDevice } from "./dialogs.js";
import {
  button,
  element,
  icon,
  nameElement,
  onSubmit,
  required,
  setBusy,
  showMessage,
} from "./dom.js";
import type { PairingDialog, PairingTarget } from "./pairing.js";
import type { Device, DeviceList, PairingState, SyncStatus } from "./schema.js";
import { RenameDeviceDialog } from "./renamedevice.js";
import { SyncNotice } from "./syncnotice.js";
import { TimeEstimate } from "./syncprogress.js";
import { errorMessage, reportError, showToast } from "./toast.js";
import { nowInSeconds } from "./vaultcare.js";

const NOT_THE_CREATOR: string =
  "Only the device that created the vault can add devices. If it is lost, run Re-key Vault here: this device then takes over.";

/** The Devices section of Settings: the PCs that share this vault, and adding one. */
export class DevicesPanel {
  private readonly line: HTMLElement = required("sync-line", HTMLElement);
  private readonly rows: HTMLElement = required("device-list", HTMLElement);
  private readonly removed: HTMLElement = required("removed-devices", HTMLElement);
  private readonly removedRows: HTMLElement = required("removed-device-list", HTMLElement);
  private readonly add: HTMLButtonElement = required("add-device-button", HTMLButtonElement);
  private readonly syncNow: HTMLButtonElement = required("sync-now-button", HTMLButtonElement);
  private readonly note: HTMLElement = required("devices-note", HTMLElement);
  private readonly relay: HTMLInputElement = required("relay-address", HTMLInputElement);
  private readonly relayError: HTMLElement = required("relay-error", HTMLElement);
  /** The sidebar gives way to the menu of Settings, so each has one. */
  private readonly notices: readonly SyncNotice[] = [
    new SyncNotice("sync-notice"),
    new SyncNotice("settings-sync-notice"),
  ];
  private readonly arrival: TimeEstimate = new TimeEstimate();
  private readonly departure: TimeEstimate = new TimeEstimate();
  private readonly renaming: RenameDeviceDialog = new RenameDeviceDialog();
  private readonly pairing: PairingDialog;
  private readonly target: PairingTarget = {
    kind: "pc",
    space: null,
    invite: inviteDevice,
    view: (pairing: PairingState) => pairingView(pairing),
    copied: "Invitation copied. Paste it on the other device.",
    onEnd: (): void => {
      this.reload();
    },
  };
  private list: DeviceList | null = null;
  private status: SyncStatus | null = null;
  /** What the rows say now. */
  private shown: string = "";

  public constructor(pairing: PairingDialog) {
    this.pairing = pairing;
    this.add.addEventListener("click", () => {
      setBusy(this.add, true);
      void this.pairing
        .open(this.target)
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
    const now: number = nowInSeconds();
    const arrivesIn: number | null = this.arrival.update(status.receiving, now);
    const sentIn: number | null = this.departure.update(status.sending, now);
    for (const notice of this.notices) notice.show(status, arrivesIn, sentIn);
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
    // A focused button keeps its focus while only the times change.
    const focused: string | null = document.activeElement?.getAttribute("data-device") ?? null;
    const mayChange: boolean = canChangeOthers(list.devices);
    const rowsOf = (areOut: boolean): HTMLElement[] =>
      list.devices
        .filter((device: Device) => (device.standing === "removed") === areOut)
        .map((device: Device) => this.row(device, mayChange, status));
    const out: HTMLElement[] = rowsOf(true);
    this.rows.replaceChildren(...rowsOf(false));
    this.removedRows.replaceChildren(...out);
    this.removed.hidden = out.length === 0;
    if (focused === null) return;
    this.rows.querySelector<HTMLButtonElement>(`[data-device="${CSS.escape(focused)}"]`)?.focus();
  }

  private row(device: Device, mayChange: boolean, status: SyncStatus): HTMLElement {
    const row: HTMLDivElement = element("div", "settings-row");
    const text: HTMLDivElement = element("div", "settings-row-text");
    const detail: string = deviceDetail(device, status, nowInSeconds());
    text.append(
      nameElement("p", "settings-row-title", deviceName(device)),
      element("p", "settings-row-detail", detail),
    );
    row.append(icon("laptop", "icon device-icon"), text);
    const control: HTMLDivElement = element("div", "settings-control");
    const act = (label: string, action: () => void): void => {
      const choice: HTMLButtonElement = button("button secondary", label, action);
      choice.dataset["device"] = `${label} ${device.id}`;
      control.append(choice);
    };
    if (isRenamable(device, mayChange)) {
      act("Rename…", () => {
        this.renaming.open(device, () => {
          this.reload();
        });
      });
    }
    if (isRemovable(device, mayChange)) {
      act("Remove…", () => {
        void this.remove(device).catch(reportError);
      });
    }
    if (control.childElementCount > 0) row.append(control);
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
