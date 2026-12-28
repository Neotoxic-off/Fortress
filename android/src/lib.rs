//! Runs the server of Fortress inside its Android app. `Native.java` starts it and tells it when
//! the user leaves; `host.rs` asks Android, through `Host.java`, for what only the system can do.

mod host;

use std::fmt;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use fortress::explorer::ExplorerMenu;
use fortress::grants::Grants;
use fortress::handoff::Handoffs;
use fortress::server::{self, AppState, Platform, Settings, Updater, VaultGuards};
use fortress::update;
use fortress_core::config::{Config, ConfigStore, Preferences};
use fortress_core::crypto::{KdfParams, random_bytes, to_hex};
use fortress_core::journal;
use jni::objects::{JClass, JObject, JString};
use jni::sys::jboolean;
use jni::{Env, NativeMethod, native_method};
use tokio::net::TcpListener;
use tokio::runtime::Runtime;

use crate::host::{AndroidHost, HostCalls};

/// The app of this process: Android may close and open its screen many times meanwhile.
static APP: OnceLock<App> = OnceLock::new();

struct App {
    state: AppState,
    host: Arc<AndroidHost>,
    start_url: String,
    /// Runs the server for as long as the process lives.
    _runtime: Runtime,
}

/// Why a call from Java failed: it becomes the message of the exception thrown there.
#[derive(Debug)]
struct Failure(anyhow::Error);

impl fmt::Display for Failure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:#}", self.0)
    }
}

impl std::error::Error for Failure {}

impl From<anyhow::Error> for Failure {
    fn from(error: anyhow::Error) -> Self {
        Self(error)
    }
}

impl From<jni::errors::Error> for Failure {
    fn from(error: jni::errors::Error) -> Self {
        Self(java_error(&error))
    }
}

const _START: NativeMethod = native_method! {
    java_type = "io.github.neotoxicoff.fortress.Native",
    static extern fn start(
        context: JObject, host: JObject, files: JString, cache: JString, device: JString,
    ) -> JString,
};

const _LEAVE: NativeMethod = native_method! {
    java_type = "io.github.neotoxicoff.fortress.Native",
    static extern fn leave(why: JString),
};

const _IS_OPEN: NativeMethod = native_method! {
    java_type = "io.github.neotoxicoff.fortress.Native",
    static extern fn is_open() -> jboolean,
};

const _CATCH_UP: NativeMethod = native_method! {
    java_type = "io.github.neotoxicoff.fortress.Native",
    static extern fn catch_up(),
};

/// Starts the server, or finds it running, and returns the address the page opens at.
fn start<'local>(
    env: &mut Env<'local>,
    _class: JClass<'local>,
    context: JObject<'local>,
    host: JObject<'local>,
    files: JString<'local>,
    cache: JString<'local>,
    device: JString<'local>,
) -> Result<JString<'local>, Failure> {
    if let Some(app) = APP.get() {
        return Ok(env.new_string(&app.start_url)?);
    }
    install_context(env, &context)?;
    let host: Arc<AndroidHost> = Arc::new(AndroidHost::new(env, &host)?);
    let files: PathBuf = PathBuf::from(files.try_to_string(env)?);
    let cache: PathBuf = PathBuf::from(cache.try_to_string(env)?);
    let device: String = device.try_to_string(env)?;
    let app: App = launch(host, &files, cache, device)?;
    Ok(env.new_string(&APP.get_or_init(|| app).start_url)?)
}

/// Locks the vault because the user left the phone (`why`).
fn leave<'local>(
    env: &mut Env<'local>,
    _class: JClass<'local>,
    why: JString<'local>,
) -> Result<(), Failure> {
    let why: String = why.try_to_string(env)?;
    if let Some(app) = APP.get()
        && server::lock_on_leave(&app.state, &why)
    {
        app.host.locked();
    }
    Ok(())
}

/// True while the vault is unlocked.
fn is_open<'local>(_env: &mut Env<'local>, _class: JClass<'local>) -> Result<jboolean, Failure> {
    Ok(APP.get().is_some_and(|app| app.state.is_open()))
}

/// Syncs with every device at once: the app is back on screen.
fn catch_up<'local>(_env: &mut Env<'local>, _class: JClass<'local>) -> Result<(), Failure> {
    if let Some(app) = APP.get() {
        app.state.catch_up();
    }
    Ok(())
}

