//! The native window: a system webview showing the local UI, plus file drops.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::Result;
use image::{ImageBuffer, ImageFormat, Rgba};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder, EventLoopProxy};
use tao::window::{Fullscreen, Icon, Theme, UserAttentionType, Window, WindowBuilder};
use wry::{DragDropEvent, NewWindowResponse, PageLoadEvent, WebContext, WebView, WebViewBuilder};

use crate::grants::{GrantKind, Grants};
use fortress_core::journal;

const BACKGROUND: (u8, u8, u8, u8) = (10, 10, 11, 255);
const WINDOW_ICON_PNG: &[u8] = include_bytes!("../assets/icon-256.png");
const SAVE_TITLE: &str = "Save an unencrypted copy";
/// Where `WebView2` keeps crash dumps inside its user data folder.
const CRASH_REPORTS: [&str; 3] = ["EBWebView", "Crashpad", "reports"];

/// What the page is told while files are dragged over the window.
#[derive(Debug)]
enum PageEvent {
    DragEnter,
    DragLeave,
    Drop(Vec<String>),
    /// Items from Explorer wait for an answer; the page asks the server which.
    Handoff,
}

impl PageEvent {
    fn script(&self) -> Result<String> {
        Ok(match self {
            Self::DragEnter => "window.fortressNative?.dragEnter()".to_owned(),
            Self::DragLeave => "window.fortressNative?.dragLeave()".to_owned(),
            Self::Drop(paths) => format!(
                "window.fortressNative?.drop({})",
                serde_json::to_string(paths)?
            ),
            Self::Handoff => "window.fortressNative?.handoff()".to_owned(),
        })
    }

    /// Any program running as the user can hand items over, so a hand-off only flashes the
    /// taskbar button: raising the window could show an unlocked vault to whoever is at the PC.
    fn attention(&self) -> Option<UserAttentionType> {
        matches!(self, Self::Handoff).then_some(UserAttentionType::Informational)
    }
}

/// Work for the event-loop thread, the only one allowed to touch the window.
#[derive(Debug)]
enum NativeEvent {
    Page(PageEvent),
    /// The page has loaded: the window shows only then, so it never flashes white first.
    Loaded,
    ContentProtection(bool),
    FullScreen(bool),
}

/// The page asks for full screen (the photo viewer) with one of these IPC messages.
fn full_screen_request(message: &str) -> Option<bool> {
    match message {
        "fullScreen:on" => Some(true),
        "fullScreen:off" => Some(false),
        _ => None,
    }
}

fn on_page_message(proxy: &EventLoopProxy<NativeEvent>, message: &str) {
    match full_screen_request(message) {
        Some(on) => send(proxy, NativeEvent::FullScreen(on)),
        None => journal::error("unknown page message ignored"),
    }
}

fn send(proxy: &EventLoopProxy<NativeEvent>, event: NativeEvent) {
    if let Err(error) = proxy.send_event(event) {
        journal::error(&format!("window event lost: {error}"));
    }
}

/// Turns screen-capture protection on or off from any thread.
pub struct CaptureSwitch(Mutex<EventLoopProxy<NativeEvent>>);

impl CaptureSwitch {
    pub fn set(&self, protected: bool) {
        match self.0.lock() {
            Ok(proxy) => send(&proxy, NativeEvent::ContentProtection(protected)),
            Err(_) => journal::error("capture switch lock poisoned"),
        }
    }
}

/// Dropped paths are granted for import, then handed to the page.
fn on_drag_drop(proxy: &EventLoopProxy<NativeEvent>, grants: &Grants, event: DragDropEvent) {
    match event {
        DragDropEvent::Enter { .. } => send(proxy, NativeEvent::Page(PageEvent::DragEnter)),
        DragDropEvent::Leave => send(proxy, NativeEvent::Page(PageEvent::DragLeave)),
        DragDropEvent::Drop { paths, .. } => {
            let usable: Vec<PathBuf> = paths
                .into_iter()
                .filter(|path| path.to_str().is_some())
                .collect();
            let names: Vec<String> = usable
                .iter()
                .filter_map(|path| path.to_str().map(str::to_owned))
                .collect();
            match grants.allow(GrantKind::Import, usable) {
                Ok(()) => send(proxy, NativeEvent::Page(PageEvent::Drop(names))),
                Err(error) => journal::error(&format!(
                    "dropped items ignored: {}",
                    journal::reason(&error)
                )),
            }
        }
        _ => {}
    }
}

/// A download leaves the vault decrypted, so the user picks where each copy goes.
/// `path` comes in as the browser's default (the Downloads folder).
fn ask_where_to_save(path: &mut PathBuf) -> bool {
    let mut dialog: rfd::FileDialog = rfd::FileDialog::new().set_title(SAVE_TITLE);
    if let Some(folder) = path.parent() {
        dialog = dialog.set_directory(folder);
    }
    if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
        dialog = dialog.set_file_name(name);
    }
    accept_choice(dialog.save_file(), path)
}

/// A chosen path replaces the default; no choice cancels the download.
fn accept_choice(choice: Option<PathBuf>, path: &mut PathBuf) -> bool {
    match choice {
        Some(chosen) => {
            *path = chosen;
            true
        }
        None => false,
    }
}

