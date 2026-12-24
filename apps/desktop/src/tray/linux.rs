//! A StatusNotifierItem over D-Bus. Plasma, Cinnamon, Xfce, Budgie, MATE and LXQt show it, and so
//! does GNOME with an extension that Ubuntu ships. Where nobody shows it there is no icon, and the
//! program must not hide behind one.

use super::{NAME, OPEN, QUIT, WRITE, Wish, describe};
use crate::language::say;
use ksni::menu::StandardItem;
use ksni::{Handle, Icon, MenuItem, OfflineReason, ToolTip, TrayMethods as _};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::image::Image;

macro_rules! icons {
    ($kind:literal) => {
        [
            include_bytes!(concat!("../../icons/tray/", $kind, "-22.png")).as_slice(),
            include_bytes!(concat!("../../icons/tray/", $kind, "-32.png")),
            include_bytes!(concat!("../../icons/tray/", $kind, "-48.png")),
            include_bytes!(concat!("../../icons/tray/", $kind, "-64.png")),
        ]
    };
}
const PLAIN: [&[u8]; 4] = icons!("colour");
const DOTTED: [&[u8]; 4] = icons!("colour-unread");

type Tell = Arc<dyn Fn(Wish) + Send + Sync>;

pub struct Tray {
    handle: Handle<Item>,
    accepted: Arc<AtomicBool>,
}

struct Item {
    unread: u32,
    icons: Vec<Icon>,
    tell: Tell,
    accepted: Arc<AtomicBool>,
}

impl Tray {
    /// `None` without a session bus. Otherwise the icon appears as soon as something shows it, which
    /// at login may take a while. `tell` must not block.
    pub async fn new(
        _: &tauri::AppHandle,
        tell: impl Fn(Wish) + Send + Sync + 'static,
    ) -> Option<Self> {
        let accepted = Arc::new(AtomicBool::new(true));
        let item = Item {
            unread: 0,
            icons: decode(&PLAIN),
            tell: Arc::new(tell),
            accepted: accepted.clone(),
        };
        // A name on the bus is not possible inside Flatpak and Snap, and nobody needs it.
        match item
            .disable_dbus_name(true)
            .assume_sni_available(true)
            .spawn()
            .await
        {
            Ok(handle) => Some(Self { handle, accepted }),
            Err(_) => {
                tracing::info!("this desktop has no tray");
                None
            }
        }
    }

    /// Whether somebody shows the icon at this moment. Asks instead of trusting what was heard
    /// before, because hiding the window depends on it.
    pub async fn is_visible(&self) -> bool {
        self.accepted.load(Ordering::Acquire)
            && !self.handle.is_closed()
            && somebody_shows_icons().await.unwrap_or(false)
    }

    pub async fn set_unread(&self, unread: u32) {
        self.handle
            .update(move |item| {
                if (item.unread > 0) != (unread > 0) {
                    item.icons = decode(if unread > 0 { &DOTTED } else { &PLAIN });
                }
                item.unread = unread;
            })
            .await;
    }

    /// It speaks another language now.
    pub async fn reword(&self) {
        self.handle.update(|_| {}).await;
    }

    /// Take the icon away before the program has ended, so that nobody clicks on it any more.
    pub async fn close(&self) {
        let _ = tokio::time::timeout(Duration::from_secs(1), self.handle.shutdown()).await;
    }
}

async fn somebody_shows_icons() -> Option<bool> {
    let bus = crate::bus::session().await.ok()?;
    let ask = bus.call_method(
        Some("org.kde.StatusNotifierWatcher"),
        "/StatusNotifierWatcher",
        Some("org.freedesktop.DBus.Properties"),
        "Get",
        &(
            "org.kde.StatusNotifierWatcher",
            "IsStatusNotifierHostRegistered",
        ),
    );
    let answer = tokio::time::timeout(Duration::from_secs(1), ask)
        .await
        .ok()?
        .ok()?;
    let value: zbus::zvariant::OwnedValue = answer.body().deserialize().ok()?;
    bool::try_from(value).ok()
}

fn decode(files: &[&[u8]]) -> Vec<Icon> {
    let argb = |png: &&[u8]| {
        let image = Image::from_bytes(png).ok()?;
        let mut data = image.rgba().to_vec();
        for pixel in data.as_chunks_mut::<4>().0 {
            pixel.rotate_right(1);
        }
        Some(Icon {
            width: i32::try_from(image.width()).ok()?,
            height: i32::try_from(image.height()).ok()?,
            data,
        })
    };
    files.iter().filter_map(argb).collect()
}

/// The desktop sends it next to the click, sometimes a moment later. Without one the window may open
/// behind the others.
fn token() -> Option<String> {
    (0..5).find_map(|_| {
        ksni::current_xdg_activation_token().or_else(|| {
            std::thread::sleep(Duration::from_millis(1));
            None
        })
    })
}

impl ksni::Tray for Item {
    fn id(&self) -> String {
        "postrider".into()
    }
    fn category(&self) -> ksni::Category {
        ksni::Category::Communications
    }
    fn title(&self) -> String {
        NAME.into()
    }
    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icons.clone()
    }
    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: NAME.into(),
            description: describe(self.unread),
            ..ToolTip::default()
        }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        (self.tell)(Wish::Open { token: token() });
    }
    fn menu(&self) -> Vec<MenuItem<Self>> {
        let entry = |label: &'static str, wish: fn() -> Wish| {
            StandardItem {
                label: say(label).into(),
                activate: Box::new(move |item: &mut Self| (item.tell)(wish())),
                ..StandardItem::default()
            }
            .into()
        };
        vec![
            entry(OPEN, || Wish::Open { token: token() }),
            entry(WRITE, || Wish::Write { token: token() }),
            MenuItem::Separator,
            entry(QUIT, || Wish::Quit),
        ]
    }
    fn watcher_online(&self) {
        self.accepted.store(true, Ordering::Release);
        (self.tell)(Wish::Changed);
    }
    fn watcher_offline(&self, _: OfflineReason) -> bool {
        self.accepted.store(false, Ordering::Release);
        (self.tell)(Wish::Changed);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_can_be_drawn() {
        for files in [&PLAIN, &DOTTED] {
            let icons = decode(files);
            assert_eq!(
                icons.iter().map(|i| i.width).collect::<Vec<_>>(),
                [22, 32, 48, 64]
            );
            for i in icons {
                assert_eq!(i.data.len() as i32, i.width * i.height * 4);
                let middle = &i.data[(i.data.len() / 2 + i.width as usize * 2) / 4 * 4..][..4];
                assert_eq!(
                    middle[0], 255,
                    "opaque in the middle, and the first byte is the alpha: {middle:?}"
                );
            }
        }
        assert_ne!(decode(&PLAIN)[0].data, decode(&DOTTED)[0].data);
    }
}
