import {
  confirmHandoff,
  declineHandoff,
  fetchHandoff,
  fetchNodes,
  fetchStatus,
  fetchSync,
  lockVault,
  reportMediaPlaying,
} from "./api.js";
import { Browser } from "./browser.js";
import { dismissHandoff, dismissQuestions, installDialogs } from "./dialogs.js";
import { cloneTemplate, isTyping, required } from "./dom.js";
import {
  afterFirstImportNote,
  askHandoff,
  HandoffPrompt,
  leftOutMessage,
  showMenuOff,
} from "./explorer.js";
import {
  documentMediaPlaying,
  IdleLock,
  MINUTE_MILLISECONDS,
  repeatInWindow,
  startHeartbeat,
} from "./idle.js";
import { ExportMonitor, firstImportAgreed, ImportMonitor } from "./imports.js";
import { closeMenu, installMenu } from "./menu.js";
import { type FileNode, isFile, shortcutName, startScreen } from "./model.js";
import { Onboarding } from "./onboarding.js";
import { PairingDialog } from "./pairing.js";
import { warnOneDriveVault } from "./onedrive.js";
import { CommandPalette, PALETTE_SHORTCUT } from "./palette.js";
import { PasswordsPage } from "./passwords.js";
import { installPanes, isPaneShown, leavePane, showPane } from "./panes.js";
import {
  closeTopDialog,
  firstToClose,
  keepAwake,
  PhoneTabs,
  pressBackOfStep,
  showDetail,
  showGround,
  useWordsOfPhone,
} from "./phone.js";
import { loadPreferences, preferences } from "./preferences.js";
import { dismissReauth, installReauth } from "./reauth.js";
import {
  type HandoffItem,
  type HandoffOffer,
  type HandoffStarted,
  parseStringList,
  type SharedFolder,
  type Status,
  type SyncStatus,
} from "./schema.js";
import {
  dismissRecoveryKey,
  type SecuritySettings,
  takeUnconfirmedRecoveryKey,
  warnStaleBackup,
} from "./security.js";
import { onLookChange, SettingsPage } from "./settings.js";
import { lockThenHide, ShareMonitor } from "./share.js";
import { SharedFolders } from "./sharedfolders.js";
import { shellShortcut, type ShellShortcut } from "./shortcuts.js";
import { SyncWatch } from "./syncwatch.js";
import { applyBackgroundMotion } from "./theme.js";
import { applyLook } from "./look.js";
import { sceneOf } from "./scenes.js";
import { SceneStage } from "./stage.js";
import type { Preferences } from "./schema.js";
import { clearNotice, reportError, showNotice, showNoticesOnApp, showToast } from "./toast.js";
import { VaultCare } from "./vaultcare.js";
import { UpdateMonitor } from "./updates.js";
import { installTitleBar, showMaximized } from "./titlebar.js";
import { showVersion } from "./version.js";
import { Viewer } from "./viewer.js";

/**
 * What the native window calls (src/window.rs): file drags, items sent from Explorer, and the
 * window being maximized or restored, and a lock the server made on its own.
 */
interface NativeBridge {
  dragEnter(): void;
  dragLeave(): void;
  drop(paths: unknown): void;
  handoff(): void;
  maximized(on: unknown): void;
  /** The server locked the vault on its own: the user left the device or stopped using it. */
  locked(): void;
  /** Back on a phone: false when the page has nothing left to close. */
  back(): boolean;
}

declare global {
  interface Window {
    fortressNative?: NativeBridge;
  }
}

type Screen = "onboarding" | "lock" | "app";
/** Show Only These: the viewer, with every screen hidden behind it. */
const ONLY: "only" = "only";

