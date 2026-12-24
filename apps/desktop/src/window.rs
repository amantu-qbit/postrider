//! The window, from its creation to its end.

use crate::dirs::Dirs;
use crate::flow::Input;
use crate::geometry::{Area, Geometry, SMALLEST, ZOOM};
use crate::main_thread::on_main;
use crate::shell::Shell;
use crate::webview::{self, Said};
use crate::{NAME, theme};
use pr_types::api::{AppEvent, Theme};
use pr_types::{Error, Result};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tauri::webview::{NewWindowResponse, PageLoadEvent, PermissionResponse};
use tauri::{
    AppHandle, DragDropEvent, Manager as _, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    WindowEvent,
};

pub const LABEL: &str = "main";

/// Between the moment the interface has its data and the moment it is on the screen.
const PAINTING: Duration = Duration::from_millis(40);
/// The window appears after this in any case, for example while the keychain waits for the user.
const LATEST: Duration = Duration::from_millis(1500);
/// While a window is being resized or maximised its size changes many times.
const SETTLED: Duration = Duration::from_millis(300);
/// A page that crashes again and again is reloaded more and more slowly.
const CALM: Duration = Duration::from_secs(60);
const LONGEST_PAUSE: u64 = 30;

/// The interface dresses itself when it has its settings. Until then, which can take as long as the
/// user needs to unlock the keychain, it would shine white on a dark desktop. The webview knows from
/// `theme::apply` what the user wants. Runs before the page, in some webviews even before `<html>`.
const DRESS_EARLY: &str = "(() => {
    const dress = () => {
        const root = document.documentElement;
        if (root) root.dataset.theme ??= matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light';
        return !!root;
    };
    if (!dress()) new MutationObserver((_, me) => dress() && me.disconnect()).observe(document, { childList: true });
})();";

/// What is known about the window while there is one, and between two of them.
pub struct Frame {
    file: PathBuf,
    geometry: Mutex<Geometry>,
    open: AtomicBool,
    shown: AtomicBool,
    /// Counts openings and changes of size, so that late timers know that they are late.
    openings: AtomicU64,
    changes: AtomicU64,
    token: Mutex<Option<String>>,
    crashes: Mutex<(u32, Option<Instant>)>,
}