/// Only pages of the local server may load; a bare prefix test would also let
/// `http://127.0.0.1:5123@evil.example/` or another port through.
fn is_own_page(url: &str, origin: &str) -> bool {
    url == origin
        || url
            .strip_prefix(origin)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn window_icon() -> Result<Icon> {
    let image: ImageBuffer<Rgba<u8>, Vec<u8>> =
        image::load_from_memory_with_format(WINDOW_ICON_PNG, ImageFormat::Png)?.into_rgba8();
    let (width, height): (u32, u32) = image.dimensions();
    Ok(Icon::from_rgba(image.into_raw(), width, height)?)
}

pub struct Launch {
    pub start_url: String,
    pub origin: String,
    pub grants: Grants,
    pub content_protection: bool,
    /// The `WebView2` user data folder.
    pub webview_folder: PathBuf,
    /// False while only chosen files are shown: whoever holds the window may look, not save.
    pub may_save: Box<dyn Fn() -> bool>,
}

/// A crash dump of the page can hold decrypted files, so none is kept past a run.
pub fn remove_crash_reports(webview_folder: &Path) {
    let reports: PathBuf = CRASH_REPORTS
        .iter()
        .fold(webview_folder.to_path_buf(), |path, part| path.join(part));
    match fs::remove_dir_all(&reports) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => journal::error(&format!("could not remove {}: {error}", reports.display())),
    }
}

/// Built before the server starts, so the server can hold a `CaptureSwitch`.
pub struct NativeWindow {
    event_loop: EventLoop<NativeEvent>,
}

impl NativeWindow {
    pub fn create() -> Self {
        Self {
            event_loop: EventLoopBuilder::<NativeEvent>::with_user_event().build(),
        }
    }

    pub fn capture_switch(&self) -> CaptureSwitch {
        CaptureSwitch(Mutex::new(self.event_loop.create_proxy()))
    }

    /// Called when items from Explorer wait: flashes the taskbar button and tells the page.
    pub fn handoff_signal(&self) -> impl Fn() + Send + use<> {
        let proxy: EventLoopProxy<NativeEvent> = self.event_loop.create_proxy();
        move || send(&proxy, NativeEvent::Page(PageEvent::Handoff))
    }

    pub fn run(self, launch: Launch) -> Result<()> {
        let event_loop: EventLoop<NativeEvent> = self.event_loop;
        let window: Window = WindowBuilder::new()
            .with_title("Fortress")
            .with_inner_size(LogicalSize::new(1280.0, 820.0))
            .with_min_inner_size(LogicalSize::new(760.0, 540.0))
            .with_theme(Some(Theme::Dark))
            .with_visible(false)
            .with_window_icon(Some(window_icon()?))
            .with_content_protection(launch.content_protection)
            .build(&event_loop)?;
        let webview_folder: PathBuf = launch.webview_folder.clone();
        remove_crash_reports(&webview_folder);
        let mut context: WebContext = WebContext::new(Some(webview_folder.clone()));
        let builder: WebViewBuilder<'_> = WebViewBuilder::new_with_web_context(&mut context);
        let webview: WebView =
            configure_webview(builder, event_loop.create_proxy(), launch).build(&window)?;
        event_loop.run(move |event, _, control_flow| {
            *control_flow = ControlFlow::Wait;
            match event {
                Event::UserEvent(NativeEvent::Page(page)) => {
                    if let Some(attention) = page.attention() {
                        window.request_user_attention(Some(attention));
                    }
                    update_page(&webview, &page);
                }
                Event::UserEvent(NativeEvent::Loaded) => window.set_visible(true),
                Event::UserEvent(NativeEvent::ContentProtection(protected)) => {
                    window.set_content_protection(protected);
                }
                Event::UserEvent(NativeEvent::FullScreen(on)) => {
                    window.set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
                }
                Event::WindowEvent {
                    event: WindowEvent::CloseRequested,
                    ..
                } => *control_flow = ControlFlow::Exit,
                Event::LoopDestroyed => remove_crash_reports(&webview_folder),
                _ => {}
            }
        })
    }
}

fn configure_webview(
    builder: WebViewBuilder<'_>,
    proxy: EventLoopProxy<NativeEvent>,
    launch: Launch,
) -> WebViewBuilder<'_> {
    let Launch {
        start_url,
        origin,
        grants,
        may_save,
        ..
    }: Launch = launch;
    let page_proxy: EventLoopProxy<NativeEvent> = proxy.clone();
    let load_proxy: EventLoopProxy<NativeEvent> = proxy.clone();
    without_browser_features(builder)
        .with_url(start_url)
        // InPrivate: WebView2 keeps no history, cache or download list on disk.
        .with_incognito(true)
        .with_background_color(BACKGROUND)
        .with_devtools(cfg!(debug_assertions))
        .with_navigation_handler(move |url| is_own_page(&url, &origin))
        .with_on_page_load_handler(move |event: PageLoadEvent, _: String| {
            if matches!(event, PageLoadEvent::Finished) {
                send(&load_proxy, NativeEvent::Loaded);
            }
        })
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        // The PDF viewer saves through a download too, so this covers it as well.
        .with_download_started_handler(move |_, path| may_save() && ask_where_to_save(path))
        .with_ipc_handler(move |request| on_page_message(&page_proxy, request.body()))
        .with_drag_drop_handler(move |event| {
            on_drag_drop(&proxy, &grants, event);
            true
        })
}

