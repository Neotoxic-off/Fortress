import {
  copyLogin,
  deleteLogin,
  fetchLoginCode,
  fetchLogins,
  fetchPastPasswords,
  importLogins,
  pickPaths,
  revealLogin,
  wipeLoginExport,
} from "./api.js";
import { askUnlessDismissed, confirmDelete } from "./dialogs.js";
import { button, element, icon, nameElement, required, showMessage, type IconName } from "./dom.js";
import { editLogin } from "./logindialog.js";
import {
  type CopiedField,
  countLogins,
  describeLoginImport,
  describeSkipped,
  listLogins,
  type Login,
  loginAdvice,
  LOGIN_FILTERS,
  type LoginFilter,
  type LoginImport,
  type OneTimeCode,
  type PastPassword,
  spacedCode,
} from "./logins.js";
import { formatCount, type NodeId, paletteIndex, visibleText } from "./model.js";
import { isPaneShown, leavePane, showPane } from "./panes.js";
import { showDetail, tellApp } from "./phone.js";
import { reportError, showToast } from "./toast.js";

/** A secret on screen hides again after this long, or as soon as the window loses focus. */
const SHOWN_MILLISECONDS: number = 30_000;
const SECOND_MILLISECONDS: number = 1000;
const HIDDEN_TEXT: string = "••••••••••";
/** More rows than anyone reads would slow every key typed in the search. */
const MOST_LISTED: number = 500;
const HUE_COUNT: number = 6;
const COPIED: string = "Copied. It leaves the clipboard in 30 seconds.";
const FILTER_LABELS: Readonly<Record<LoginFilter, string>> = {
  all: "All",
  codes: "Codes",
  weak: "Weak",
  reused: "Reused",
};
const DAY: Intl.DateTimeFormat = new Intl.DateTimeFormat(undefined, { dateStyle: "medium" });
/** Whole characters, so a name that starts with an emoji keeps it. */
const CHARACTERS: Intl.Segmenter = new Intl.Segmenter();

function run(action: () => Promise<void>): () => void {
  return () => {
    action().catch(reportError);
  };
}

function iconButton(name: IconName, label: string, onClick: () => void): HTMLButtonElement {
  const created: HTMLButtonElement = button("round-button small", "", onClick);
  created.setAttribute("aria-label", label);
  created.title = label;
  created.append(icon(name));
  return created;
}

function monogram(login: Login): HTMLSpanElement {
  const name: string = login.title.trim().toUpperCase();
  const [first]: Intl.SegmentData[] = Array.from(CHARACTERS.segment(name));
  const tile: HTMLSpanElement = element("span", "login-monogram", first?.segment ?? "?");
  tile.dataset["hue"] = String(paletteIndex(login.id, HUE_COUNT));
  tile.setAttribute("aria-hidden", "true");
  return tile;
}

function fieldRow(label: string, value: HTMLElement, actions: readonly HTMLElement[]): HTMLElement {
  const row: HTMLDivElement = element("div", "login-row");
  const texts: HTMLDivElement = element("div", "login-row-texts");
  texts.append(element("span", "field-label", label), value);
  row.append(texts, ...actions);
  return row;
}

function copyButton(login: Login, field: CopiedField, label: string): HTMLButtonElement {
  return iconButton(
    "copy",
    label,
    run(async (): Promise<void> => {
      await copyLogin(login.id, field);
      showToast(COPIED);
    }),
  );
}

/** The passwords of the vault, in place of the files: a list, and the login chosen. */
export class PasswordsPage {
  private readonly opener: HTMLButtonElement = required("passwords-button", HTMLButtonElement);
  private readonly list: HTMLElement = required("logins-list", HTMLElement);
  private readonly detail: HTMLElement = required("login-detail", HTMLElement);
  private readonly search: HTMLInputElement = required("logins-search", HTMLInputElement);
  private readonly filters: HTMLElement = required("logins-filters", HTMLElement);
  private logins: readonly Login[] = [];
  private filter: LoginFilter = "all";
  private chosen: NodeId | null = null;
  /** Hides every secret on screen and stops their timers. */
  private hiding: AbortController = new AbortController();
  /** Secrets asked for and not shown yet. */
  private awaited: number = 0;
  /** Over once the vault locks: nothing asked before may show after. */
  private session: AbortController = new AbortController();

