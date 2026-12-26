//! Vaults written by past releases must keep opening, whole. `testdata/vault-0.1.0` was made by
//! the code of the tag `v0.1.0`, with made-up files.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::tests::read_back;
use super::{RollbackRecords, Vault};
use crate::index::Node;
use crate::task::Task;
use crate::testing::{FAST_KDF, FlipProtector, PASSWORD, ScratchDir, TestResult};

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

const RECOVERY_KEY: &str = include_str!("../../testdata/vault-0.1.0-recovery-key.txt");
const NEW_PASSWORD: &str = "another long passphrase for tests";

fn copy_folder(from: &Path, to: &Path) -> TestResult {
    fs::create_dir_all(to)?;
    for item in fs::read_dir(from)? {
        let path: PathBuf = item?.path();
        let target: PathBuf = to.join(path.file_name().ok_or("no name")?);
        if path.is_dir() {
            copy_folder(&path, &target)?;
        } else {
            fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

/// A copy of the vault of 0.1.0, opened as the app does: with device keys and rollback records.
fn vault_of_0_1_0(scratch: &ScratchDir) -> Fallible<Vault> {
    let saved: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/vault-0.1.0");
    copy_folder(&saved, &scratch.0.join("vault"))?;
    Ok(window(scratch))
}

fn window(scratch: &ScratchDir) -> Vault {
    let records: RollbackRecords =
        RollbackRecords::new(scratch.0.join("generations")).with_protector(Arc::new(FlipProtector));
    Vault::new(scratch.0.join("vault"), FAST_KDF)
        .with_devices(scratch.0.join("devices"))
        .with_rollback_records(records)
}

/// Each item as "folder/name", with "(trash)" after one in the Trash, sorted.
fn listed(vault: &Vault) -> Fallible<Vec<String>> {
    let nodes: Vec<Node> = vault.nodes()?;
    let mut items: Vec<String> = nodes
        .iter()
        .map(|node| {
            let parent: Option<&Node> = nodes
                .iter()
                .find(|other| Some(&other.id) == node.parent.as_ref());
            let folder: &str = parent.map_or("", |folder| folder.name.as_str());
            let mark: &str = if node.trashed.is_some() {
                " (trash)"
            } else {
                ""
            };
            format!("{folder}/{}{mark}", node.name)
        })
        .collect();
    items.sort();
    Ok(items)
}

fn content(vault: &Vault, name: &str) -> Fallible<Vec<u8>> {
    let node: Node = vault
        .nodes()?
        .into_iter()
        .find(|node| node.name == name)
        .ok_or("not listed")?;
    read_back(vault, &node)
}

const ITEMS: [&str; 5] = [
    "/Contrats été",
    "/old.txt (trash)",
    "2026/notes.txt",
    "Contrats été/2026",
    "Contrats été/empty.bin",
];

#[test]
fn a_vault_of_0_1_0_opens_whole_is_edited_and_opens_again_without_an_alarm() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let vault: Vault = vault_of_0_1_0(&scratch)?;
    vault.unlock(PASSWORD)?;
    let first: Vec<String> = listed(&vault)?;
    let notes: Vec<u8> = content(&vault, "notes.txt")?;
    let old: Vec<u8> = content(&vault, "old.txt")?;
    vault.create_folder(None, "Zebra")?;
    vault.lock()?;
    let again: Vault = window(&scratch);
    again.unlock(PASSWORD)?;
    assert_eq!(first, ITEMS);
    assert_eq!(
        (&notes[..], &old[..]),
        (&b"kept from 0.1.0"[..], &b"in the trash"[..])
    );
    assert_eq!(again.nodes()?.len(), ITEMS.len() + 1);
    Ok(())
}

#[test]
fn a_vault_of_0_1_0_upgraded_for_several_pcs_keeps_everything() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let vault: Vault = vault_of_0_1_0(&scratch)?;
    vault.unlock(PASSWORD)?;
    vault.upgrade()?;
    vault.lock()?;
    let upgraded: Vault = window(&scratch);
    upgraded.unlock(PASSWORD)?;
    assert_eq!(listed(&upgraded)?, ITEMS);
    assert_eq!(content(&upgraded, "notes.txt")?, b"kept from 0.1.0");
    Ok(())
}

#[test]
fn a_vault_of_0_1_0_takes_a_new_key_and_keeps_everything() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let vault: Vault = vault_of_0_1_0(&scratch)?;
    vault.unlock(PASSWORD)?;
    vault.begin_rekey(PASSWORD)?;
    vault.rekey(&Task::new("rekey"))?;
    vault.lock()?;
    vault.unlock(PASSWORD)?;
    assert_eq!(listed(&vault)?, ITEMS);
    assert_eq!(content(&vault, "notes.txt")?, b"kept from 0.1.0");
    Ok(())
}

#[test]
fn the_recovery_key_of_a_vault_of_0_1_0_still_sets_a_new_password() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let vault: Vault = vault_of_0_1_0(&scratch)?;
    vault.recover_password(RECOVERY_KEY, NEW_PASSWORD)?;
    assert!(vault.unlock(PASSWORD).is_err());
    vault.unlock(NEW_PASSWORD)?;
    assert_eq!(listed(&vault)?, ITEMS);
    Ok(())
}