/// No Edge context menu (Save as, Print, Inspect) and no browser shortcuts (Ctrl+S, Ctrl+P,
/// F12, Ctrl+Shift+I): each would reach a decrypted page. The page blocks them too (main.ts).
#[cfg(windows)]
fn without_browser_features(builder: WebViewBuilder<'_>) -> WebViewBuilder<'_> {
    use wry::WebViewBuilderExtWindows;
    builder
        .with_default_context_menus(false)
        .with_browser_accelerator_keys(false)
}

#[cfg(not(windows))]
fn without_browser_features(builder: WebViewBuilder<'_>) -> WebViewBuilder<'_> {
    builder
}

fn update_page(webview: &WebView, event: &PageEvent) {
    match event
        .script()
        .map(|script| webview.evaluate_script(&script))
    {
        Ok(Ok(())) => {}
        Ok(Err(error)) => journal::error(&format!("page update failed: {error}")),
        Err(error) => journal::error(&format!("page update failed: {error:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fortress_core::testing::{ScratchDir, TestResult};

    macro_rules! own_page_tests {
        ($($name:ident: $url:expr => $expected:expr,)*) => {$(
            #[test]
            fn $name() {
                assert_eq!(is_own_page($url, "http://127.0.0.1:5123"), $expected);
            }
        )*};
    }

    own_page_tests! {
        is_own_page_accepts_the_origin: "http://127.0.0.1:5123" => true,
        is_own_page_accepts_a_path: "http://127.0.0.1:5123/launch?token=x" => true,
        is_own_page_rejects_userinfo_tricks: "http://127.0.0.1:5123@evil.example/" => false,
        is_own_page_rejects_a_longer_port: "http://127.0.0.1:51234/" => false,
        is_own_page_rejects_other_sites: "https://example.com/" => false,
    }

    #[test]
    fn accept_choice_with_a_chosen_path_saves_there() {
        let mut path: PathBuf = PathBuf::from("C:/Users/me/Downloads/report.pdf");
        assert!(accept_choice(
            Some(PathBuf::from("D:/report.pdf")),
            &mut path
        ));
        assert_eq!(path, PathBuf::from("D:/report.pdf"));
    }

    #[test]
    fn accept_choice_without_a_choice_cancels_and_keeps_the_path() {
        let mut path: PathBuf = PathBuf::from("C:/Users/me/Downloads/report.pdf");
        assert!(!accept_choice(None, &mut path));
        assert_eq!(path, PathBuf::from("C:/Users/me/Downloads/report.pdf"));
    }

    #[test]
    fn page_event_drop_passes_the_paths_as_json() -> Result<()> {
        let event: PageEvent = PageEvent::Drop(vec!["C:\\a \"b\".txt".to_owned()]);
        assert_eq!(
            event.script()?,
            r#"window.fortressNative?.drop(["C:\\a \"b\".txt"])"#
        );
        Ok(())
    }

    #[test]
    fn page_event_handoff_names_no_path() -> Result<()> {
        assert_eq!(
            PageEvent::Handoff.script()?,
            "window.fortressNative?.handoff()"
        );
        Ok(())
    }

    #[test]
    fn page_event_attention_flashes_only_for_a_handoff() {
        let attention: [Option<UserAttentionType>; 3] = [
            PageEvent::Handoff.attention(),
            PageEvent::DragEnter.attention(),
            PageEvent::Drop(Vec::new()).attention(),
        ];
        assert_eq!(
            attention,
            [Some(UserAttentionType::Informational), None, None]
        );
    }

    #[test]
    fn remove_crash_reports_deletes_the_dumps_and_keeps_the_rest() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let crashpad: PathBuf = scratch.0.join("EBWebView").join("Crashpad");
        fs::create_dir_all(crashpad.join("reports"))?;
        fs::write(crashpad.join("reports").join("dump.dmp"), b"page memory")?;
        fs::write(crashpad.join("settings.dat"), b"kept")?;
        remove_crash_reports(&scratch.0);
        assert!(!crashpad.join("reports").exists());
        assert!(crashpad.join("settings.dat").exists());
        Ok(())
    }

    #[test]
    fn remove_crash_reports_without_any_does_nothing() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        remove_crash_reports(&scratch.0);
        assert!(scratch.0.exists());
        Ok(())
    }

    #[test]
    fn full_screen_request_reads_only_the_known_messages() {
        assert_eq!(
            [
                "fullScreen:on",
                "fullScreen:off",
                "fullScreen:maybe",
                "",
                "FULLSCREEN:ON"
            ]
            .map(full_screen_request),
            [Some(true), Some(false), None, None, None]
        );
    }

    #[test]
    fn window_icon_decodes_the_embedded_png() {
        assert!(window_icon().is_ok());
    }
}