  public install(): void {
    this.opener.addEventListener(
      "click",
      run(async (): Promise<void> => {
        showPane("passwords");
        await this.reload();
      }),
    );
    this.search.addEventListener("input", () => {
      this.renderList();
    });
    required("login-new", HTMLButtonElement).addEventListener(
      "click",
      run(async (): Promise<void> => this.edit(null)),
    );
    required("logins-import", HTMLButtonElement).addEventListener(
      "click",
      run(async (): Promise<void> => this.importFile()),
    );
    window.addEventListener("blur", () => {
      // The Windows Hello prompt takes the focus while a secret is asked for.
      if (this.awaited === 0 && this.detail.childElementCount > 0) this.renderDetail();
    });
  }

  public get isOpen(): boolean {
    return isPaneShown("passwords");
  }

  /** Escape goes back to the files; Ctrl+F looks for a login. */
  public handleKey(event: KeyboardEvent): void {
    if (event.key === "Escape") {
      event.preventDefault();
      this.renderDetail();
      leavePane("passwords");
      this.opener.focus();
    } else if (event.key.toLowerCase() === "f" && event.ctrlKey) {
      event.preventDefault();
      this.search.focus();
    }
  }

  /** Leaves nothing of the logins on the page: the vault is locking. */
  public reset(): void {
    this.session.abort();
    this.session = new AbortController();
    this.logins = [];
    this.chosen = null;
    showDetail("passwords-view", false);
    this.filter = "all";
    this.search.value = "";
    this.hideSecrets();
    this.list.replaceChildren();
    this.detail.replaceChildren();
    leavePane("passwords");
  }

  /** Reads the logins again; the detail stays when its login did not change. */
  public async reload(): Promise<void> {
    if (!this.isOpen) return;
    const before: string = JSON.stringify(this.current());
    const { signal }: AbortController = this.session;
    const logins: Login[] = await fetchLogins();
    if (signal.aborted) return;
    this.logins = logins;
    this.renderList();
    if (this.detail.childElementCount === 0 || JSON.stringify(this.current()) !== before) {
      this.renderDetail();
    }
  }

  private current(): Login | null {
    return this.logins.find((login: Login) => login.id === this.chosen) ?? null;
  }

  private renderList(): void {
    this.renderFilters();
    const shown: Login[] = listLogins(this.logins, this.filter, this.search.value);
    const rows: HTMLElement[] = shown.slice(0, MOST_LISTED).map((login: Login) => this.row(login));
    if (shown.length > MOST_LISTED) {
      const rest: string = `The first ${String(MOST_LISTED)}. Search to find the others.`;
      rows.push(element("p", "fine-print", rest));
    }
    this.list.replaceChildren(...rows);
    required("logins-count", HTMLElement).textContent = formatCount(this.logins.length, "login");
    const none: HTMLElement = required("logins-none", HTMLElement);
    none.hidden = shown.length > 0 || this.logins.length === 0;
  }

  private renderFilters(): void {
    const chips: HTMLButtonElement[] = LOGIN_FILTERS.filter(
      (filter: LoginFilter) => filter === "all" || countLogins(this.logins, filter) > 0,
    ).map((filter: LoginFilter) => {
      const count: string = String(countLogins(this.logins, filter));
      const chip: HTMLButtonElement = button("chip", `${FILTER_LABELS[filter]} ${count}`, () => {
        this.filter = filter;
        this.renderList();
      });
      chip.setAttribute("aria-pressed", String(filter === this.filter));
      return chip;
    });
    this.filters.replaceChildren(...(this.logins.length === 0 ? [] : chips));
  }

