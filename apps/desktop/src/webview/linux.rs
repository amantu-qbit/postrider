//! WebKitGTK.

use super::{Said, drags, environment, features, is_mail_link, is_ours, menu};
use std::rc::Rc;
use tauri::WebviewWindow;
use url::Url;
use webkit2gtk::glib::object::Cast as _;
use webkit2gtk::{
    CacheModel, DownloadExt as _, HardwareAccelerationPolicy, NavigationPolicyDecision,
    NavigationPolicyDecisionExt as _, PolicyDecisionExt as _, PolicyDecisionType,
    ResponsePolicyDecision, ResponsePolicyDecisionExt as _, Settings, SettingsExt as _,
    URIRequestExt as _, WebContextExt as _, WebProcessTerminationReason, WebView, WebViewExt as _,
};

/// Call it on the main thread right after the window was made, before the page runs.
pub fn prepare(window: &WebviewWindow, said: impl Fn(Said) + Send + 'static) -> tauri::Result<()> {
    window.with_webview(move |webview| {
        let view = webview.inner();
        let said = Rc::new(said);
        if let Some(settings) = view.settings() {
            restrict(&settings);
        }
        guard(&view, said.clone());
        menu::attach(&view, said.clone());
        drags::watch(&view);
        view.connect_web_process_terminated(move |view, why| match why {
            WebProcessTerminationReason::TerminatedByApi => view.reload(),
            _ => said(Said::Crashed),
        });
    })
}

/// End the process that shows the page. `prepare` has seen to it that another one is started.
///
/// If the page is only loaded again, texts of messages can be read in the memory of the old process for
/// minutes, because nothing overwrites what a script has given back.
pub fn renew(window: &WebviewWindow) -> tauri::Result<()> {
    window.with_webview(|webview| webview.inner().terminate_web_process())
}

fn restrict(s: &Settings) {
    // First these, because the switches below cover some of the same.
    let known = features::switch_off(s);
    tracing::debug!(known, "features of the webview switched off");
    s.set_allow_file_access_from_file_urls(false);
    s.set_allow_universal_access_from_file_urls(false);
    s.set_enable_back_forward_navigation_gestures(false);
    s.set_enable_developer_extras(cfg!(debug_assertions));
    s.set_enable_dns_prefetching(false);
    s.set_enable_encrypted_media(false);
    s.set_enable_html5_database(false);
    s.set_enable_media(false);
    s.set_enable_media_capabilities(false);
    s.set_enable_media_stream(false);
    s.set_enable_mediasource(false);
    s.set_enable_offline_web_application_cache(false);
    s.set_enable_page_cache(false);
    s.set_enable_site_specific_quirks(false);
    s.set_enable_webaudio(false);
    s.set_enable_webgl(false);
    s.set_enable_webrtc(false);
    // What the page writes there could be somebody's mail.
    s.set_enable_write_console_messages_to_stdout(false);
    s.set_javascript_can_access_clipboard(false);
    s.set_javascript_can_open_windows_automatically(false);
    if environment::is_without_graphics_card() {
        s.set_hardware_acceleration_policy(HardwareAccelerationPolicy::Never);
    }
}

/// Before the handlers of wry come to it, or behind them where they let something through because
/// they cannot parse it.
fn guard(view: &WebView, said: Rc<impl Fn(Said) + 'static>) {
    view.connect_decide_policy(move |_, decision, kind| {
        let action = decision
            .downcast_ref::<NavigationPolicyDecision>()
            .and_then(|n| n.navigation_action());
        let uri = action
            .as_ref()
            .and_then(|a| a.request())
            .and_then(|r| r.uri());
        let refuse = match kind {
            PolicyDecisionType::Response => {
                let response = decision.downcast_ref::<ResponsePolicyDecision>();
                !response.is_some_and(|r| r.is_mime_type_supported())
            }
            // The way all links in messages take.
            PolicyDecisionType::NewWindowAction => {
                if let Some(href) = uri.filter(|u| is_mail_link(u))
                    && action.is_some_and(|a| a.is_user_gesture())
                {
                    said(Said::Follow(href.into()));
                }
                true
            }
            _ => !uri.is_some_and(|u| Url::parse(&u).is_ok_and(|u| is_ours(&u))),
        };
        if refuse {
            decision.ignore();
        }
        refuse
    });
    let Some(context) = view.context() else {
        return;
    };
    context.set_cache_model(CacheModel::DocumentViewer);
    // Before a place for it is chosen. The builder's handler is asked only then.
    context.connect_download_started(|_, download| download.cancel());
    context.set_spell_checking_enabled(true);
    let languages: Vec<_> = glib::language_names()
        .into_iter()
        .filter(|l| is_language(l))
        .collect();
    context.set_spell_checking_languages(&languages.iter().map(|l| l.as_str()).collect::<Vec<_>>());
}

/// `de_DE` or `de`, not `de_DE.UTF-8` or `C`. Dictionaries are named like that.
fn is_language(name: &str) -> bool {
    let mut parts = name.split('_');
    let language = parts
        .next()
        .is_some_and(|l| (2..=3).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_lowercase()));
    let country = parts
        .next()
        .is_none_or(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_uppercase()));
    language && country && parts.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionaries_are_named_after_language_and_country() {
        for good in ["de", "de_DE", "ast_ES"] {
            assert!(is_language(good), "{good}");
        }
        for bad in [
            "C",
            "de_DE.UTF-8",
            "de.UTF-8",
            "sr_RS@latin",
            "",
            "POSIX",
            "de_DE_x",
        ] {
            assert!(!is_language(bad), "{bad}");
        }
    }
}
