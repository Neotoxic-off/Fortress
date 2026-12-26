import { element } from "./dom.js";

export const CODE_DIGITS: number = 6;

/** The digits of what was typed or pasted, such as "123 456". */
export function digitsOf(text: string): string {
  return text.replace(/\D/gu, "").slice(0, CODE_DIGITS);
}

/** Six cells over one field, so typing, pasting and screen readers all work as usual. */
export class CodeEntry {
  private readonly field: HTMLInputElement;
  private readonly cells: readonly HTMLElement[];

  /** `onFull` gets the digits as soon as the last one is there. */
  public constructor(field: HTMLInputElement, onFull: (digits: string) => void) {
    this.field = field;
    this.cells = Array.from({ length: CODE_DIGITS }, () => element("span", "code-cell"));
    for (const cell of this.cells) cell.setAttribute("aria-hidden", "true");
    field.after(...this.cells);
    field.addEventListener("input", () => {
      this.render();
      if (this.field.value.length === CODE_DIGITS) onFull(this.field.value);
    });
    this.render();
  }

  /** Empties the cells for another try. */
  public reset(): void {
    this.field.value = "";
    this.field.disabled = false;
    this.render();
    this.field.focus();
  }

  /** While the digits are being checked. */
  public hold(): void {
    this.field.disabled = true;
  }

  private render(): void {
    const digits: string = digitsOf(this.field.value);
    this.field.value = digits;
    this.cells.forEach((cell: HTMLElement, index: number) => {
      cell.textContent = digits[index] ?? "";
      cell.classList.toggle("is-next", index === Math.min(digits.length, CODE_DIGITS - 1));
    });
  }
}
