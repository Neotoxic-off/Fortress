#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::env;
use std::fs::File;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use tokio::net::TcpListener;
use tokio::runtime::{EnterGuard, Runtime};

use fortress::explorer::{self, ExplorerMenu};
use fortress::grants::Grants;
use fortress::handoff::{self, Handoffs, Spool, Watcher};
use fortress::protection::{self, Dpapi, RamKeyMemory, WindowsHello};
use fortress::secrets::WindowsClipboard;
use fortress::server::{self, AppState, Platform, Settings, Updater, VaultGuards};
use fortress::window::{self, CaptureSwitch, Launch, LockSignal, NativeDialogs, NativeWindow};
use fortress::{nearby, onedrive, recent, update};
use fortress_core::config::{self, Config, ConfigStore, Preferences};
use fortress_core::crypto::{KdfParams, random_bytes, to_hex};
use fortress_core::journal;

/// How long the previous version is given to close after an update: 10 seconds in all.
const CLEANUP_PAUSE: Duration = Duration::from_millis(500);
const CLEANUP_TRIES: u32 = 20;
/// The variable in which Windows gives the name of this PC.
const COMPUTER_NAME: &str = "COMPUTERNAME";

fn main() -> Result<()> {
    // Before anything else, as any call may load a library.
    fortress_win::process::load_libraries_from_system_only()?;
    let config_path: PathBuf = config::config_file()?;
    let log_path: PathBuf = config_path.with_file_name("fortress.log");
    journal::init(log_path.clone())?;
    // First, before any secret is in memory.
    protection::harden_process(&env::current_exe()?);
    // The release build has no console: a startup failure is shown in a message box and logged.
    launch(config_path).inspect_err(|error| {
        journal::error(&format!("Fortress could not start: {error:#}"));
        show_start_failure(&start_failure_message(error, &log_path));
    })
}

/// What the message box says when Fortress cannot open its window, such as without `WebView2`.
fn start_failure_message(error: &anyhow::Error, log_path: &Path) -> String {
    format!(
        "{error:#}\n\nThe details are also in the log file:\n{}",
        log_path.display()
    )
}

