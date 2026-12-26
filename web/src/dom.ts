import { nameParts, type NamePart } from "./model.js";

const SVG_NS: "http://www.w3.org/2000/svg" = "http://www.w3.org/2000/svg";

/** Symbols of the sprite in index.html, each with the id `i-<name>`. */
export type IconName =
  | "all"
  | "arrow-right"
  | "audio"
  | "back"
  | "check"
  | "close"
  | "copy"
  | "documents"
  | "download"
  | "export"
  | "eye"
  | "file"
  | "folder"
  | "folder-plus"
  | "forward"
  | "key"
  | "laptop"
  | "lock"
  | "move"
  | "open"
  | "package"
  | "people"
  | "photos"
  | "play"
  | "plus"
  | "rename"
  | "search"
  | "settings"
  | "star"
  | "tag"
  | "trash"
  | "videos"
  | "warning";

type ElementType<T extends Element> = abstract new () => T;

export function element<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className: string = "",
  text: string = "",
): HTMLElementTagNameMap[K] {
  const created: HTMLElementTagNameMap[K] = document.createElement(tag);
  if (className !== "") created.className = className;
  if (text !== "") created.textContent = text;
  return created;
}

/** A name as nodes: each character that could disguise it shows as its code, muted. */
export function nameNodes(name: string): Node[] {
  return nameParts(name).map((part: NamePart) =>
    part.code ? element("span", "name-code", part.text) : document.createTextNode(part.text),
  );
}

/** Like `element` with a name as its text, see `nameNodes`. */
export function nameElement<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className: string,
  name: string,
): HTMLElementTagNameMap[K] {
  const created: HTMLElementTagNameMap[K] = element(tag, className);
  created.append(...nameNodes(name));
  return created;
}

export function button(className: string, label: string, onClick: () => void): HTMLButtonElement {
  const created: HTMLButtonElement = element("button", className, label);
  created.type = "button";
  created.addEventListener("click", onClick);
  return created;
}

export function icon(name: IconName, className: string = "icon"): SVGSVGElement {
  const svg: SVGSVGElement = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("class", className);
  svg.setAttribute("aria-hidden", "true");
  const use: SVGUseElement = document.createElementNS(SVG_NS, "use");
  use.setAttribute("href", `#i-${name}`);
  svg.append(use);
  return svg;
}

/** The element with this id, which the page must contain with this type. */
export function required<T extends Element>(id: string, type: ElementType<T>): T {
  const found: HTMLElement | null = document.getElementById(id);
  if (!(found instanceof type)) throw new Error(`The page has no #${id} of the expected type.`);
  return found;
}

export function cloneTemplate(id: string): DocumentFragment {
  return document.importNode(required(id, HTMLTemplateElement).content, true);
}

/** Shows `message` in an error line, or hides the line when it is empty. */
export function showMessage(target: HTMLElement, message: string): void {
  target.textContent = message;
  target.hidden = message === "";
}

/** Shows that what the button started is under way. */
export function setBusy(target: HTMLButtonElement, busy: boolean): void {
  target.disabled = busy;
  target.classList.toggle("is-busy", busy);
  target.setAttribute("aria-busy", String(busy));
}

/** Runs `action` instead of submitting the form. */
export function onSubmit(form: HTMLFormElement, action: () => void): void {
  form.addEventListener("submit", (event: SubmitEvent) => {
    event.preventDefault();
    action();
  });
}

/** True while focus is in a field where keys type text. */
export function isTyping(target: EventTarget | null): boolean {
  return (
    target instanceof HTMLInputElement ||
    target instanceof HTMLTextAreaElement ||
    (target instanceof HTMLElement && target.isContentEditable)
  );
}

/** Fills a progress bar up to `ratio`, from 0 to 1. */
export function showProgress(fill: HTMLElement, ratio: number): void {
  fill.style.setProperty("--ratio", String(ratio));
  fill.setAttribute("aria-valuenow", String(Math.round(ratio * 100)));
}

/** The family of the font a preview shows. */
export const PREVIEW_FONT: string = "fortress-preview";

export function forgetPreviewFont(): void {
  for (const known of Array.from(document.fonts)) {
    if (known.family === PREVIEW_FONT) document.fonts.delete(known);
  }
}
