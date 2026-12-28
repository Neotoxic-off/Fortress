//! The native window: a system webview showing the local UI, plus file drops.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Result, bail};
use image::{ImageBuffer, ImageFormat, Rgba};
use tao::dpi::LogicalSize;
use tao::error::ExternalError;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder, EventLoopProxy};
use tao::window::{
    Fullscreen, Icon, ResizeDirection, Theme, UserAttentionType, Window, WindowBuilder,
};
use wry::{DragDropEvent, NewWindowResponse, PageLoadEvent, WebContext, WebView, WebViewBuilder};

use crate::grants::{GrantKind, Grants};
use crate::server::{PickMode, Picker, remove_crash_reports};
use fortress_core::journal;
use fortress_core::share;

const WINDOW_ICON_PNG: &[u8] = include_bytes!("../assets/icon-256.png");
const SAVE_TITLE: &str = "Save an unencrypted copy";
const WEBVIEW_VARIABLE_PREFIX: &str = "WEBVIEW2_";

/// What the page is told while files are dragged over the window.
#[derive(Debug)]
enum PageEvent {
    DragEnter,
    DragLeave,
    Drop(Vec<String>),
    /// Items from Explorer wait for an answer; the page asks the server which.
    Handoff,
    /// The server locked the vault on its own: the page shows the lock screen at once.
    Locked,
    /// The title bar shows Restore instead of Maximize while the window is maximized.
    Maximized(bool),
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
            Self::Locked => "window.fortressNative?.locked()".to_owned(),
            Self::Maximized(maximized) => format!("window.fortressNative?.maximized({maximized})"),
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
    Request(PageRequest),
}

/// What the page may ask of the window: full screen for the photo viewer, and the buttons, drag
/// and edges of its own title bar (the window has no system frame).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PageRequest {
    FullScreen(bool),
    Minimize,
    ToggleMaximize,
    Close,
    /// Closes the window, then starts the program again: an update took its place.
    Restart,
    Drag,
    Resize(ResizeDirection),
}

/// Reads one IPC message; anything outside the fixed set is None.
fn page_request(message: &str) -> Option<PageRequest> {
    Some(match message {
        "fullScreen:on" => PageRequest::FullScreen(true),
        "fullScreen:off" => PageRequest::FullScreen(false),
        "window:minimize" => PageRequest::Minimize,
        "window:maximize" => PageRequest::ToggleMaximize,
        "window:close" => PageRequest::Close,
        "window:restart" => PageRequest::Restart,
        "window:drag" => PageRequest::Drag,
        _ => PageRequest::Resize(resize_direction(message.strip_prefix("window:resize-")?)?),
    })
}

/// The edge or corner the page names in `window:resize-<edge>`.
fn resize_direction(edge: &str) -> Option<ResizeDirection> {
    Some(match edge {
        "n" => ResizeDirection::North,
        "s" => ResizeDirection::South,
        "e" => ResizeDirection::East,
        "w" => ResizeDirection::West,
        "ne" => ResizeDirection::NorthEast,
        "nw" => ResizeDirection::NorthWest,
        "se" => ResizeDirection::SouthEast,
        "sw" => ResizeDirection::SouthWest,
        _ => return None,
    })
}

fn on_page_message(proxy: &EventLoopProxy<NativeEvent>, message: &str) {
    match page_request(message) {
        Some(request) => send(proxy, NativeEvent::Request(request)),
        None => journal::error("unknown page message ignored"),
    }
}