impl Frame {
    pub fn new(dirs: &Dirs) -> Self {
        let file = dirs.data.join("window.json");
        Self {
            geometry: Mutex::new(Geometry::load(&file)),
            file,
            open: AtomicBool::new(false),
            shown: AtomicBool::new(false),
            openings: AtomicU64::new(0),
            changes: AtomicU64::new(0),
            token: Mutex::new(None),
            crashes: Mutex::new((0, None)),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open.load(Ordering::Acquire)
    }

    fn geometry(&self) -> Geometry {
        *self.geometry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Size of what is in the window, in percent.
    pub fn zoom(&self) -> u32 {
        self.geometry().zoom
    }

    fn scale(&self) -> f64 {
        f64::from(self.zoom()) / 100.0
    }

    /// How long to wait before the page is loaded again after a crash.
    fn pause(&self) -> Duration {
        let mut crashes = self.crashes.lock().unwrap_or_else(PoisonError::into_inner);
        let recent = crashes.1.is_some_and(|t| t.elapsed() < CALM);
        crashes.0 = if recent {
            crashes.0.saturating_add(1)
        } else {
            0
        };
        crashes.1 = Some(Instant::now());
        match crashes.0 {
            0 => Duration::ZERO,
            n => Duration::from_secs(
                1u64.checked_shl(n)
                    .map_or(LONGEST_PAUSE, |s| s.min(LONGEST_PAUSE)),
            ),
        }
    }
}

/// Do something with the window, if there is one.
fn with(shell: &Shell, work: impl FnOnce(&WebviewWindow) -> tauri::Result<()>) {
    if let Some(window) = shell.app().get_webview_window(LABEL)
        && work(&window).is_err()
    {
        tracing::debug!("the window did not do what it was told");
    }
}

/// Create it, hidden. It appears when [`reveal_soon`] says so.
pub async fn open(shell: &Arc<Shell>, token: Option<String>) -> Result<()> {
    let frame = &shell.frame;
    frame.shown.store(false, Ordering::Release);
    *frame.token.lock().unwrap_or_else(PoisonError::into_inner) = token;
    let opening = frame.openings.fetch_add(1, Ordering::AcqRel) + 1;
    let s = shell.clone();
    // On Windows the main thread has to be free to answer while a webview is made.
    #[cfg(windows)]
    let built = build(&s);
    #[cfg(not(windows))]
    let built = on_main(shell.app(), move || build(&s)).await?;
    built.map_err(|e| Error::internal("The window cannot be opened").with_detail(e.to_string()))?;
    frame.open.store(true, Ordering::Release);
    let s = shell.clone();
    tokio::spawn(async move {
        tokio::time::sleep(LATEST).await;
        if s.frame.openings.load(Ordering::Acquire) == opening {
            reveal(&s).await;
        }
    });
    Ok(())
}

/// The interface has got what it shows first. There is no message for "painted": as long as the
/// window is hidden nothing is painted at all.
pub fn reveal_soon(shell: &Arc<Shell>) {
    if !shell.frame.shown.load(Ordering::Acquire) {
        tracing::debug!("the interface has its data");
        let s = shell.clone();
        tokio::spawn(async move {
            tokio::time::sleep(PAINTING).await;
            reveal(&s).await;
        });
    }
}

async fn reveal(shell: &Arc<Shell>) {
    if shell.frame.is_open() && !shell.frame.shown.swap(true, Ordering::AcqRel) {
        let token = shell
            .frame
            .token
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        present(shell, token).await;
    }
}

/// Bring it to the front.
pub async fn raise(shell: &Arc<Shell>, token: Option<String>) {
    if shell.frame.shown.load(Ordering::Acquire) {
        present(shell, token).await;
    } else if token.is_some() {
        *shell
            .frame
            .token
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = token;
    }
}

async fn present(shell: &Arc<Shell>, token: Option<String>) {
    let s = shell.clone();
    let _ = on_main(shell.app(), move || {
        tracing::debug!("the window comes to the front");
        with(&s, |w| {
            #[cfg(target_os = "linux")]
            if let Some(token) = &token {
                use gtk::prelude::GtkWindowExt as _;
                // X11 and Wayland let a window come to the front only with the proof that the user
                // asked for it.
                w.gtk_window()?.set_startup_id(token);
            }
            #[cfg(not(target_os = "linux"))]
            let _ = token;
            w.show()?;
            w.unminimize()?;
            w.set_focus()
        });
    })
    .await;
}

/// Show everything in this size, in percent, and in the next window as well.
pub async fn magnify(shell: &Arc<Shell>, percent: u32) {
    let s = shell.clone();
    let _ = on_main(shell.app(), move || {
        let frame = &s.frame;
        let known = {
            let mut known = frame
                .geometry
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            known.zoom = percent.clamp(*ZOOM.start(), *ZOOM.end());
            *known
        };
        with(&s, |w| w.set_zoom(frame.scale()));
        known.save(&frame.file);
    })
    .await;
}

pub async fn hide(shell: &Arc<Shell>) {
    let s = shell.clone();
    let _ = on_main(shell.app(), move || {
        remember(&s);
        with(&s, |w| w.hide());
    })
    .await;
}

/// Destroy it, and with it the processes of the webview.
pub async fn drop(shell: &Arc<Shell>) {
    let s = shell.clone();
    let _ = on_main(shell.app(), move || {
        remember(&s);
        s.frame.open.store(false, Ordering::Release);
        with(&s, |w| w.destroy());
    })
    .await;
    // One more turn of the main loop, in which the rest is let go.
    let _ = on_main(shell.app(), || {}).await;
}

/// Light or dark, for the frame, the menus and the ground of the page.
pub async fn dress(shell: &Shell, choice: Theme) {
    // Nothing to dress, and to look at the desktop's settings would only cost memory.
    if !shell.frame.is_open() {
        return;
    }
    let app = shell.app().clone();
    let _ = on_main(shell.app(), move || {
        theme::apply(&app, choice);
        if let Some(window) = app.get_webview_window(LABEL) {
            let ground = theme::ground(theme::is_dark(choice));
            let _ = window.set_background_color(Some(ground));
            #[cfg(target_os = "linux")]
            let _ = window.gtk_window().map(|w| theme::fill(&w, ground));
        }
    })
    .await;
}

fn build(shell: &Arc<Shell>) -> tauri::Result<()> {
    let app = shell.app();
    let choice = shell.theme();
    theme::apply(app, choice);
    watch_theme(shell);
    let ground = theme::ground(theme::is_dark(choice));
    let geometry = shell.frame.geometry().fitted(&areas(app));
    let s = shell.clone();
    let on_navigation = move |url: &url::Url| {
        follow(&s, url);
        webview::is_ours(url)
    };
    let s = shell.clone();
    let on_new_window = move |url, _| {
        follow(&s, &url);
        NewWindowResponse::Deny
    };
    let s = shell.clone();
    let mut builder = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::default())
        .title(NAME)
        .inner_size(geometry.width, geometry.height)
        .min_inner_size(SMALLEST.0, SMALLEST.1)
        .maximized(geometry.maximized)
        .visible(false)
        .background_color(ground)
        .initialization_script(DRESS_EARLY)
        .data_directory(shell.dirs().webview.clone())
        .general_autofill_enabled(false)
        .devtools(cfg!(debug_assertions))
        .on_navigation(on_navigation)
        .on_new_window(on_new_window)
        .on_download(|_, _| false)
        .on_permission_request(|_, _| PermissionResponse::Deny)
        .on_page_load(move |_, page| {
            if page.event() == PageLoadEvent::Started {
                s.send(Input::PageLoading);
            }
        });
    if let Some((x, y)) = geometry.position {
        builder = builder.position(x, y);
    }
    // Everything the interface needs comes from this program. Whatever else might want to reach out,
    // now or in a later version of the webview, finds a proxy that does not exist.
    #[cfg(not(target_os = "macos"))]
    if let Ok(nowhere) = "http://127.0.0.1:1".parse() {
        builder = builder.proxy_url(nowhere);
    }
    // F5, Ctrl+P and the like belong to the interface. WebView2 either tells the paths of dropped files or
    // lets the page drag; conversations are dragged to labels, so dropped files reach the page as contents.
    #[cfg(windows)]
    let builder = builder
        .browser_accelerator_keys(false)
        .disable_drag_drop_handler();
    #[cfg(target_os = "macos")]
    let builder = {
        // Would load the page behind a link when the user presses on it.
        let builder = builder.allow_link_preview(false);
        // There the webview knows no folders. Before macOS 14 all installations share one place.
        match <[u8; 16]>::try_from(shell.dirs().tag.as_bytes()) {
            Ok(id) => builder.profile_identifier(id),
            Err(_) => builder,
        }
    };
    let window = builder.build()?;
    #[cfg(target_os = "linux")]
    theme::fill(&window.gtk_window()?, ground);
    window.set_zoom(shell.frame.scale())?;
    let s = shell.clone();
    webview::prepare(&window, move |said| match said {
        Said::Follow(href) => s.send(Input::ShowFor {
            event: AppEvent::FollowLink { href },
            token: None,
        }),
        Said::CopyLink(href) => copy_link(&s, &href),
        Said::Crashed => reload(&s),
    })?;
    let s = shell.clone();
    window.on_window_event(move |event| on_event(&s, event));
    Ok(())
}

/// The page wants to go to this address or open a window for it. It may not, but for the interface
/// this is the only way to hear of clicks in messages.
fn follow(shell: &Shell, url: &url::Url) {
    if webview::is_mail_link(url.as_str()) {
        let href = url.as_str().to_owned();
        if webview::take_copy() {
            copy_link(shell, &href);
        } else {
            shell.send(Input::ShowFor {
                event: AppEvent::FollowLink { href },
                token: None,
            });
        }
    }
}

fn copy_link(shell: &Shell, href: &str) {
    shell
        .page()
        .send("copy-link", &serde_json::json!({ "href": href }));
}

fn watch_theme(shell: &Arc<Shell>) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    let s = shell.clone();
    ONCE.call_once(move || {
        theme::watch(move || {
            let s = s.clone();
            tauri::async_runtime::spawn(async move { s.on_desktop_theme().await });
        });
    });
}

