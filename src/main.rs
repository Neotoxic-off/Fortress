#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod blob_meta;
mod config;
mod crypto;
mod exif;
mod export_list;
mod exporter;
mod grants;
mod importer;
mod index;
mod journal;
mod onedrive;
mod password;
mod photo_metadata;
mod range;
mod recent;
mod recovery;
mod repair;
mod server;
mod share;
mod task;
mod thumbnail;
mod vault;
mod window;

use std::env;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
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
    let log_path = config_path.with_file_name("fortress.log");
    journal::init(log_path.clone())?;
    // The release build has no console: a startup failure is shown in a message box and logged.
    start(config_path).inspect_err(|error| {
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
        one_drive_folders: onedrive::folders(env::var_os),
        recent_folder: recent::recent_folder(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_failure_message_gives_the_reason_and_the_log_path() {
        let error = anyhow::anyhow!("WebView2 is not installed");
        let message = start_failure_message(&error, Path::new(r"C:\Fortress\fortress.log"));
        assert_eq!(
            message,
            "WebView2 is not installed\n\nThe details are also in the log file:\nC:\\Fortress\\fortress.log"
        );
    }
}
