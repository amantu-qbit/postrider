//! WebView2. Checked by the compiler against its interface, but never run.

use super::{Said, is_mail_link, thin_out};
use crate::language::say;
use std::rc::Rc;
use tauri::WebviewWindow;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND, COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR, COREWEBVIEW2_PROCESS_FAILED_KIND,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED, ICoreWebView2, ICoreWebView2_11,
    ICoreWebView2ContextMenuItem, ICoreWebView2ContextMenuItemCollection,
    ICoreWebView2ContextMenuRequestedEventArgs, ICoreWebView2ContextMenuTarget,
    ICoreWebView2Environment9, ICoreWebView2Settings, ICoreWebView2Settings4,
    ICoreWebView2Settings8,
};
use webview2_com::{
    ContextMenuRequestedEventHandler, CustomItemSelectedEventHandler, ProcessFailedEventHandler,
    take_pwstr,
};
use windows_core::{BOOL, HSTRING, Interface as _, PWSTR, Result};

/// What stays of WebView2's menu in a text field. The names are the English labels.
const EDITING: &[&str] = &[
    "spellCheck",
    "undo",
    "redo",
    "cut",
    "copy",
    "paste",
    "pasteAndMatchStyle",
    "selectAll",
    "emoji",
];
const READING: &[&str] = &["copy", "selectAll"];

/// Call it on the main thread right after the window was made, before the page runs.
pub fn prepare(window: &WebviewWindow, said: impl Fn(Said) + Send + 'static) -> tauri::Result<()> {
    window.with_webview(move |webview| {
        let said = Rc::new(said);
        // SAFETY: calls on interfaces the webview has just handed out, on the thread they belong to.
        #[expect(unsafe_code)]
        let done = unsafe {
            webview.controller().CoreWebView2().and_then(|view| {
                restrict(&view.Settings()?)?;
                watch(&view, said.clone())?;
                attach_menu(&view, webview.environment().cast()?, said)
            })
        };
        if done.is_err() {
            tracing::warn!("this version of WebView2 lacks something");
        }
    })
}

/// # Safety
/// On the thread of the webview.
#[expect(unsafe_code)]
unsafe fn restrict(s: &ICoreWebView2Settings) -> Result<()> {
    unsafe {
        s.SetAreHostObjectsAllowed(false)?;
        s.SetAreDefaultScriptDialogsEnabled(false)?;
        s.SetIsBuiltInErrorPageEnabled(false)?;
        s.cast::<ICoreWebView2Settings4>()?
            .SetIsPasswordAutosaveEnabled(false)?;
        // Would ask Microsoft about addresses, of which there are none here.
        s.cast::<ICoreWebView2Settings8>()?
            .SetIsReputationCheckingRequired(false)
    }
}

/// # Safety
/// On the thread of the webview.
#[expect(unsafe_code)]
unsafe fn watch(view: &ICoreWebView2, said: Rc<impl Fn(Said) + 'static>) -> Result<()> {
    let failed = ProcessFailedEventHandler::create(Box::new(move |_, args| {
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
        if let Some(args) = args {
            unsafe { args.ProcessFailedKind(&mut kind)? };
        }
        // The others are started again by WebView2 itself.
        if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
            said(Said::Crashed);
        }
        Ok(())
    }));
    unsafe { view.add_ProcessFailed(&failed, &mut 0) }
}

/// # Safety
/// On the thread of the webview.
#[expect(unsafe_code)]
unsafe fn attach_menu(
    view: &ICoreWebView2,
    make: ICoreWebView2Environment9,
    said: Rc<impl Fn(Said) + 'static>,
) -> Result<()> {
    let asked = ContextMenuRequestedEventHandler::create(Box::new(move |_, args| match args {
        // Better no menu than one that offers to save what is shown.
        Some(args) => unsafe { arrange(&args, &make, &said).or_else(|_| args.SetHandled(true)) },
        None => Ok(()),
    }));
    unsafe {
        view.cast::<ICoreWebView2_11>()?
            .add_ContextMenuRequested(&asked, &mut 0)
    }
}