  private row(login: Login): HTMLButtonElement {
    const row: HTMLButtonElement = button("login-item", "", () => {
      this.chosen = login.id;
      showDetail("passwords-view", true);
      this.renderList();
      this.renderDetail();
    });
    if (login.id === this.chosen) row.setAttribute("aria-current", "true");
    const texts: HTMLSpanElement = element("span", "login-row-texts");
    texts.append(
      nameElement("span", "login-item-title", login.title),
      nameElement("span", "login-item-detail", login.username || login.website),
    );
    row.append(monogram(login), texts);
    if (login.weak || login.reused) {
      const warning: SVGSVGElement = icon("warning", "icon login-warning");
      warning.removeAttribute("aria-hidden");
      warning.setAttribute("role", "img");
      warning.setAttribute("aria-label", "Weak or reused password");
      row.append(warning);
    }
    return row;
  }

  private hideSecrets(): void {
    this.hiding.abort();
    this.hiding = new AbortController();
  }

  private async asked<T>(secret: Promise<T>): Promise<T> {
    this.awaited += 1;
    try {
      return await secret;
    } finally {
      this.awaited -= 1;
    }
  }

  private renderDetail(): void {
    this.hideSecrets();
    const login: Login | null = this.current();
    this.detail.replaceChildren(...(login === null ? [this.placeholder()] : this.sheet(login)));
  }

  private placeholder(): HTMLElement {
    const empty: boolean = this.logins.length === 0;
    const texts: HTMLDivElement = element("div", "login-empty");
    texts.append(
      icon("key"),
      element("h2", "empty-title", empty ? "No Passwords Yet" : "Choose a Login"),
      element(
        "p",
        "empty-detail",
        empty
          ? "Add a login, or import those of your browser or another password manager."
          : "Its password stays hidden until you ask for it.",
      ),
    );
    return texts;
  }

  private sheet(login: Login): HTMLElement[] {
    const heading: HTMLElement = element("header", "login-heading");
    heading.append(monogram(login), nameElement("h2", "dialog-title", login.title));
    const advice: string = loginAdvice(login);
    return [
      heading,
      ...(advice === "" ? [] : [element("p", "login-advice", advice)]),
      this.rows(login),
      this.actions(login),
    ];
  }

  private rows(login: Login): HTMLElement {
    const card: HTMLElement = element("div", "login-card");
    if (login.username !== "") card.append(this.plainRow(login, "username", "User Name"));
    if (login.holds.includes("password")) card.append(this.secretRow(login, "password"));
    if (login.holds.includes("otp")) card.append(this.codeRow(login));
    if (login.website !== "") card.append(this.plainRow(login, "website", "Website"));
    if (login.holds.includes("notes")) card.append(this.secretRow(login, "notes"));
    return card;
  }

  private plainRow(login: Login, field: "username" | "website", label: string): HTMLElement {
    return fieldRow(label, nameElement("span", "login-value", login[field]), [
      copyButton(login, field, `Copy ${label}`),
    ]);
  }

  private secretRow(login: Login, field: "password" | "notes"): HTMLElement {
    const label: string = field === "password" ? "Password" : "Notes";
    const value: HTMLSpanElement = element("span", "login-value is-secret", HIDDEN_TEXT);
    const { signal }: AbortController = this.hiding;
    const toggle: HTMLButtonElement = iconButton(
      "eye",
      `Show ${label}`,
      run(async (): Promise<void> => {
        const hidden: boolean = value.textContent === HIDDEN_TEXT;
        const text: string = hidden ? await this.asked(revealLogin(login.id, field)) : HIDDEN_TEXT;
        if (signal.aborted) return;
        value.textContent = text;
        toggle.setAttribute("aria-pressed", String(hidden));
        if (hidden) this.hideLater(signal);
      }),
    );
    toggle.setAttribute("aria-pressed", "false");
    return fieldRow(label, value, [toggle, copyButton(login, field, `Copy ${label}`)]);
  }

  private hideLater(signal: AbortSignal): void {
    const timer: number = window.setTimeout(() => {
      this.renderDetail();
    }, SHOWN_MILLISECONDS);
    signal.addEventListener("abort", () => {
      window.clearTimeout(timer);
    });
  }

