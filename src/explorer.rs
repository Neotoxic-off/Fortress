//! The "Add to Fortress" entry of Explorer's right-click menu: two per-user registry keys, one for
//! files and one for folders, written with the system's own `reg.exe`.

#[cfg(windows)]
use std::ffi::OsString;
use std::path::PathBuf;
#[cfg(windows)]
use std::process::Output;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, anyhow, bail};

use crate::handoff::ADD_ARGUMENT;
use fortress_core::config::ConfigStore;

const LABEL: &str = "Add to Fortress";
const KEYS: [&str; 2] = [
    r"HKCU\Software\Classes\*\shell\AddToFortress",
    r"HKCU\Software\Classes\Directory\shell\AddToFortress",
];

/// How one run of `reg.exe` ended.
#[derive(Debug)]
pub struct RegRun {
    pub success: bool,
    pub output: String,
}

/// Runs `reg.exe` with these arguments.
pub type RunReg = Box<dyn Fn(&[String]) -> Result<RegRun> + Send + Sync>;

pub struct ExplorerMenu {
    exe: PathBuf,
    run_reg: RunReg,
    /// Whether the entry is on now, for the thread that watches the spool.
    enabled: Arc<AtomicBool>,
}

fn owned(arguments: &[&str]) -> Vec<String> {
    arguments
        .iter()
        .map(|argument| (*argument).to_owned())
        .collect()
}

/// `reg query` prints each subkey on its own line, with the full name of the hive.
fn lists_key(listing: &str, key: &str) -> bool {
    let full: String = key.replacen("HKCU", "HKEY_CURRENT_USER", 1);
    listing
        .lines()
        .any(|line| line.trim().eq_ignore_ascii_case(&full))
}

/// The `reg.exe` runs that add one menu entry.
fn entry_commands(key: &str, exe: &str) -> [Vec<String>; 4] {
    let named = |name: &str, value: &str| {
        owned(&["add", key, "/v", name, "/t", "REG_SZ", "/d", value, "/f"])
    };
    let default =
        |key: &str, value: &str| owned(&["add", key, "/ve", "/t", "REG_SZ", "/d", value, "/f"]);
    [
        default(key, LABEL),
        named("Icon", &format!("{exe},0")),
        // Without it Explorer hides the entry when more than 15 items are selected.
        named("MultiSelectModel", "Player"),
        // A Windows path never holds a quote, so quoting the program and `%1` is enough.
        default(
            &format!(r"{key}\command"),
            &format!("\"{exe}\" {ADD_ARGUMENT} \"%1\""),
        ),
    ]
}

impl ExplorerMenu {
    #[must_use]
    pub fn new(exe: PathBuf, run_reg: RunReg, enabled: bool) -> Self {
        Self {
            exe,
            run_reg,
            enabled: Arc::new(AtomicBool::new(enabled)),
        }
    }

    #[must_use]
    pub fn switch(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.enabled)
    }

    fn reg(&self, arguments: &[&str]) -> Result<RegRun> {
        (self.run_reg)(&owned(arguments))
    }

    pub fn is_shown(config: &ConfigStore) -> Result<bool> {
        Ok(config
            .load()?
            .is_some_and(|saved| saved.explorer_menu.is_some()))
    }

    /// Saved first, so an entry in the registry always has a setting that removes it.
    pub fn show(&self, config: &ConfigStore) -> Result<()> {
        config.update(|saved| saved.explorer_menu = Some(self.exe.clone()))?;
        self.add_entries().or_else(|error| {
            self.hide(config)
                .with_context(|| format!("after a failure ({error:#})"))?;
            Err(error)
        })?;
        self.enabled.store(true, Ordering::Relaxed);
        Ok(())
    }

    fn add_entries(&self) -> Result<()> {
        let exe: &str = self
            .exe
            .to_str()
            .ok_or_else(|| anyhow!("the path of Fortress is not valid Unicode"))?;
        for key in KEYS {
            for arguments in entry_commands(key, exe) {
                if !(self.run_reg)(&arguments)?.success {
                    bail!("reg.exe could not write {key}");
                }
            }
        }
        Ok(())
    }

    pub fn hide(&self, config: &ConfigStore) -> Result<()> {
        for key in KEYS {
            // Deleting a key that is not there fails too: only one that stays is a failure.
            if !self.reg(&["delete", key, "/f"])?.success && !self.is_gone(key)? {
                bail!("reg.exe could not delete {key}");
            }
        }
        config.update(|saved| saved.explorer_menu = None)?;
        self.enabled.store(false, Ordering::Relaxed);
        Ok(())
    }

    /// `reg.exe` answers a missing key and one it may not read alike, in the system's language. So
    /// the key is gone only when the nearest parent it can list does not name it.
    fn is_gone(&self, key: &str) -> Result<bool> {
        let mut child: &str = key;
        while let Some((parent, _)) = child.rsplit_once('\\') {
            let listing: RegRun = self.reg(&["query", parent])?;
            if listing.success {
                return Ok(!lists_key(&listing.output, child));
            }
            child = parent;
        }
        bail!("reg.exe could not read the registry")
    }

    /// Points the entry at this executable when Fortress was moved since the entry was made.
    pub fn refresh(&self, config: &ConfigStore) -> Result<()> {
        let recorded: Option<PathBuf> = config.load()?.and_then(|saved| saved.explorer_menu);
        match recorded {
            Some(exe) if exe != self.exe => self.show(config),
            _ => Ok(()),
        }
    }
}

