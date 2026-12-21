import { confirmHandoff, declineHandoff, fetchHandoff, fetchStatus, lockVault } from "./api.js";
import { Browser } from "./browser.js";
import { dismissHandoff, dismissImportDuplicates, installDialogs } from "./dialogs.js";
import { cloneTemplate, required } from "./dom.js";
import { askHandoff, HandoffPrompt } from "./explorer.js";
import {
  documentMediaPlaying,
  IdleLock,
  MINUTE_MILLISECONDS,
  repeatInWindow,
  startHeartbeat,
} from "./idle.js";
import { ExportMonitor, ImportMonitor } from "./imports.js";
import { installMenu } from "./menu.js";
import { shortcutName } from "./model.js";
import { Onboarding } from "./onboarding.js";
import { warnOneDriveVault } from "./onedrive.js";
import { CommandPalette, PALETTE_SHORTCUT } from "./palette.js";
import { loadPreferences, preferences } from "./preferences.js";
import { type HandoffOffer, parseStringList, type Status } from "./schema.js";
import {
  dismissRecoveryKey,
  type SecuritySettings,
  takeUnconfirmedRecoveryKey,
  warnStaleBackup,
} from "./security.js";
import { installSettings } from "./settings.js";
import { lockThenHide, ShareMonitor } from "./share.js";
import { shellShortcut } from "./shortcuts.js";
import { reportError, showNotice, showNoticesOnApp, showToast } from "./toast.js";
import { VaultCare } from "./vaultcare.js";
import { showVersion } from "./version.js";
import { Viewer } from "./viewer.js";

/** What the native window calls (src/window.rs): file drags, and items sent from Explorer. */
interface NativeBridge {
  dragEnter(): void;
  dragLeave(): void;
  drop(paths: unknown): void;
  handoff(): void;
}

declare global {
  interface Window {
    fortressNative?: NativeBridge;
  }
}

type Screen = "onboarding" | "lock" | "app";

const UNCONFIRMED_KEY =
  "The vault locked before you confirmed your new recovery key. Make another one now.";

class Shell {
  private readonly screens: Readonly<Record<Screen, HTMLElement>> = {
    onboarding: required("onboarding", HTMLElement),
    lock: required("lock", HTMLElement),
    app: required("app", HTMLElement),
  };
  private readonly viewer: Viewer = new Viewer();
  private readonly imports: ImportMonitor;
  private readonly handoffs: HandoffPrompt = new HandoffPrompt({
    fetchNext: fetchHandoff,
    ask: askHandoff,
    accept: async (offer: HandoffOffer): Promise<void> => {
      this.imports.follow(await confirmHandoff(offer.id), offer.paths);
    },
    decline: declineHandoff,
    refuse: (message: string): void => {
      showToast(message, "error");
    },
  });
  private readonly exports: ExportMonitor = new ExportMonitor();
  private readonly care: VaultCare = new VaultCare();
  private readonly shares: ShareMonitor;
  private readonly browser: Browser;
  private readonly palette: CommandPalette;
  private readonly onboarding: Onboarding;
  private readonly idle: IdleLock;
  private readonly security: SecuritySettings;

  public constructor(security: SecuritySettings) {
    this.security = security;
    // An import may end after an idle lock skipped its question: the locked vault lists nothing.
    this.imports = new ImportMonitor(() =>
      this.onApp() ? this.browser.reload() : Promise.resolve(),
    );
    this.shares = new ShareMonitor(() => this.browser.reload());
    this.browser = new Browser({
      viewer: this.viewer,
      imports: this.imports,
      exports: this.exports,
      shares: this.shares,
      onLock: (): void => {
        this.requestLock();
      },
    });
    this.palette = new CommandPalette(this.browser);
    this.idle = new IdleLock({
      onIdle: (): Promise<void> => this.lock(),
      onError: reportError,
      importRunning: (): boolean =>
        this.imports.running || this.exports.running || this.care.running || this.shares.running,
      mediaPlaying: documentMediaPlaying,
      visible: (): boolean => document.visibilityState === "visible",
      limit: (): number => preferences().autoLockMinutes * MINUTE_MILLISECONDS,
      now: (): number => Date.now(),
      repeat: repeatInWindow,
    });
    this.onboarding = new Onboarding(() => {
      void this.refresh().catch(reportError);
    });
  }

  public install(): void {
    document.addEventListener("keydown", (event: KeyboardEvent) => {
      this.handleKey(event);
    });
    // The app's own menus open first; Edge's would offer Save as, Print and Inspect.
    document.addEventListener("contextmenu", (event: MouseEvent) => {
      event.preventDefault();
    });
    window.fortressNative = this.nativeBridge();
    this.idle.install();
    startHeartbeat((): void => {
      void this.lockIfServerLocked().catch(reportError);
    }, repeatInWindow);
  }

