#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod crypto;
mod export_list;
mod exporter;
mod grants;
mod importer;
mod index;
mod journal;
mod password;
mod range;
mod recovery;
mod repair;
mod server;
mod thumbnail;
mod vault;
mod window;

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::thread;

use anyhow::Result;
use tokio::net::TcpListener;

use crate::config::ConfigStore;
use crate::crypto::{KdfParams, random_bytes, to_hex};
use crate::grants::Grants;
use crate::server::{AppState, Settings};
use crate::window::{Launch, NativeWindow};

fn main() -> Result<()> {
    let config_path = config::config_file()?;
    journal::init(config_path.with_file_name("fortress.log"))?;
    // The release build has no console: a startup failure is only visible in the log.
    start(config_path)
        .inspect_err(|error| journal::error(&format!("Fortress could not start: {error:#}")))
}

fn start(config_path: PathBuf) -> Result<()> {
    let config = ConfigStore::new(config_path);
    let saved = config.load()?.unwrap_or_default();
    let token = to_hex(&random_bytes::<32>()?);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let listener = runtime.block_on(TcpListener::bind((Ipv4Addr::LOCALHOST, 0)))?;
    let address = listener.local_addr()?;
    let native = NativeWindow::create();
    let capture = native.capture_switch();
    let grants = Grants::default();
    let state = AppState::new(Settings {
        token: token.clone(),
        host: address.to_string(),
        config,
        default_location: config::default_vault_parent()?,
        kdf: KdfParams::RECOMMENDED,
        vault_path: saved.vault_path,
        preferences: saved.preferences,
        grants: grants.clone(),
        protect_window: Box::new(move |protected| capture.set(protected)),
    });
    let watched = state.clone();
    thread::spawn(move || server::watch_for_abandonment(&watched));
    runtime.spawn(serve(listener, state));
    let origin = format!("http://{address}");
    native.run(Launch {
        start_url: format!("{origin}/launch?token={token}"),
        origin,
        grants,
        content_protection: saved.preferences.content_protection,
        webview_folder: config::webview_folder()?,
    })
}

async fn serve(listener: TcpListener, state: AppState) {
    if let Err(error) = axum::serve(listener, server::router(state)).await {
        journal::error(&format!("server stopped: {error}"));
    }
}