/// Carries out a page request on the event-loop thread; Close and Restart end the loop.
fn apply_request(window: &Window, request: PageRequest) -> ControlFlow {
    let moved: Result<(), ExternalError> = match request {
        PageRequest::Close | PageRequest::Restart => return ControlFlow::Exit,
        PageRequest::FullScreen(on) => {
            window.set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
            Ok(())
        }
        PageRequest::Minimize => {
            window.set_minimized(true);
            Ok(())
        }
        PageRequest::ToggleMaximize => {
            window.set_maximized(!window.is_maximized());
            Ok(())
        }
        PageRequest::Drag => window.drag_window(),
        PageRequest::Resize(direction) => window.drag_resize_window(direction),
    };
    if let Err(error) = moved {
        journal::error(&format!("window move failed: {error}"));
    }
    ControlFlow::Wait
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

/// Tells the page, from any thread, that the server locked the vault on its own.
pub struct LockSignal(Mutex<EventLoopProxy<NativeEvent>>);

impl LockSignal {
    pub fn send(&self) {
        match self.0.lock() {
            Ok(proxy) => send(&proxy, NativeEvent::Page(PageEvent::Locked)),
            Err(_) => journal::error("lock signal lock poisoned"),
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

/// The file dialogs of Windows.
pub struct NativeDialogs;

impl Picker for NativeDialogs {
    fn pick(&self, mode: PickMode) -> Result<Vec<PathBuf>> {
        Ok(show_picker(mode))
    }
}

fn show_picker(mode: PickMode) -> Vec<PathBuf> {
    let dialog: rfd::FileDialog = rfd::FileDialog::new();
    match mode {
        PickMode::Files => dialog.set_title("Import Files").pick_files(),
        PickMode::Version => dialog
            .set_title("Choose the New Version")
            .pick_file()
            .map(|file| vec![file]),
        PickMode::Folders => dialog.set_title("Import Folders").pick_folders(),
        PickMode::Location => dialog
            .set_title("Choose a Folder")
            .pick_folder()
            .map(|folder| vec![folder]),
        PickMode::Export => dialog
            .set_title("Export To")
            .pick_folder()
            .map(|folder| vec![folder]),
        PickMode::Backup => dialog
            .set_title("Back Up To")
            .pick_folder()
            .map(|folder| vec![folder]),
        PickMode::Repair => dialog
            .set_title("Repair From")
            .pick_folder()
            .map(|folder| vec![folder]),
        PickMode::Package => dialog
            .set_title("Open Share Package")
            .add_filter("Fortress share package", &[share::EXTENSION])
            .pick_file()
            .map(|file| vec![file]),
        PickMode::Logins => dialog
            .set_title("Import Passwords")
            .add_filter("Exported passwords", &["csv", "json"])
            .pick_file()
            .map(|file| vec![file]),
    }
    .unwrap_or_default()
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

/// Refuses to go on while a `WEBVIEW2_*` variable is set: `WebView2` reads them over the options
/// Fortress sets, and they can load another browser build, add command-line switches, move its
/// data folder or open a script debugger. Removing them would need `unsafe` (`env::remove_var`).
pub fn check_webview_environment(
    variables: impl IntoIterator<Item = (OsString, OsString)>,
) -> Result<()> {
    let names: Vec<String> = variables
        .into_iter()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .filter(|name| {
            name.to_ascii_uppercase()
                .starts_with(WEBVIEW_VARIABLE_PREFIX)
        })
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    bail!(
        "Fortress does not start while {} is set: it changes the WebView2 browser that shows your \
         vault. Remove it in Windows (search Start for \"Edit environment variables for your \
         account\", or \"Edit the system environment variables\" if it is set for all users), \
         then start Fortress again.",
        names.join(", ")
    )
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
    /// Shown until the page is drawn.
    pub background: [u8; 3],
    /// The `WebView2` user data folder.
    pub webview_folder: PathBuf,
    /// What Restart starts.
    pub program: PathBuf,
    /// Where the window's handle goes once built, for the Windows Hello prompt to sit over it.
    pub window_handle: Arc<OnceLock<isize>>,
    /// False while only chosen files are shown: whoever holds the window may look, not save.
    pub may_save: Box<dyn Fn() -> bool>,
}

fn start_again(program: &Path) {
    if let Err(error) = Command::new(program).spawn() {
        journal::error(&format!("could not start {}: {error}", program.display()));
    }
}

/// Built before the server starts, so the server can hold a `CaptureSwitch`.
pub struct NativeWindow {
    event_loop: EventLoop<NativeEvent>,
}

impl NativeWindow {
    #[must_use]
    pub fn create() -> Self {
        Self {
            event_loop: EventLoopBuilder::<NativeEvent>::with_user_event().build(),
        }
    }

    #[must_use]
    pub fn capture_switch(&self) -> CaptureSwitch {
        CaptureSwitch(Mutex::new(self.event_loop.create_proxy()))
    }

    #[must_use]
    pub fn lock_signal(&self) -> LockSignal {
        LockSignal(Mutex::new(self.event_loop.create_proxy()))
    }

    /// Called when items from Explorer wait: flashes the taskbar button and tells the page.
    pub fn handoff_signal(&self) -> impl Fn() + Send + use<> {
        let proxy: EventLoopProxy<NativeEvent> = self.event_loop.create_proxy();
        move || send(&proxy, NativeEvent::Page(PageEvent::Handoff))
    }

    pub fn run(self, launch: Launch, on_close: impl Fn() + 'static) -> Result<()> {
        let event_loop: EventLoop<NativeEvent> = self.event_loop;
        let window: Window = with_system_shadow(WindowBuilder::new())
            .with_title("Fortress")
            .with_inner_size(LogicalSize::new(1280.0, 820.0))
            .with_min_inner_size(LogicalSize::new(760.0, 540.0))
            .with_theme(Some(Theme::Dark))
            .with_decorations(false)
            .with_visible(false)
            .with_window_icon(Some(window_icon()?))
            .with_content_protection(launch.content_protection)
            .build(&event_loop)?;
        publish_handle(&window, &launch.window_handle);
        let webview_folder: PathBuf = launch.webview_folder.clone();
        let program: PathBuf = launch.program.clone();
        let mut restart: bool = false;
        remove_crash_reports(&webview_folder);
        let mut context: WebContext = WebContext::new(Some(webview_folder.clone()));
        let builder: WebViewBuilder<'_> = WebViewBuilder::new_with_web_context(&mut context);
        let webview: WebView =
            configure_webview(builder, event_loop.create_proxy(), launch).build(&window)?;
        let mut shown_maximized: bool = false;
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
                Event::UserEvent(NativeEvent::Request(request)) => {
                    restart = request == PageRequest::Restart;
                    *control_flow = apply_request(&window, request);
                }
                Event::WindowEvent {
                    event: WindowEvent::Resized(_),
                    ..
                } => {
                    let maximized: bool = window.is_maximized();
                    if maximized != shown_maximized {
                        shown_maximized = maximized;
                        update_page(&webview, &PageEvent::Maximized(maximized));
                    }
                }
                Event::WindowEvent {
                    event: WindowEvent::CloseRequested,
                    ..
                } => *control_flow = ControlFlow::Exit,
                Event::LoopDestroyed => {
                    on_close();
                    remove_crash_reports(&webview_folder);
                    if restart {
                        start_again(&program);
                    }
                }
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
        background: [red, green, blue],
        ..
    }: Launch = launch;
    let page_proxy: EventLoopProxy<NativeEvent> = proxy.clone();
    let load_proxy: EventLoopProxy<NativeEvent> = proxy.clone();
    without_browser_features(builder)
        .with_url(start_url)
        // InPrivate: WebView2 keeps no history, cache or download list on disk.
        .with_incognito(true)
        .with_background_color((red, green, blue, u8::MAX))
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

/// The page draws its own title bar; the system still draws the shadow and, on Windows 11, the
/// rounded corners of the undecorated window.
#[cfg(windows)]
fn with_system_shadow(builder: WindowBuilder) -> WindowBuilder {
    use tao::platform::windows::WindowBuilderExtWindows;
    builder.with_undecorated_shadow(true)
}

#[cfg(not(windows))]
fn with_system_shadow(builder: WindowBuilder) -> WindowBuilder {
    builder
}

#[cfg(windows)]
fn publish_handle(window: &Window, slot: &OnceLock<isize>) {
    use tao::platform::windows::WindowExtWindows;
    if slot.set(window.hwnd()).is_err() {
        journal::error("the window handle was published already");
    }
}

#[cfg(not(windows))]
fn publish_handle(_: &Window, _: &OnceLock<isize>) {}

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

    fn variables(names: &[&str]) -> Vec<(OsString, OsString)> {
        names
            .iter()
            .map(|name| (OsString::from(name), OsString::from("C:\\elsewhere")))
            .collect()
    }

    macro_rules! webview_environment_tests {
        ($($name:ident: $names:expr => $allowed:expr,)*) => {$(
            #[test]
            fn $name() {
                assert_eq!(check_webview_environment(variables(&$names)).is_ok(), $allowed);
            }
        )*};
    }

    webview_environment_tests! {
        check_webview_environment_without_variables_allows_the_start: [] => true,
        check_webview_environment_with_other_variables_allows_the_start: ["PATH", "MY_WEBVIEW2_FOLDER"] => true,
        check_webview_environment_refuses_additional_arguments: ["WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"] => false,
        check_webview_environment_refuses_a_browser_folder: ["WEBVIEW2_BROWSER_EXECUTABLE_FOLDER"] => false,
        check_webview_environment_refuses_a_user_data_folder: ["WEBVIEW2_USER_DATA_FOLDER"] => false,
        check_webview_environment_refuses_a_release_channel: ["WEBVIEW2_RELEASE_CHANNEL_PREFERENCE"] => false,
        check_webview_environment_refuses_a_debugger_pipe: ["WEBVIEW2_PIPE_FOR_SCRIPT_DEBUGGER"] => false,
        check_webview_environment_refuses_a_name_in_lower_case: ["webview2_user_data_folder"] => false,
    }

    #[test]
    fn check_webview_environment_names_every_variable_set() {
        let refusal: String = check_webview_environment(variables(&[
            "WEBVIEW2_USER_DATA_FOLDER",
            "PATH",
            "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
        ]))
        .err()
        .map_or_default(|error| error.to_string());
        assert!(refusal.starts_with(
            "Fortress does not start while WEBVIEW2_USER_DATA_FOLDER, \
             WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS is set:"
        ));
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
    fn page_event_locked_tells_the_page_to_show_the_lock() -> Result<()> {
        assert_eq!(
            PageEvent::Locked.script()?,
            "window.fortressNative?.locked()"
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
    fn remove_crash_reports_without_any_does_nothing() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        remove_crash_reports(&scratch.0);
        assert!(scratch.0.exists());
        Ok(())
    }

    macro_rules! page_request_tests {
        ($($name:ident: $message:expr => $expected:expr,)*) => {$(
            #[test]
            fn $name() {
                assert_eq!(page_request($message), $expected);
            }
        )*};
    }

    page_request_tests! {
        page_request_reads_full_screen_on: "fullScreen:on" => Some(PageRequest::FullScreen(true)),
        page_request_reads_full_screen_off: "fullScreen:off" => Some(PageRequest::FullScreen(false)),
        page_request_reads_minimize: "window:minimize" => Some(PageRequest::Minimize),
        page_request_reads_maximize: "window:maximize" => Some(PageRequest::ToggleMaximize),
        page_request_reads_close: "window:close" => Some(PageRequest::Close),
        page_request_reads_restart: "window:restart" => Some(PageRequest::Restart),
        page_request_reads_drag: "window:drag" => Some(PageRequest::Drag),
        page_request_reads_an_edge: "window:resize-n" => Some(PageRequest::Resize(ResizeDirection::North)),
        page_request_reads_a_corner: "window:resize-sw" => Some(PageRequest::Resize(ResizeDirection::SouthWest)),
        page_request_ignores_an_unknown_edge: "window:resize-up" => None,
        page_request_ignores_a_bare_resize: "window:resize-" => None,
        page_request_ignores_other_case: "FULLSCREEN:ON" => None,
        page_request_ignores_unknown_values: "fullScreen:maybe" => None,
        page_request_ignores_an_empty_message: "" => None,
        page_request_ignores_trailing_text: "window:close " => None,
    }

    #[test]
    fn resize_direction_reads_every_edge_and_corner() {
        assert_eq!(
            ["n", "s", "e", "w", "ne", "nw", "se", "sw"].map(resize_direction),
            [
                Some(ResizeDirection::North),
                Some(ResizeDirection::South),
                Some(ResizeDirection::East),
                Some(ResizeDirection::West),
                Some(ResizeDirection::NorthEast),
                Some(ResizeDirection::NorthWest),
                Some(ResizeDirection::SouthEast),
                Some(ResizeDirection::SouthWest),
            ]
        );
    }

    #[test]
    fn page_event_maximized_passes_the_state() -> Result<()> {
        assert_eq!(
            PageEvent::Maximized(true).script()?,
            "window.fortressNative?.maximized(true)"
        );
        Ok(())
    }

    #[test]
    fn window_icon_decodes_the_embedded_png() {
        assert!(window_icon().is_ok());
    }
}
