//! Messages to the interface.
//!
//! They are handed over by running a line of script, which the page's policy does not concern. Tauri's
//! own events would need a plugin whose commands the page could then call as well.

use serde::Serialize;
use std::time::Duration;
use tauri::{AppHandle, Manager as _};
use tokio::sync::{mpsc, oneshot};

/// Many small ones at once are cheaper than one by one.
const LONGEST: usize = 256 * 1024;
/// A page that hangs is not worth waiting for: once it wakes up it gets everything in order anyway.
const PATIENCE: Duration = Duration::from_secs(5);

/// Sends messages in order, a bunch at a time. Those for a window that is gone are lost.
#[derive(Clone)]
pub struct Page(mpsc::UnboundedSender<String>);

impl Page {
    /// Needs a Tokio runtime.
    pub fn new(app: AppHandle) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(deliver(app, rx));
        Self(tx)
    }

    /// `name` is one of those in `docs/ARCHITECTURE.md`, "Between the UI and the shell".
    pub fn send(&self, name: &'static str, payload: &impl Serialize) {
        match call(name, payload) {
            Some(script) => drop(self.0.send(script)),
            None => tracing::warn!(name, "a message to the interface could not be written"),
        }
    }
}

/// JSON is valid script, except that `__proto__` as a name would mean something else. So it goes as
/// text, which is also what WebKit reads fastest.
fn call(name: &str, payload: &impl Serialize) -> Option<String> {
    let json = serde_json::to_string(payload).ok()?;
    let text = serde_json::to_string(&json).ok()?;
    Some(format!("window.__postrider?.({name:?},{text});"))
}

async fn deliver(app: AppHandle, mut queue: mpsc::UnboundedReceiver<String>) {
    while let Some(mut script) = queue.recv().await {
        while script.len() < LONGEST
            && let Ok(more) = queue.try_recv()
        {
            script.push_str(&more);
        }
        let Some(window) = app.get_webview_window(crate::window::LABEL) else {
            continue;
        };
        script.push_str("typeof window.__postrider");
        // Wait for the page, so that it is not buried while it is busy.
        let (tx, rx) = oneshot::channel();
        let tx = std::sync::Mutex::new(Some(tx));
        let done = move |answer: String| {
            if let Ok(mut tx) = tx.lock()
                && let Some(tx) = tx.take()
            {
                let _ = tx.send(answer.contains("function"));
            }
        };
        if window.eval_with_callback(script, done).is_ok() {
            match tokio::time::timeout(PATIENCE, rx).await {
                Ok(Ok(true)) => tracing::debug!("told the interface"),
                _ => tracing::debug!("the interface does not listen"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_one_line_of_script_whatever_it_says() {
        let nasty =
            serde_json::json!({ "__proto__": "\"); alert(1); (\"", "b": "line\u{2028}break\n\\" });
        let script = call("engine", &nasty).unwrap();
        assert!(!script.contains('\n'));
        let argument = script
            .strip_prefix("window.__postrider?.(\"engine\",")
            .unwrap()
            .strip_suffix(");")
            .unwrap();
        let text: String = serde_json::from_str(argument).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap(),
            nasty
        );
    }
}