/// Load the page so that nothing of what it has shown is left in memory.
pub fn renew(shell: &Shell) {
    with(shell, webview::renew);
}

/// After a crash of the process that shows the page.
pub fn reload(shell: &Arc<Shell>) {
    let s = shell.clone();
    tauri::async_runtime::spawn(async move {
        let pause = s.frame.pause();
        tracing::error!(
            seconds = pause.as_secs(),
            "the page has crashed and is loaded again"
        );
        tokio::time::sleep(pause).await;
        with(&s, |w| w.reload());
    });
}

fn on_event(shell: &Arc<Shell>, event: &WindowEvent) {
    match event {
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            shell.send(Input::CloseRequested);
        }
        WindowEvent::Resized(_) | WindowEvent::Moved(_) => {
            let change = shell.frame.changes.fetch_add(1, Ordering::AcqRel) + 1;
            let s = shell.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(SETTLED).await;
                if s.frame.changes.load(Ordering::Acquire) == change {
                    let app = s.app().clone();
                    let _ = on_main(&app, move || look(&s)).await;
                }
            });
        }
        WindowEvent::DragDrop(DragDropEvent::Drop { paths, position })
            if !webview::is_own_drag() =>
        {
            let (s, paths) = (shell.clone(), paths.clone());
            let scale = s
                .app()
                .get_webview_window(LABEL)
                .and_then(|w| w.scale_factor().ok())
                .unwrap_or(1.0);
            // In the measure of the page.
            let at = position.to_logical::<f64>(scale * s.frame.scale());
            tauri::async_runtime::spawn(async move { s.dropped(paths, at.x, at.y).await });
        }
        WindowEvent::ThemeChanged(_) => {
            let s = shell.clone();
            tauri::async_runtime::spawn(async move { s.on_desktop_theme().await });
        }
        _ => {}
    }
}