/// Gives iroh the app's context, from which it reads the DNS servers of the phone.
#[cfg(target_os = "android")]
fn install_context(env: &mut Env<'_>, context: &JObject<'_>) -> jni::errors::Result<()> {
    let context: jni::objects::Global<JObject<'static>> = env.new_global_ref(context)?;
    let vm: *mut jni::sys::JavaVM = env.get_java_vm()?.get_raw();
    // SAFETY: `vm` is the one VM of the process, and `context` is a global reference to the
    // application, never released (`into_raw`), so both stay valid until the process ends. `start`
    // runs this once: later calls find `APP` set.
    unsafe { iroh::dns::install_android_jni_context(vm.cast(), context.into_raw().cast()) };
    Ok(())
}

#[cfg(not(target_os = "android"))]
fn install_context(_: &mut Env<'_>, _: &JObject<'_>) -> jni::errors::Result<()> {
    Ok(())
}

fn launch(host: Arc<AndroidHost>, files: &Path, cache: PathBuf, device: String) -> Result<App> {
    journal::init(files.join("fortress.log"))?;
    let runtime: Runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let listener: TcpListener = runtime
        .block_on(TcpListener::bind((Ipv4Addr::LOCALHOST, 0)))
        .context("the local server could not start")?;
    let address: SocketAddr = listener.local_addr()?;
    let token: String = to_hex(&random_bytes::<32>()?);
    let start_url: String = format!("http://{address}/launch?token={token}");
    let settings: Settings = settings(&host, files, cache, device, token, address)?;
    let preferences: Preferences = settings.preferences;
    let state: AppState = AppState::new(settings);
    if let Err(error) = host.protect_window(preferences.content_protection) {
        journal::error(&format!("screenshots may show the vault: {error:#}"));
    }
    let (watched, told): (AppState, Arc<AndroidHost>) = (state.clone(), Arc::clone(&host));
    thread::Builder::new().spawn(move || {
        server::watch_unattended(&watched, &|| told.locked());
    })?;
    if preferences.check_updates {
        let _entered = runtime.enter();
        state.check_for_update();
    }
    let served: AppState = state.clone();
    runtime.spawn(async move {
        if let Err(error) = axum::serve(listener, server::router(served)).await {
            journal::error(&format!("server stopped: {error}"));
        }
    });
    Ok(App {
        state,
        host,
        start_url,
        _runtime: runtime,
    })
}

fn settings(
    host: &Arc<AndroidHost>,
    files: &Path,
    cache: PathBuf,
    device: String,
    token: String,
    address: SocketAddr,
) -> Result<Settings> {
    let config: ConfigStore = ConfigStore::new(files.join("config.json"));
    let saved: Config = config.load()?.unwrap_or_default();
    let protecting: Arc<AndroidHost> = Arc::clone(host);
    Ok(Settings {
        token,
        host: address.to_string(),
        config,
        default_location: files.to_path_buf(),
        kdf: KdfParams::RECOMMENDED,
        devices_folder: files.join("devices"),
        vault_guards: VaultGuards {
            device_protector: Some(Arc::clone(host) as _),
            // Android never writes memory to the storage: its swap stays compressed in RAM.
            key_memory: None,
            generations_folder: Some(files.join("generations")),
            device_name: Some(device),
        },
        preferences: saved.starting_preferences(),
        vault_path: saved.vault_path,
        platform: Platform::Android,
        picker: Arc::clone(host) as _,
        grants: Grants::default(),
        handoffs: Handoffs::default(),
        explorer_menu: ExplorerMenu::new(
            PathBuf::new(),
            Box::new(|_| bail!("Android has no Explorer menu")),
            false,
        ),
        menu_is_off: false,
        protect_window: Box::new(move |protected| {
            if let Err(error) = protecting.protect_window(protected) {
                journal::error(&format!("screen protection did not change: {error:#}"));
            }
        }),
        one_drive_folders: Vec::new(),
        recent_folder: None,
        webview_folder: cache,
        updater: Updater::new(
            Box::new(host::Downloads(Arc::clone(host))),
            update::SIGNING_KEYS.to_vec(),
            update::current_version()?,
            // The page opens the release instead: Android installs an update, not the app itself.
            files.join("no-program"),
        ),
        // Android tells no app how long the phone went untouched: the page's own timer counts.
        input_idle: Box::new(|| None),
        clock: Box::new(Instant::now),
        hello: Arc::clone(host) as _,
        clipboard: Arc::clone(host) as _,
        network: Arc::new(host::PhoneNetwork(Arc::clone(host))),
        fixed_relays: None,
    })
}

/// A failed call into Java, as the rest of the app reports errors.
fn java_error(error: &jni::errors::Error) -> anyhow::Error {
    match error {
        jni::errors::Error::CaughtJavaException { msg, .. } => anyhow!("{msg}"),
        other => anyhow!("Android did not answer: {other}"),
    }
}
