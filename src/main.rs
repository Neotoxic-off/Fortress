#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod crypto;
mod grants;
mod importer;
mod index;
mod journal;
mod range;
mod server;
mod thumbnail;
mod vault;
mod window;

use std::net::Ipv4Addr;

use anyhow::Result;

use crate::config::ConfigStore;
use crate::crypto::{KdfParams, random_bytes, to_hex};
use crate::grants::Grants;
use crate::server::{AppState, Settings};

fn main() -> Result<()> {
    let config_path = config::config_file()?;
    journal::init(config_path.with_file_name("fortress.log"))?;
    let config = ConfigStore::new(config_path);
    let vault_path = config.load()?.map(|saved| saved.vault_path);
    let token = to_hex(&random_bytes::<32>()?);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let listener = runtime.block_on(tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)))?;
    let address = listener.local_addr()?;
    let grants = Grants::default();
    let state = AppState::new(Settings {
        token: token.clone(),
        host: address.to_string(),
        config,
        default_location: config::default_vault_parent()?,
        kdf: KdfParams::RECOMMENDED,
        vault_path,
        grants: grants.clone(),
    });
    runtime.spawn(async move {
        if let Err(error) = axum::serve(listener, server::router(state)).await {
            journal::error(&format!("server stopped: {error}"));
        }
    });
    let origin = format!("http://{address}");
    window::run(&format!("{origin}/launch?token={token}"), origin, grants)
}