/// Runs the system's `reg.exe` itself, without a shell or a console window.
#[cfg(windows)]
pub fn run_reg(arguments: &[String]) -> Result<RegRun> {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let windows: OsString = std::env::var_os("SystemRoot").context("SystemRoot is not set")?;
    let program: PathBuf = PathBuf::from(windows).join("System32").join("reg.exe");
    let output: Output = std::process::Command::new(program)
        .args(arguments)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .context("cannot run reg.exe")?;
    Ok(RegRun {
        success: output.status.success(),
        output: String::from_utf8_lossy(&output.stdout).into_owned(),
    })
}

#[cfg(not(windows))]
pub fn run_reg(_arguments: &[String]) -> Result<RegRun> {
    bail!("Explorer's menu exists only on Windows")
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeSet;
    use std::sync::{Arc, Mutex, MutexGuard};

    use super::*;
    use fortress_core::testing::{ScratchDir, TestResult};

    pub const EXE: &str = r"C:\Program Files\O'Brien & Co\fortress.exe";

    #[derive(Default)]
    struct Recorded {
        runs: Vec<Vec<String>>,
        /// The menu keys the runs leave behind.
        keys: BTreeSet<String>,
    }

    /// Stands in for `reg.exe`, so no test touches the real registry.
    #[derive(Clone, Default)]
    pub struct FakeRegistry {
        recorded: Arc<Mutex<Recorded>>,
        /// The subcommands that fail.
        failing: &'static [&'static str],
    }

    /// What `reg query` prints for `parent`: the keys right below it. Every account has `CLSID`.
    fn children(keys: &BTreeSet<String>, parent: &str) -> Vec<String> {
        let below: String = format!("{parent}\\");
        let names: BTreeSet<&str> = keys
            .iter()
            .map(String::as_str)
            .chain([r"HKCU\Software\Classes\CLSID"])
            .filter_map(|key| key.strip_prefix(&below)?.split('\\').next())
            .collect();
        let hive: String = parent.replacen("HKCU", "HKEY_CURRENT_USER", 1);
        names.iter().map(|name| format!("{hive}\\{name}")).collect()
    }

    impl FakeRegistry {
        fn failing(subcommands: &'static [&'static str]) -> Self {
            Self {
                failing: subcommands,
                ..Self::default()
            }
        }

        fn run(&self, arguments: &[String]) -> Result<RegRun> {
            let [subcommand, key, ..] = arguments else {
                bail!("too few arguments");
            };
            let mut recorded: MutexGuard<'_, Recorded> =
                self.recorded.lock().map_err(|_| anyhow!("poisoned"))?;
            recorded.runs.push(arguments.to_vec());
            let mut output: String = String::new();
            let success: bool = match subcommand.as_str() {
                failing if self.failing.contains(&failing) => false,
                "add" => {
                    let menu_key: &str = key.trim_end_matches(r"\command");
                    recorded.keys.insert(menu_key.to_owned());
                    true
                }
                "delete" => recorded.keys.remove(key),
                _ => {
                    let lines: Vec<String> = children(&recorded.keys, key);
                    output = lines.join("\r\n");
                    !lines.is_empty()
                }
            };
            Ok(RegRun { success, output })
        }

        pub fn menu(&self, exe: &str) -> ExplorerMenu {
            let registry: FakeRegistry = self.clone();
            let run_reg = move |arguments: &[String]| registry.run(arguments);
            ExplorerMenu::new(PathBuf::from(exe), Box::new(run_reg), false)
        }

        pub fn keys(&self) -> Result<Vec<String>> {
            let recorded: MutexGuard<'_, Recorded> =
                self.recorded.lock().map_err(|_| anyhow!("poisoned"))?;
            Ok(recorded.keys.iter().cloned().collect())
        }

        fn runs(&self) -> Result<Vec<Vec<String>>> {
            let recorded: MutexGuard<'_, Recorded> =
                self.recorded.lock().map_err(|_| anyhow!("poisoned"))?;
            Ok(recorded.runs.clone())
        }
    }

    fn config(scratch: &ScratchDir) -> ConfigStore {
        ConfigStore::new(scratch.0.join("config.json"))
    }

    #[test]
    fn entry_commands_quote_the_program_and_the_item() {
        let key: &str = KEYS[1];
        assert_eq!(
            entry_commands(key, EXE).map(|arguments| arguments.join("|")),
            [
                format!("add|{key}|/ve|/t|REG_SZ|/d|Add to Fortress|/f"),
                format!("add|{key}|/v|Icon|/t|REG_SZ|/d|{EXE},0|/f"),
                format!("add|{key}|/v|MultiSelectModel|/t|REG_SZ|/d|Player|/f"),
                format!("add|{key}\\command|/ve|/t|REG_SZ|/d|\"{EXE}\" --add \"%1\"|/f"),
            ]
        );
    }

    #[test]
    fn show_then_hide_adds_and_removes_exactly_the_two_keys() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (registry, config): (FakeRegistry, ConfigStore) =
            (FakeRegistry::default(), config(&scratch));
        let menu: ExplorerMenu = registry.menu(EXE);
        let shown_by_default: bool = ExplorerMenu::is_shown(&config)?;
        menu.show(&config)?;
        let (shown, keys): (bool, Vec<String>) =
            (ExplorerMenu::is_shown(&config)?, registry.keys()?);
        let watched: bool = menu.switch().load(Ordering::Relaxed);
        menu.hide(&config)?;
        assert_eq!((shown_by_default, shown, watched), (false, true, true));
        assert!(!menu.switch().load(Ordering::Relaxed));
        assert_eq!(keys, KEYS);
        assert!(!ExplorerMenu::is_shown(&config)?);
        assert_eq!(registry.keys()?, Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn hide_of_an_entry_already_gone_turns_the_setting_off() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let config: ConfigStore = config(&scratch);
        config.update(|saved| saved.explorer_menu = Some(PathBuf::from(EXE)))?;
        FakeRegistry::default().menu(EXE).hide(&config)?;
        assert!(!ExplorerMenu::is_shown(&config)?);
        Ok(())
    }

    #[test]
    fn hide_that_leaves_the_key_fails_and_keeps_the_setting_on() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let config: ConfigStore = config(&scratch);
        let menu: ExplorerMenu = FakeRegistry::failing(&["delete"]).menu(EXE);
        menu.show(&config)?;
        assert!(menu.hide(&config).is_err());
        assert!(ExplorerMenu::is_shown(&config)?);
        Ok(())
    }

    #[test]
    fn hide_that_cannot_check_the_key_fails_and_keeps_the_setting_on() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let config: ConfigStore = config(&scratch);
        let menu: ExplorerMenu = FakeRegistry::failing(&["delete", "query"]).menu(EXE);
        menu.show(&config)?;
        assert!(menu.hide(&config).is_err());
        assert!(ExplorerMenu::is_shown(&config)?);
        assert!(menu.switch().load(Ordering::Relaxed));
        Ok(())
    }

    #[test]
    fn show_that_cannot_write_fails_and_leaves_the_setting_off() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let config: ConfigStore = config(&scratch);
        let menu: ExplorerMenu = FakeRegistry::failing(&["add"]).menu(EXE);
        assert!(menu.show(&config).is_err());
        assert!(!ExplorerMenu::is_shown(&config)?);
        Ok(())
    }

    #[test]
    fn refresh_rewrites_the_entry_only_when_fortress_moved() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (registry, config): (FakeRegistry, ConfigStore) =
            (FakeRegistry::default(), config(&scratch));
        let moved: &str = r"D:\Apps\fortress.exe";
        registry.menu(EXE).refresh(&config)?;
        let runs_while_off: usize = registry.runs()?.len();
        registry.menu(EXE).show(&config)?;
        let runs_once_shown: usize = registry.runs()?.len();
        registry.menu(EXE).refresh(&config)?;
        let runs_unmoved: usize = registry.runs()?.len();
        registry.menu(moved).refresh(&config)?;
        let command: String = format!("\"{moved}\" --add \"%1\"");
        assert_eq!((runs_while_off, runs_unmoved), (0, runs_once_shown));
        assert!(registry.runs()?.concat().contains(&command));
        assert_eq!(
            config.load()?.and_then(|saved| saved.explorer_menu),
            Some(PathBuf::from(moved))
        );
        Ok(())
    }
}