const REKEY_UNFINISHED: string =
  "A re-key did not finish. Your files are safe and open as before. Keep your current recovery key: any new one shown by that run does not work. Run Re-key Vault again to finish it.";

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
    ask: afterFirstImportNote(firstImportAgreed, askHandoff),
    accept: async (offer: HandoffOffer): Promise<void> => {
      const { progress, leftOut }: HandoffStarted = await confirmHandoff(offer.id);
      const paths: string[] = offer.items.map((item: HandoffItem) => item.path);
      if (progress !== null) this.imports.follow(progress, paths);
      if (leftOut.length > 0) showToast(leftOutMessage(leftOut), "error");
    },
    decline: declineHandoff,
    refuse: (message: string): void => {
      showToast(message, "error");
    },
  });
  private readonly exports: ExportMonitor = new ExportMonitor();
  private readonly care: VaultCare;
  private readonly updates: UpdateMonitor = new UpdateMonitor(
    () => this.keepsVaultOpen() || this.imports.running || this.exports.running,
  );
  private readonly shares: ShareMonitor;
  private readonly pairing: PairingDialog;
  private readonly folders: SharedFolders;
  private readonly browser: Browser;
  private readonly palette: CommandPalette;
  private readonly onboarding: Onboarding;
  private readonly idle: IdleLock;
  private readonly settings: SettingsPage;
  private readonly security: SecuritySettings;
  private readonly passwords: PasswordsPage = new PasswordsPage();
  private readonly sync: SyncWatch;
  private readonly tabs: PhoneTabs = new PhoneTabs({
    files: (): void => {
      showPane("browser");
      this.browser.runCommand("files");
    },
    photos: (): void => {
      showPane("browser");
      this.browser.runCommand("photos");
    },
    passwords: (): void => {
      required("passwords-button", HTMLButtonElement).click();
    },
  });

  public constructor(settings: SettingsPage, pairing: PairingDialog) {
    this.settings = settings;
    this.pairing = pairing;
    this.security = settings.security;
    this.care = new VaultCare(() => {
      settings.devices.reload();
    });
    // An import may end after an idle lock skipped its question: the locked vault lists nothing.
    this.imports = new ImportMonitor(() =>
      this.onApp() ? this.browser.reload() : Promise.resolve(),
    );
    this.shares = new ShareMonitor(() => this.browser.reload());
    this.folders = this.followFolders(pairing);
    this.browser = new Browser({
      viewer: this.viewer,
      imports: this.imports,
      exports: this.exports,
      shares: this.shares,
      folders: this.folders,
      onLock: (): void => {
        this.requestLock();
      },
    });
    this.palette = new CommandPalette(this.browser);
    this.sync = new SyncWatch({
      fetch: fetchSync,
      onStatus: (status: SyncStatus): void => {
        this.settings.devices.show(status);
        keepAwake("sync", status.receiving.active || status.sending.active);
      },
      onArrival: async (): Promise<void> => {
        await Promise.all([this.browser.reloadArrivals(null), this.passwords.reload()]);
      },
      mayReload: (): boolean => this.mayReload(),
      onError: reportError,
      repeat: repeatInWindow,
    });
    this.idle = new IdleLock({
      onIdle: async (): Promise<void> => {
        // An import or export ends before the vault locks: what it already did stays.
        await Promise.all([this.imports.stop(), this.exports.stop()]);
        await this.lock();
      },
      onError: reportError,
      jobRunning: (): boolean => this.keepsVaultOpen(),
      mediaPlaying: (): boolean => this.mediaPlaying(),
      addingPc: (): boolean => this.pairing.isAdding || this.folders.isJoining,
      visible: (): boolean => document.visibilityState === "visible",
      limit: (): number => preferences().autoLockMinutes * MINUTE_MILLISECONDS,
      now: (): number => Date.now(),
      repeat: repeatInWindow,
    });
    this.onboarding = new Onboarding(
      () => {
        void this.refresh().catch(reportError);
      },
      () => {
        void this.showOtherVault().catch(reportError);
      },
    );
  }

  /** Calls the browser only later: it is made right after. */
  private followFolders(pairing: PairingDialog): SharedFolders {
    return new SharedFolders({
      pairing,
      onFolders: (folders: readonly SharedFolder[]): void => {
        this.browser.showFolders(folders);
      },
      onArrival: (folder: string): Promise<void> => this.browser.reloadArrivals(folder),
      reload: (): Promise<void> => (this.onApp() ? this.browser.reload() : Promise.resolve()),
      enter: (folder: string): void => {
        this.browser.enterFolder(folder);
      },
      mayReload: (): boolean => this.mayReload(),
    });
  }

  private mayReload(): boolean {
    return this.onApp() && !isTyping(document.activeElement);
  }

  public install(): void {
    installPanes();
    this.updates.install();
    this.passwords.install();
    document.addEventListener("keydown", (event: KeyboardEvent) => {
      this.handleKey(event);
    });
    // The app's own menus open first; Edge's would offer Save as, Print and Inspect.
    document.addEventListener("contextmenu", (event: MouseEvent) => {
      event.preventDefault();
    });
    this.tabs.install();
    required("login-back", HTMLButtonElement).addEventListener("click", () => {
      showDetail("passwords-view", false);
    });
    installReauth();
    window.fortressNative = this.nativeBridge();
    this.idle.install();
    startHeartbeat((): void => {
      void this.lockIfServerLocked().catch(reportError);
      if (this.isOpen() && this.mediaPlaying()) void reportMediaPlaying().catch(reportError);
    }, repeatInWindow);
  }

  /** Shows the screen the vault state calls for: see `startScreen`. */
  public async refresh(): Promise<void> {
    const status: Status = await fetchStatus();
    switch (startScreen(status)) {
      case "setup":
        this.show("onboarding");
        this.onboarding.showWizard(status);
        break;
      case "missing":
        this.show("onboarding");
        this.onboarding.showMissing(status);
        break;
      case "lock":
        this.show("lock");
        this.onboarding.showLock(status);
        break;
      case "only":
        await this.showOnly();
        break;
      case "app":
        await this.showApp(status);
        break;
    }
  }

  /** The setup wizard over a locked vault, which stays the one in use until another replaces it. */
  private async showOtherVault(): Promise<void> {
    const status: Status = await fetchStatus();
    this.show("onboarding");
    this.onboarding.showWizard(status);
  }

  private async showApp(status: Status): Promise<void> {
    // The unlocked vault's own protection settings are in force now, so the idle timer and
    // Settings read them again.
    await loadPreferences();
    this.show("app");
    await this.browser.reload();
    await this.showNotices(status);
    void this.updates.refresh().catch(reportError);
    if (this.onApp()) void this.handoffs.open().catch(reportError);
  }

  private async showOnly(): Promise<void> {
    this.show(ONLY);
    const files: FileNode[] = (await fetchNodes()).filter(isFile);
    const [first]: FileNode[] = files;
    if (first === undefined) throw new Error("Fortress has nothing to show.");
    this.viewer.openOnly(files, first.id, () => {
      this.requestLock();
    });
  }

  /** Warnings that stay on screen until dismissed or resolved. */
  private async showNotices(status: Status): Promise<void> {
    warnStaleBackup(status.staleBackup);
    warnOneDriveVault(status.vaultPath, status.oneDriveFolders);
    this.imports.setOneDriveFolders(status.oneDriveFolders);
    this.care.showBackupAge(status);
    const hiddenByLock: boolean = takeUnconfirmedRecoveryKey();
    if (hiddenByLock || status.recoveryKeyUnconfirmed) this.security.warnUnconfirmedKey();
    await this.warnUnfinishedRekey(status.rekeyPending);
  }

  /** Not while this window follows the re-key: it is unfinished because it is running. */
  private async warnUnfinishedRekey(pending: boolean): Promise<void> {
    if (!pending || (await this.security.resumeRekey())) {
      clearNotice("rekey-pending");
      return;
    }
    showNotice("rekey-pending", REKEY_UNFINISHED, {
      label: "Re-key Vault…",
      run: (): void => {
        this.security.rekey();
      },
    });
  }

  private show(screen: Screen | typeof ONLY): void {
    for (const [name, element] of Object.entries(this.screens)) element.hidden = name !== screen;
    showNoticesOnApp(screen === "app");
    if (screen === "app") {
      this.sync.start();
      this.folders.start();
    } else {
      this.sync.stop();
      this.folders.stop();
      keepAwake("sync", false);
    }
    if (screen === "app" || screen === ONLY) {
      this.idle.start();
      return;
    }
    this.idle.stop();
    // Again after a lock: a reload that was still running may have opened the question meanwhile.
    this.closeHandoff();
  }

  /** The items from Explorer keep waiting, and their paths leave the screen. */
  private closeHandoff(): void {
    this.handoffs.close();
    dismissHandoff();
  }

  private onApp(): boolean {
    return !this.screens.app.hidden;
  }

  /** The vault is open, in the app or in Show Only These. */
  private isOpen(): boolean {
    return this.onApp() || this.viewer.showsOnly;
  }

  private mediaPlaying(): boolean {
    return documentMediaPlaying() || this.viewer.isPlaying;
  }

  private requestLock(): void {
    void this.lock().catch(reportError);
  }

  /** The server locks a vault whose window went silent (src/server.rs); show that here too. */
  private async lockIfServerLocked(): Promise<void> {
    const status: Status = await fetchStatus();
    if (!status.unlocked && this.isOpen()) await this.lock();
  }

  /** An import waiting for "Skip them?" skips them: the server cancels the question first. */
  private async lock(): Promise<void> {
    this.closeHandoff();
    dismissQuestions();
    dismissRecoveryKey();
    dismissReauth();
    this.viewer.close();
    leavePane("settings");
    this.passwords.reset();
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
    const shortcut: ShellShortcut | null = shellShortcut(event);
    if (shortcut !== null) {
      event.preventDefault();
      if (shortcut === "lock" && this.isOpen()) this.requestLock();
      return;
    }
    if (!this.isOpen()) return;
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
    if (this.passwords.isOpen) {
      this.passwords.handleKey(event);
      return;
    }
    if (this.settings.isOpen) {
      this.settings.handleKey(event);
      return;
    }
    this.browser.handleKey(event);
  }

  /** A job runs that auto-lock must not cut short. */
  private keepsVaultOpen(): boolean {
    return (
      this.care.running || this.security.running || this.shares.running || this.folders.running
    );
  }

  private nativeBridge(): NativeBridge {
    return {
      dragEnter: (): void => {
        if (this.onApp() && this.browser.canImport)
          this.imports.setDragging(true, this.browser.dropTargetName());
      },
      dragLeave: (): void => {
        this.imports.setDragging(false, "");
      },
      drop: (paths: unknown): void => {
        this.imports.setDragging(false, "");
        if (this.onApp()) this.importDropped(paths);
      },
      maximized: (on: unknown): void => {
        showMaximized(on === true);
      },
      locked: (): void => {
        void this.lockIfServerLocked().catch(reportError);
      },
      handoff: (): void => {
        void this.handoffs.ask().catch(reportError);
      },
      back: (): boolean => this.goBack(),
    };
  }

  /** Closes what is on top, one thing at a time. */
  private goBack(): boolean {
    return firstToClose([
      closeMenu,
      closeTopDialog,
      (): boolean => this.viewer.goBack(),
      pressBackOfStep,
      (): boolean => this.onApp() && this.goBackInApp(),
    ]);
  }

  private goBackInApp(): boolean {
    if (this.tabs.closeDrawer()) return true;
    if (isPaneShown("browser")) return this.browser.goBack();
    const detail: HTMLButtonElement | undefined = ["settings-up", "login-back"]
      .map((id: string) => required(id, HTMLButtonElement))
      .find((back: HTMLButtonElement) => back.offsetParent !== null);
    if (detail === undefined) showPane("browser");
    else detail.click();
    return true;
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
async function start(shell: Shell, stage: SceneStage): Promise<void> {
  try {
    await loadPreferences();
  } catch (error: unknown) {
    reportError(error);
  }
  try {
    showLook(stage);
  } catch (error: unknown) {
    reportError(error);
  }
  await shell.refresh();
}

function showLook(stage: SceneStage): void {
  const { theme, look, animatedBackground }: Preferences = preferences();
  applyLook(look);
  applyBackgroundMotion(animatedBackground);
  stage.show(sceneOf(look.scene, theme), animatedBackground);
  showGround();
}

function boot(): void {
  fillSlots("[data-logo]", "tpl-logo");
  fillSlots("[data-folder-art]", "tpl-folder-art");
  installTitleBar();
  installMenu();
  installDialogs();
  showVersion();
  showMenuOff();
  useWordsOfPhone();
  const viewer: HTMLElement = required("viewer", HTMLElement);
  const stage: SceneStage = new SceneStage(() => !viewer.hidden);
  onLookChange(() => {
    showLook(stage);
  });
  const pairing: PairingDialog = new PairingDialog();
  const shell: Shell = new Shell(new SettingsPage(pairing), pairing);
  shell.install();
  void start(shell, stage).catch(reportError);
}

boot();
