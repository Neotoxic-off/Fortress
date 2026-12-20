//! The native window: a system webview showing the local UI, plus file drops.

use std::path::PathBuf;

use anyhow::Result;
use image::ImageFormat;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Icon, Theme, WindowBuilder};
use wry::{DragDropEvent, NewWindowResponse, WebViewBuilder};

use crate::grants::{GrantKind, Grants};
use crate::journal;

const BACKGROUND: (u8, u8, u8, u8) = (17, 11, 16, 255);
const WINDOW_ICON_PNG: &[u8] = include_bytes!("../assets/icon-256.png");

#[derive(Debug)]
enum NativeEvent {
    DragEnter,
    DragLeave,
    Drop(Vec<String>),
}

impl NativeEvent {
    fn script(&self) -> Result<String> {
        Ok(match self {
            Self::DragEnter => "window.fortressNative?.dragEnter()".to_owned(),
            Self::DragLeave => "window.fortressNative?.dragLeave()".to_owned(),
            Self::Drop(paths) => format!(
                "window.fortressNative?.drop({})",
                serde_json::to_string(paths)?
            ),
        })
    }
}

fn send(proxy: &EventLoopProxy<NativeEvent>, event: NativeEvent) {
    if let Err(error) = proxy.send_event(event) {
        journal::error(&format!("window event lost: {error}"));
    }
}

/// Dropped paths are granted for import, then handed to the page.
fn on_drag_drop(proxy: &EventLoopProxy<NativeEvent>, grants: &Grants, event: DragDropEvent) {
    match event {
        DragDropEvent::Enter { .. } => send(proxy, NativeEvent::DragEnter),
        DragDropEvent::Leave => send(proxy, NativeEvent::DragLeave),
        DragDropEvent::Drop { paths, .. } => {
            let usable: Vec<PathBuf> = paths
                .into_iter()
                .filter(|path| path.to_str().is_some())
                .collect();
            let names = usable
                .iter()
                .filter_map(|path| path.to_str().map(str::to_owned))
                .collect();
            match grants.allow(GrantKind::Import, usable) {
                Ok(()) => send(proxy, NativeEvent::Drop(names)),
                Err(error) => journal::error(&format!("dropped items ignored: {error:#}")),
            }
        }
        _ => {}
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
    let image =
        image::load_from_memory_with_format(WINDOW_ICON_PNG, ImageFormat::Png)?.into_rgba8();
    let (width, height) = image.dimensions();
    Ok(Icon::from_rgba(image.into_raw(), width, height)?)
}

pub fn run(start_url: &str, origin: String, grants: Grants) -> Result<()> {
    let event_loop = EventLoopBuilder::<NativeEvent>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("Fortress")
        .with_inner_size(LogicalSize::new(1280.0, 820.0))
        .with_min_inner_size(LogicalSize::new(760.0, 540.0))
        .with_theme(Some(Theme::Dark))
        .with_window_icon(Some(window_icon()?))
        .build(&event_loop)?;
    let proxy = event_loop.create_proxy();
    let webview = WebViewBuilder::new()
        .with_url(start_url)
        .with_background_color(BACKGROUND)
        .with_devtools(cfg!(debug_assertions))
        .with_navigation_handler(move |url| is_own_page(&url, &origin))
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_drag_drop_handler(move |event| {
            on_drag_drop(&proxy, &grants, event);
            true
        })
        .build(&window)?;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(native) => match native
                .script()
                .map(|script| webview.evaluate_script(&script))
            {
                Ok(Ok(())) => {}
                Ok(Err(error)) => journal::error(&format!("page update failed: {error}")),
                Err(error) => journal::error(&format!("page update failed: {error:#}")),
            },
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => *control_flow = ControlFlow::Exit,
            _ => {}
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn window_icon_decodes_the_embedded_png() {
        assert!(window_icon().is_ok());
    }
}