/// Take down where the window is. Its size while maximised says nothing about its usual one.
fn look(shell: &Shell) {
    with(shell, |w| {
        let maximized = w.is_maximized()?;
        let mut known = shell
            .frame
            .geometry
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        known.maximized = maximized;
        if maximized || w.is_minimized()? || w.is_fullscreen()? || !w.is_visible()? {
            return Ok(());
        }
        let scale = w.scale_factor()?;
        let size = w.inner_size()?.to_logical::<f64>(scale);
        let position = w.outer_position()?.to_logical::<f64>(scale);
        *known = Geometry {
            width: size.width,
            height: size.height,
            position: knows_position().then_some((position.x, position.y)),
            maximized,
            zoom: known.zoom,
        };
        Ok(())
    });
}

fn remember(shell: &Shell) {
    if shell.frame.is_open() && shell.frame.shown.load(Ordering::Acquire) {
        look(shell);
        shell.frame.geometry().save(&shell.frame.file);
    }
}

#[cfg(target_os = "linux")]
fn knows_position() -> bool {
    use gtk::prelude::*;
    gtk::gdk::Display::default().is_some_and(|d| d.backend().is_x11())
}

#[cfg(not(target_os = "linux"))]
fn knows_position() -> bool {
    true
}

/// The screens, the first one first.
fn areas(app: &AppHandle) -> Vec<Area> {
    let area = |m: &tauri::Monitor| {
        let work = m.work_area();
        let at = work.position.to_logical::<f64>(m.scale_factor());
        let size = work.size.to_logical::<f64>(m.scale_factor());
        Area {
            x: at.x,
            y: at.y,
            width: size.width,
            height: size.height,
        }
    };
    let first = app.primary_monitor().ok().flatten();
    let all = app.available_monitors().unwrap_or_default();
    first.iter().chain(&all).map(area).collect()
}