  private codeRow(login: Login): HTMLElement {
    const value: HTMLSpanElement = element("span", "login-value is-secret", HIDDEN_TEXT);
    const { signal }: AbortController = this.hiding;
    const show: HTMLButtonElement = iconButton(
      "eye",
      "Show Code",
      run(async (): Promise<void> => {
        const code: OneTimeCode = await this.asked(fetchLoginCode(login.id));
        if (signal.aborted) return;
        show.disabled = true;
        this.hideLater(signal);
        this.countDown(value, code, signal);
      }),
    );
    return fieldRow("One-Time Code", value, [show, copyButton(login, "code", "Copy Code")]);
  }

  /** The code with the seconds it still holds; it hides once they are over. */
  private countDown(value: HTMLElement, code: OneTimeCode, signal: AbortSignal): void {
    let left: number = code.remaining;
    const render = (): void => {
      const seconds: HTMLSpanElement = element("span", "login-seconds", `${String(left)} s`);
      value.replaceChildren(spacedCode(code.code), seconds);
    };
    render();
    const timer: number = window.setInterval(() => {
      left -= 1;
      if (left > 0) render();
      else this.renderDetail();
    }, SECOND_MILLISECONDS);
    signal.addEventListener("abort", () => {
      window.clearInterval(timer);
    });
  }

  private actions(login: Login): HTMLElement {
    const row: HTMLElement = element("div", "login-actions");
    const history: HTMLDivElement = element("div", "login-card");
    history.hidden = true;
    row.append(
      button(
        "button secondary small",
        "Edit…",
        run(async (): Promise<void> => this.edit(login)),
      ),
      button(
        "button secondary small",
        "Earlier Passwords",
        run(async (): Promise<void> => this.showPast(login, history)),
      ),
      element("span", "spacer"),
      button(
        "button danger small",
        "Delete…",
        run(async (): Promise<void> => this.remove(login)),
      ),
    );
    const foot: HTMLDivElement = element("div", "login-foot");
    const changed: string =
      login.passwordAt === null ? "" : `Password set ${DAY.format(login.passwordAt)}`;
    foot.append(row, history, element("p", "fine-print", changed));
    return foot;
  }

  private async showPast(login: Login, target: HTMLElement): Promise<void> {
    const { signal }: AbortController = this.hiding;
    const past: PastPassword[] = await this.asked(fetchPastPasswords(login.id));
    if (signal.aborted) return;
    const rows: HTMLElement[] = past.map((earlier: PastPassword) =>
      fieldRow(
        `Set ${DAY.format(earlier.at)}`,
        element("span", "login-value is-secret", earlier.password),
        [],
      ),
    );
    const none: HTMLElement = element("p", "login-row fine-print", "No earlier password.");
    target.replaceChildren(...(rows.length === 0 ? [none] : rows));
    target.hidden = false;
    this.hideLater(signal);
  }

  private async edit(login: Login | null): Promise<void> {
    const { signal }: AbortController = this.session;
    const saved: NodeId | null = await editLogin(login, signal);
    if (saved === null || signal.aborted) return;
    this.chosen = saved;
    await this.reload();
    this.renderDetail();
  }

  private async remove(login: Login): Promise<void> {
    if (!(await confirmDelete(`Delete “${visibleText(login.title)}”?`))) return;
    await deleteLogin(login.id);
    this.chosen = null;
    showDetail("passwords-view", false);
    await this.reload();
  }

  /** Imports an export of another password manager, then offers to erase it. */
  private async importFile(): Promise<void> {
    const { signal }: AbortController = this.session;
    const [path]: string[] = await pickPaths("logins");
    if (path === undefined || signal.aborted) return;
    try {
      const imported: LoginImport = await importLogins(path);
      await this.reload();
      showToast(describeLoginImport(imported));
      await this.offerErase(path, imported);
    } finally {
      tellApp("picked", JSON.stringify([path]));
    }
  }

  private async offerErase(path: string, imported: LoginImport): Promise<void> {
    // The vault may have locked during the import.
    if (!this.isOpen) return;
    showMessage(required("erase-export-skipped", HTMLElement), describeSkipped(imported));
    const erase: boolean | null = await askUnlessDismissed(
      "erase-export",
      "Erase the export file?",
    );
    if (erase !== true) return;
    await wipeLoginExport(path);
    showToast("Export file erased.");
  }
}
