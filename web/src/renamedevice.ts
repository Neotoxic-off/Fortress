import { renameDevice } from "./api.js";
import { onSubmit, required, setBusy, showMessage } from "./dom.js";
import type { Device } from "./schema.js";
import { errorMessage } from "./toast.js";

/** Asks for the name a PC has on every PC of the vault. */
export class RenameDeviceDialog {
  private readonly dialog: HTMLDialogElement = required("rename-device-dialog", HTMLDialogElement);
  private readonly name: HTMLInputElement = required("rename-device-name", HTMLInputElement);
  private readonly error: HTMLElement = required("rename-device-error", HTMLElement);
  private readonly submit: HTMLButtonElement = required("rename-device-submit", HTMLButtonElement);
  private device: Device | null = null;
  private onRenamed: () => void = (): void => undefined;

  public constructor() {
    onSubmit(required("rename-device-form", HTMLFormElement), () => {
      void this.save();
    });
    required("rename-device-cancel", HTMLButtonElement).addEventListener("click", () => {
      this.dialog.close();
    });
    this.dialog.addEventListener("close", () => {
      this.device = null;
      this.name.value = "";
    });
  }

  public open(device: Device, onRenamed: () => void): void {
    this.device = device;
    this.onRenamed = onRenamed;
    this.name.value = device.name ?? "";
    showMessage(this.error, "");
    this.dialog.showModal();
    this.name.select();
  }

  private async save(): Promise<void> {
    const { device }: this = this;
    if (device === null) return;
    showMessage(this.error, "");
    setBusy(this.submit, true);
    try {
      await renameDevice(device.id, this.name.value.trim());
      this.dialog.close();
      this.onRenamed();
    } catch (error: unknown) {
      showMessage(this.error, errorMessage(error));
    } finally {
      setBusy(this.submit, false);
    }
  }
}