fn show_start_failure(message: &str) {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Fortress could not start")
        .set_description(message)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

/// How this process came to open the window.
#[derive(Default)]
struct Opening {
    /// The window lock, when it was taken already.
    lock: Option<File>,
    /// A menu entry was clicked although the setting is off, so its item was ignored.
    menu_is_off: bool,
}

fn spool() -> Result<Spool> {
    Ok(Spool {
        folder: config::handoff_folder()?,
        lock_path: config::window_lock_file()?,
    })
}

/// Explorer starts one process per selected item: each leaves its item, and only the one that gets
/// the lock opens a window, which then takes them all.
fn launch(config_path: PathBuf) -> Result<()> {
    let config: ConfigStore = ConfigStore::new(config_path);
    let Some(item) = handoff::added_item(env::args_os()) else {
        return start(config, Opening::default());
    };
    let menu_is_off: bool = !ExplorerMenu::is_shown(&config)?;
    let lock: Option<File> = if menu_is_off {
        spool()?.window_lock()?
    } else {
        spool()?.hand_over(&item, handoff::patience())?
    };
    if lock.is_none() {
        return Ok(());
    }
    start(config, Opening { lock, menu_is_off })
}

/// Takes the lock before anything slow, so a sender never opens a second window meanwhile.
fn watch_explorer(mut watcher: Watcher, state: &AppState, signal: impl Fn()) {
    if let Err(error) = watcher.take_lock() {
        journal::error(&format!("{error:#}"));
    }
    state.refresh_explorer_menu();
    watcher.run(signal);
}

fn start(config: ConfigStore, opening: Opening) -> Result<()> {
    window::check_webview_environment(env::vars_os())?;
    let saved: Config = config.load()?.unwrap_or_default();
    let preferences: Preferences = saved.starting_preferences();
    let token: String = to_hex(&random_bytes::<32>()?);
    let runtime: Runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let listener: TcpListener = runtime.block_on(TcpListener::bind((Ipv4Addr::LOCALHOST, 0)))?;
    let address: SocketAddr = listener.local_addr()?;
    let native: NativeWindow = NativeWindow::create();
    let capture: CaptureSwitch = native.capture_switch();
    let grants: Grants = Grants::default();
    let window_handle: Arc<OnceLock<isize>> = Arc::default();
    let handoffs: Handoffs = Handoffs::default();
    let exe: PathBuf = env::current_exe()?;
    clean_after_update(&exe);
    let explorer_menu: ExplorerMenu = ExplorerMenu::new(
        exe.clone(),
        Box::new(explorer::run_reg),
        saved.explorer_menu.is_some(),
    );
    let mut handoff_watch: Watcher =
        Watcher::new(spool()?, handoffs.clone(), explorer_menu.switch());
    handoff_watch.lock = opening.lock;
    let state: AppState = AppState::new(Settings {
        token: token.clone(),
        host: address.to_string(),
        config,
        default_location: config::default_vault_parent()?,
        kdf: KdfParams::RECOMMENDED,
        devices_folder: config::devices_folder()?,
        vault_guards: VaultGuards {
            device_protector: Some(Arc::new(Dpapi)),
            key_memory: Some(Arc::new(RamKeyMemory)),
            generations_folder: Some(config::generations_folder()?),
            device_name: env::var(COMPUTER_NAME).ok(),
        },
        platform: Platform::Windows,
        picker: Arc::new(NativeDialogs),
        vault_path: saved.vault_path,
        preferences,
        grants: grants.clone(),
        handoffs,
        explorer_menu,
        menu_is_off: opening.menu_is_off,
        protect_window: Box::new(move |protected| capture.set(protected)),
        one_drive_folders: onedrive::folders(env::var_os),
        recent_folder: recent::recent_folder(),
        webview_folder: config::webview_folder()?,
        updater: updater(&exe)?,
        input_idle: Box::new(protection::input_idle),
        clock: Box::new(Instant::now),
        network: Arc::new(nearby::WindowsNetwork),
        hello: Arc::new(WindowsHello {
            window: Arc::clone(&window_handle),
        }),
        clipboard: Arc::new(WindowsClipboard),
        fixed_relays: None,
    });
    let (menu_state, signal) = (state.clone(), native.handoff_signal());
    thread::spawn(move || watch_explorer(handoff_watch, &menu_state, signal));
    let (watched, signal): (AppState, Arc<LockSignal>) =
        (state.clone(), Arc::new(native.lock_signal()));
    let watch_signal: Arc<LockSignal> = Arc::clone(&signal);
    thread::spawn(move || server::watch_unattended(&watched, &|| watch_signal.send()));
    protection::lock_when_the_user_leaves(state.clone(), signal);
    let may_save: AppState = state.clone();
    let closing: AppState = state.clone();
    if preferences.check_updates {
        let _entered: EnterGuard<'_> = runtime.enter();
        state.check_for_update();
    }
    runtime.spawn(serve(listener, state));
    let origin: String = format!("http://{address}");
    let launch: Launch = Launch {
        start_url: format!("{origin}/launch?token={token}"),
        origin,
        grants,
        content_protection: preferences.content_protection,
        background: preferences.theme.background(),
        webview_folder: config::webview_folder()?,
        program: exe,
        window_handle,
        may_save: Box::new(move || may_save.may_download()),
    };
    native.run(launch, move || closing.forget_copied_secret())
}

/// Removes what an update left beside the program, without making the start wait.
fn clean_after_update(exe: &Path) {
    if let Err(error) = update::remove_unfinished(exe) {
        journal::error(&format!("could not remove an unfinished update: {error}"));
    }
    let exe: PathBuf = exe.to_path_buf();
    thread::spawn(move || {
        let mut tries: u32 = 1;
        let removed: std::io::Result<()> = update::remove_previous(&exe, || {
            thread::sleep(CLEANUP_PAUSE);
            tries += 1;
            tries <= CLEANUP_TRIES
        });
        if let Err(error) = removed {
            journal::error(&format!("could not remove the previous version: {error}"));
        }
    });
}

fn updater(exe: &Path) -> Result<Updater> {
    Ok(Updater::new(
        Box::new(update::GitHub),
        update::SIGNING_KEYS.to_vec(),
        update::current_version()?,
        exe.to_path_buf(),
    ))
}

async fn serve(listener: TcpListener, state: AppState) {
    if let Err(error) = axum::serve(listener, server::router(state)).await {
        journal::error(&format!("server stopped: {error}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_failure_message_gives_the_reason_and_the_log_path() {
        let error: anyhow::Error = anyhow::anyhow!("WebView2 is not installed");
        let message: String = start_failure_message(&error, Path::new(r"C:\Fortress\fortress.log"));
        assert_eq!(
            message,
            "WebView2 is not installed\n\nThe details are also in the log file:\nC:\\Fortress\\fortress.log"
        );
    }
}