/// The same choice as in `menu`, which does it for WebKitGTK.
///
/// # Safety
/// On the thread of the webview.
#[expect(unsafe_code)]
unsafe fn arrange(
    args: &ICoreWebView2ContextMenuRequestedEventArgs,
    make: &ICoreWebView2Environment9,
    said: &Rc<impl Fn(Said) + 'static>,
) -> Result<()> {
    unsafe {
        let (items, target) = (args.MenuItems()?, args.ContextMenuTarget()?);
        let ask =
            |question: unsafe fn(&ICoreWebView2ContextMenuTarget, *mut BOOL) -> Result<()>| {
                let mut answer = BOOL::default();
                question(&target, &mut answer).map(|()| answer.as_bool())
            };
        if ask(ICoreWebView2ContextMenuTarget::IsEditable)? {
            keep(&items, EDITING)?;
        } else {
            keep(&items, READING)?;
            if ask(ICoreWebView2ContextMenuTarget::HasLinkUri)? {
                let mut href = PWSTR::null();
                target.LinkUri(&mut href)?;
                let href = take_pwstr(href);
                if is_mail_link(&href) {
                    if count(&items)? > 0 {
                        let line = COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR;
                        let line = make.CreateContextMenuItem(&HSTRING::new(), None, line)?;
                        items.InsertValueAtIndex(0, &line)?;
                    }
                    let copy = Said::CopyLink(href.clone());
                    add(&items, make, say("Copy link address"), copy, said)?;
                    add(&items, make, say("Open link"), Said::Follow(href), said)?;
                }
            }
        }
        if count(&items)? == 0 {
            args.SetHandled(true)?;
        }
    }
    Ok(())
}

/// At the top.
///
/// # Safety
/// On the thread of the webview.
#[expect(unsafe_code)]
unsafe fn add(
    items: &ICoreWebView2ContextMenuItemCollection,
    make: &ICoreWebView2Environment9,
    label: &str,
    what: Said,
    said: &Rc<impl Fn(Said) + 'static>,
) -> Result<()> {
    let said = said.clone();
    let chosen = CustomItemSelectedEventHandler::create(Box::new(move |_, _| {
        said(what.clone());
        Ok(())
    }));
    unsafe {
        let item = make.CreateContextMenuItem(
            &HSTRING::from(label),
            None,
            COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
        )?;
        item.add_CustomItemSelected(&chosen, &mut 0)?;
        items.InsertValueAtIndex(0, &item)
    }
}

/// Remove everything else, and the lines that then separate nothing.
///
/// # Safety
/// On the thread of the webview.
#[expect(unsafe_code)]
unsafe fn keep(items: &ICoreWebView2ContextMenuItemCollection, wanted: &[&str]) -> Result<()> {
    unsafe {
        let places = 0..count(items)?;
        let mut entries = Vec::new();
        for i in places.clone() {
            let item = items.GetValueAtIndex(i)?;
            let mut kind = COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND::default();
            item.Kind(&mut kind)?;
            entries.push(if kind == COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR {
                None
            } else {
                Some(wanted.contains(&name(&item)?.as_str()))
            });
        }
        // From the end, so that the numbers before stay valid.
        for (i, stays) in places.zip(thin_out(&entries)).rev() {
            if !stays {
                items.RemoveValueAtIndex(i)?;
            }
        }
    }
    Ok(())
}

/// # Safety
/// On the thread of the webview.
#[expect(unsafe_code)]
unsafe fn count(items: &ICoreWebView2ContextMenuItemCollection) -> Result<u32> {
    let mut count = 0;
    unsafe { items.Count(&mut count)? };
    Ok(count)
}

/// # Safety
/// On the thread of the webview.
#[expect(unsafe_code)]
unsafe fn name(item: &ICoreWebView2ContextMenuItem) -> Result<String> {
    let mut name = PWSTR::null();
    unsafe { item.Name(&mut name)? };
    Ok(take_pwstr(name))
}
