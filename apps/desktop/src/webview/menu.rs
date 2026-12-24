//! The menu of the right mouse button.
//!
//! In text fields it is WebKit's own, cut down to editing and spelling. In a message it is ours. It
//! has nothing that writes to the disk or connects to anything. Where the interface has a menu of its
//! own it keeps this one from appearing (see `ui/src/lib/ipc/tauri.ts`).

use super::{Said, is_mail_link, thin_out};
use crate::language::say;
use std::rc::Rc;
use webkit2gtk::gio::SimpleAction;
use webkit2gtk::{
    ContextMenu, ContextMenuAction as Action, ContextMenuExt as _, ContextMenuItem,
    ContextMenuItemExt as _, HitTestResult, HitTestResultExt as _, WebView, WebViewExt as _,
};

const EDITING: &[Action] = &[
    Action::SpellingGuess,
    Action::NoGuessesFound,
    Action::IgnoreSpelling,
    Action::LearnSpelling,
    Action::Cut,
    Action::Copy,
    Action::Paste,
    Action::PasteAsPlainText,
    Action::Delete,
    Action::SelectAll,
    Action::InsertEmoji,
];

pub fn attach(view: &WebView, said: Rc<impl Fn(Said) + 'static>) {
    view.connect_context_menu(move |_, menu, _, hit| {
        if hit.context_is_editable() {
            keep(menu, EDITING);
        } else {
            menu.remove_all();
            in_message(menu, hit, &said);
        }
        // An empty menu would still be a small box on the screen.
        menu.n_items() == 0
    });
}

fn in_message(menu: &ContextMenu, hit: &HitTestResult, said: &Rc<impl Fn(Said) + 'static>) {
    let link = hit
        .link_uri()
        .filter(|_| hit.context_is_link())
        .filter(|u| is_mail_link(u));
    if let Some(href) = link {
        // WebKit finds the actions by their names, so each needs its own.
        let add = |name: &str, label: &str, what: Said| {
            let action = SimpleAction::new(name, None);
            let said = said.clone();
            action.connect_activate(move |_, _| said(what.clone()));
            menu.append(&ContextMenuItem::from_gaction(&action, label, None));
        };
        add(
            "open-link",
            say("Open link"),
            Said::Follow(href.to_string()),
        );
        add(
            "copy-link",
            say("Copy link address"),
            Said::CopyLink(href.to_string()),
        );
        menu.append(&ContextMenuItem::new_separator());
    }
    if hit.context_is_selection() {
        menu.append(&ContextMenuItem::from_stock_action(Action::Copy));
    }
    menu.append(&ContextMenuItem::from_stock_action(Action::SelectAll));
}

/// Remove everything else, and the lines that then separate nothing.
fn keep(menu: &ContextMenu, wanted: &[Action]) {
    let items = menu.items();
    let entries: Vec<_> = items
        .iter()
        .map(|i| (!i.is_separator()).then(|| wanted.contains(&i.stock_action())))
        .collect();
    for (item, stays) in items.iter().zip(thin_out(&entries)) {
        if !stays {
            menu.remove(item);
        }
    }
}
