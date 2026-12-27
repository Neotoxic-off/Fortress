import { element, required, showMessage, showProgress } from "./dom.js";
import { formatCount } from "./model.js";
import type { SyncStatus, Transfer } from "./schema.js";
import { progressLine } from "./syncprogress.js";

/** One way files go: how many are left, a bar, and the time left. */
class TransferMeter {
  public readonly block: HTMLElement = element("div", "sync-transfer");
  private readonly label: string;
  private readonly files: HTMLElement = element("p", "fine-print");
  private readonly fill: HTMLElement = element("div", "meter-fill");
  /** Not announced, as it changes every few seconds. */
  private readonly detail: HTMLElement = element("p", "fine-print");
  private readonly bar: HTMLElement = element("div", "meter");

  public constructor(label: string) {
    this.label = label;
    this.files.setAttribute("role", "status");
    this.fill.setAttribute("role", "progressbar");
    this.fill.setAttribute("aria-label", label);
    this.bar.append(this.fill);
    this.block.append(this.files, this.bar, this.detail);
  }

  public show(transfer: Transfer, secondsLeft: number | null): void {
    this.block.hidden = transfer.filesLeft === 0;
    if (this.block.hidden) return;
    const line: string = `${this.label}: ${formatCount(transfer.filesLeft, "file")}`;
    if (this.files.textContent !== line) this.files.textContent = line;
    // Another PC tells the bytes of what it receives: never divide by its zero.
    this.bar.hidden = transfer.bytesTotal === 0;
    showMessage(this.detail, this.bar.hidden ? "" : progressLine(transfer, secondsLeft));
    if (!this.bar.hidden) showProgress(this.fill, 1 - transfer.bytesLeft / transfer.bytesTotal);
  }
}

/** What is still to go from and to the other PCs. */
export class SyncNotice {
  private readonly place: HTMLElement;
  private readonly receiving: TransferMeter = new TransferMeter("Still to arrive");
  private readonly sending: TransferMeter = new TransferMeter("Still to send");

  public constructor(id: string) {
    this.place = required(id, HTMLElement);
    this.place.append(this.receiving.block, this.sending.block);
  }

  public show(status: SyncStatus, arrivesIn: number | null, sentIn: number | null): void {
    this.place.hidden = status.receiving.filesLeft === 0 && status.sending.filesLeft === 0;
    this.receiving.show(status.receiving, arrivesIn);
    this.sending.show(status.sending, sentIn);
  }
}