  /** Shows the screen the vault state calls for: setup, lock or the browser. */
  public async refresh(): Promise<void> {
    const status = await fetchStatus();
    if (status.vaultPath === null || !status.initialized) {
      this.show("onboarding");
      this.onboarding.showWizard(status);
    } else if (!status.unlocked) {
      this.show("lock");
      this.onboarding.showLock(status);
    } else {
      this.show("app");
      await this.browser.reload();
      this.showNotices(status);
      void this.handoffs.open().catch(reportError);
    }
  }

  /** Warnings that stay on screen until dismissed or resolved. */
  private showNotices(status: Status): void {
    warnStaleBackup(status.staleBackup);
    warnOneDriveVault(status.vaultPath, status.oneDriveFolders);
    this.imports.setOneDriveFolders(status.oneDriveFolders);
    if (!takeUnconfirmedRecoveryKey()) return;
    showNotice("unconfirmed-recovery-key", UNCONFIRMED_KEY, {
      label: "Replace Recovery Key…",
      run: (): void => {
        this.security.replaceRecoveryKey();
      },
    });
  }

  private show(screen: Screen): void {
    for (const [name, element] of Object.entries(this.screens)) element.hidden = name !== screen;
    showNoticesOnApp(screen === "app");
    if (screen === "app") this.idle.start();
    else this.idle.stop();
  }

  private onApp(): boolean {
    return !this.screens.app.hidden;
  }

  private requestLock(): void {
    void this.lock().catch(reportError);
  }

  /** The server locks a vault whose window went silent (src/server.rs); show that here too. */
  private async lockIfServerLocked(): Promise<void> {
    const status = await fetchStatus();
    if (!status.unlocked && this.onApp()) await this.lock();
  }

  /** An import waiting for "Skip them?" skips them: the server cancels the question first. */
  private async lock(): Promise<void> {
    dismissImportDuplicates();
    this.handoffs.close();
    dismissHandoff();
    dismissRecoveryKey();
    this.viewer.close();
    this.browser.reset();
    try {
      // The share passphrase stays while the server refuses the lock: its package is still sealed.
      await lockThenHide(lockVault, () => {
        this.shares.dismiss();
      });
    } finally {
      // A refused lock (an import or export is running) keeps the app open: reload it and restart the idle timer.
      await this.refresh();
    }
  }

  private handleKey(event: KeyboardEvent): void {
    const shortcut = shellShortcut(event);
    if (shortcut !== null) {
      event.preventDefault();
      if (shortcut === "lock" && this.onApp()) this.requestLock();
      return;
    }
    if (!this.onApp()) return;
    // First: a question can open over the viewer, whose keys must not act behind it.
    if (document.querySelector("dialog[open]") !== null) return;
    if (this.viewer.isOpen) {
      this.viewer.handleKey(event);
      return;
    }
    if (shortcutName(event) === PALETTE_SHORTCUT) {
      event.preventDefault();
      this.palette.open();
      return;
    }
    this.browser.handleKey(event);
  }

  private nativeBridge(): NativeBridge {
    return {
      dragEnter: (): void => {
        if (this.onApp()) this.imports.setDragging(true, this.browser.dropTargetName());
      },
      dragLeave: (): void => {
        this.imports.setDragging(false, "");
      },
      drop: (paths: unknown): void => {
        this.imports.setDragging(false, "");
        if (this.onApp()) this.importDropped(paths);
      },
      handoff: (): void => {
        void this.handoffs.ask().catch(reportError);
      },
    };
  }

  private importDropped(paths: unknown): void {
    let dropped: string[];
    try {
      dropped = parseStringList(paths);
    } catch (error: unknown) {
      reportError(error);
      return;
    }
    this.browser.importPaths(dropped);
  }
}

function fillSlots(selector: string, templateId: string): void {
  for (const slot of document.querySelectorAll(selector)) slot.append(cloneTemplate(templateId));
}

/** Preferences first, so the browser opens in the saved view; the defaults if they fail. */
async function start(shell: Shell): Promise<void> {
  try {
    await loadPreferences();
  } catch (error: unknown) {
    reportError(error);
  }
  await shell.refresh();
}

function boot(): void {
  fillSlots("[data-logo]", "tpl-logo");
  fillSlots("[data-folder-art]", "tpl-folder-art");
  installMenu();
  installDialogs();
  showVersion();
  const shell = new Shell(installSettings());
  shell.install();
  void start(shell).catch(reportError);
}

boot();
