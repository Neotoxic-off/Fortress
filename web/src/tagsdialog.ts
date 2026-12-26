import { button, element, required, showMessage } from "./dom.js";
import { visibleText } from "./model.js";
import { errorMessage } from "./toast.js";

export interface TagsRequest {
  readonly title: string;
  /** Every tag in use, then those every item has: read again after each change. */
  readonly tags: () => readonly string[];
  readonly chosen: () => ReadonlySet<string>;
  readonly change: (tag: string, on: boolean) => Promise<void>;
}

function tagChip(tag: string, on: boolean, toggle: () => void): HTMLButtonElement {
  const chip: HTMLButtonElement = button("chip", visibleText(tag), toggle);
  chip.setAttribute("aria-pressed", String(on));
  return chip;
}

/** Lets the user put tags on items and take them off; resolves once closed. */
export function editTags(request: TagsRequest): Promise<void> {
  const dialog: HTMLDialogElement = required("tags-dialog", HTMLDialogElement);
  const list: HTMLElement = required("tags-list", HTMLElement);
  const name: HTMLInputElement = required("tags-name", HTMLInputElement);
  const error: HTMLElement = required("tags-error", HTMLElement);
  const listening: AbortController = new AbortController();

  const render = (): void => {
    const chosen: ReadonlySet<string> = request.chosen();
    const chips: HTMLButtonElement[] = request.tags().map((tag: string) =>
      tagChip(tag, chosen.has(tag), () => {
        change(tag, !chosen.has(tag));
      }),
    );
    const hint: HTMLParagraphElement = element("p", "fine-print", "No tags yet.");
    list.replaceChildren(...(chips.length === 0 ? [hint] : chips));
  };
  const change = (tag: string, on: boolean): void => {
    showMessage(error, "");
    request
      .change(tag, on)
      .then(render)
      .catch((reason: unknown) => {
        showMessage(error, errorMessage(reason));
      });
  };
  const add = (): void => {
    const tag: string = name.value.trim();
    if (tag === "") return;
    name.value = "";
    change(tag, true);
  };

  required("tags-title", HTMLElement).textContent = request.title;
  name.value = "";
  showMessage(error, "");
  render();
  const { signal }: AbortController = listening;
  required("tags-form", HTMLFormElement).addEventListener(
    "submit",
    (event: SubmitEvent) => {
      event.preventDefault();
      add();
    },
    { signal },
  );
  required("tags-done", HTMLButtonElement).addEventListener(
    "click",
    () => {
      add();
      dialog.close();
    },
    { signal },
  );
  dialog.showModal();
  name.focus();
  return new Promise((resolve: () => void) => {
    dialog.addEventListener(
      "close",
      () => {
        listening.abort();
        resolve();
      },
      { once: true },
    );
  });
}
