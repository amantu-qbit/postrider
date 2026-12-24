//! Texts the user writes again and again.

use crate::Store;
use crate::accounts::was_deleted;
use crate::db::{Commit, Lane};
use pr_types::api::Template;
use pr_types::{Error, Result, TemplateId};
use rusqlite::{OptionalExtension, params};

/// Created with the others when the database is made.
pub(crate) const TABLES: &str = r"
CREATE TABLE template(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  name TEXT NOT NULL,
  subject TEXT NOT NULL,
  html TEXT NOT NULL
) STRICT;
";

impl Store {
    /// By name.
    pub async fn templates(&self) -> Result<Vec<Template>> {
        self.read(Lane::Urgent, |c| {
            let mut s = c.prepare_cached("SELECT id, name, subject, html FROM template")?;
            let mut all = s
                .query_map([], template)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            all.sort_by_cached_key(|t| (t.name.to_lowercase(), t.id.0));
            Ok(all)
        })
        .await
    }

    /// One of them.
    pub async fn template(&self, id: TemplateId) -> Result<Template> {
        self.read(Lane::Urgent, move |c| {
            c.prepare_cached("SELECT id, name, subject, html FROM template WHERE id = ?1")?
                .query_row([id.0], template)
                .optional()?
                .ok_or_else(|| Error::not_found("This template no longer exists").into())
        })
        .await
    }

    /// Create one (id 0), change it, or bring back a deleted one.
    pub async fn save_template(&self, mut t: Template) -> Result<Template> {
        t.name = crate::text::one_line(&t.name, 200);
        if t.name.is_empty() {
            return Err(Error::invalid("A template needs a name"));
        }
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            if t.id.0 == 0 {
                w.conn.execute(
                    "INSERT INTO template(name, subject, html) VALUES(?1, ?2, ?3)",
                    params![t.name, t.subject, t.html],
                )?;
                t.id = TemplateId(w.conn.last_insert_rowid());
            } else {
                let n = w.conn.execute(
                    "UPDATE template SET name = ?2, subject = ?3, html = ?4 WHERE id = ?1",
                    params![t.id.0, t.name, t.subject, t.html],
                )?;
                if n == 0 && !was_deleted(w.conn, "template", t.id.0)? {
                    return Err(Error::not_found("This template no longer exists").into());
                }
                if n == 0 {
                    w.conn.execute(
                        "INSERT INTO template(id, name, subject, html) VALUES(?1, ?2, ?3, ?4)",
                        params![t.id.0, t.name, t.subject, t.html],
                    )?;
                }
            }
            Ok(t)
        })
        .await
    }

    /// Delete one.
    pub async fn delete_template(&self, id: TemplateId) -> Result<()> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            w.conn
                .execute("DELETE FROM template WHERE id = ?1", [id.0])?;
            Ok(())
        })
        .await
    }
}

fn template(r: &rusqlite::Row<'_>) -> rusqlite::Result<Template> {
    Ok(Template {
        id: TemplateId(r.get(0)?),
        name: r.get(1)?,
        subject: r.get(2)?,
        html: r.get(3)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TempDir, block_on, open};
    use pr_types::ErrorKind;

    #[test]
    fn templates_can_be_saved_changed_and_deleted() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            let t = |id: i64, name: &str| Template {
                id: TemplateId(id),
                name: name.into(),
                subject: "s".into(),
                html: "<p>x</p>".into(),
            };
            assert_eq!(
                s.save_template(t(0, " \n ")).await.unwrap_err().kind,
                ErrorKind::Invalid
            );
            let b = s.save_template(t(0, "beta")).await.unwrap();
            let a = s.save_template(t(0, "Alpha\n")).await.unwrap();
            assert_eq!(s.templates().await.unwrap(), [a.clone(), b.clone()]);
            s.save_template(t(b.id.0, "Aa")).await.unwrap();
            assert_eq!(s.template(b.id).await.unwrap().name, "Aa");
            s.delete_template(b.id).await.unwrap();
            assert_eq!(
                s.template(b.id).await.unwrap_err().kind,
                ErrorKind::NotFound
            );
            assert_eq!(
                s.save_template(t(b.id.0, "Aa")).await.unwrap().id,
                b.id,
                "deleting can be undone"
            );
            assert_eq!(s.templates().await.unwrap().len(), 2);
            for never in [99, -1] {
                assert_eq!(
                    s.save_template(t(never, "x")).await.unwrap_err().kind,
                    ErrorKind::NotFound
                );
            }
        });
    }
}
