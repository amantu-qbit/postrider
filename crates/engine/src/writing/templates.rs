//! Texts the user writes again and again.

use super::drafts;
use crate::session::Session;
use pr_types::api::{AppEvent, Template};
use pr_types::{Error, Result, TemplateId};
use std::sync::Arc;

/// In bytes, with the pictures in it. All templates are handed to the interface when it starts.
const MOST: usize = 5 << 20;

pub(super) async fn save(s: &Arc<Session>, mut t: Template) -> Result<Template> {
    if t.html.len() + t.subject.len() > MOST {
        return Err(Error::quota(
            "This template is too long. Use smaller pictures, or fewer of them.",
        ));
    }
    t.html = drafts::cleaned(s, t.html).await?;
    t.subject = one_line(&t.subject);
    let me = s.clone();
    s.finish(async move {
        let saved = me.store.save_template(t).await?;
        me.send(AppEvent::SettingsChanged);
        Ok(saved)
    })
    .await
}

pub(super) async fn delete(s: &Arc<Session>, id: TemplateId) -> Result<()> {
    let me = s.clone();
    s.finish(async move {
        me.store.delete_template(id).await?;
        me.send(AppEvent::SettingsChanged);
        Ok(())
    })
    .await
}

/// A line break in a subject could begin a header of its own.
pub(super) fn one_line(text: &str) -> String {
    let words = text.split(|c: char| c.is_whitespace() || c.is_control());
    words
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests;
