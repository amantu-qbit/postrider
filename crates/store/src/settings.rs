//! Settings, and what is remembered about servers.

use crate::Store;
use crate::db::{Commit, Lane};
use crate::fault::Res;
use pr_types::api::Settings;
use pr_types::{AccountId, CertificateProblem, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};

/// A certificate the user has accepted although nobody vouches for it.
#[derive(Debug, Clone, PartialEq)]
pub struct AcceptedCertificate {
    /// Where. Lower case.
    pub host: String,
    /// Where.
    pub port: u16,
    /// Which one: its fingerprint, and what was wrong with it.
    pub problem: CertificateProblem,
}

const SETTINGS: &str = "settings";

fn stored(c: &Connection) -> Res<Map<String, Value>> {
    let text: Option<String> = crate::schema::meta(c, SETTINGS)?;
    Ok(text
        .map(|t| serde_json::from_str(&t))
        .transpose()?
        .unwrap_or_default())
}

pub(crate) fn read_settings(c: &Connection) -> Res<Settings> {
    let mut fields = stored(c)?;
    // A newer version may have stored a choice that does not exist here. It must not cost the user
    // all other settings.
    fields.retain(|k, v| {
        serde_json::from_value::<Settings>(Value::Object(
            [(k.clone(), v.clone())].into_iter().collect(),
        ))
        .is_ok()
    });
    Ok(serde_json::from_value(Value::Object(fields))?)
}

impl Store {
    /// The settings. Fields this version does not know are kept, fields it lacks have their default.
    /// The password of the proxy is not among them; it is a secret of its own.
    pub async fn settings(&self) -> Result<Settings> {
        self.read(Lane::Urgent, read_settings).await
    }

    /// Replace them. If [`Settings::conversations`] is different from before,
    /// [`Store::catch_up`] has work to do.
    pub async fn set_settings(&self, mut settings: Settings) -> Result<()> {
        if let Some(proxy) = &mut settings.proxy {
            proxy.password = None;
        }
        self.write(Lane::Urgent, Commit::Grouped, move |w| {
            let mut fields = stored(w.conn)?;
            if let Value::Object(new) = serde_json::to_value(&settings)? {
                fields.extend(new);
            }
            w.conn.execute(
                "INSERT INTO meta(key, value) VALUES(?1, ?2) ON CONFLICT DO UPDATE SET value = excluded.value",
                params![SETTINGS, serde_json::to_string(&fields)?],
            )?;
            w.group_by_conversation(settings.conversations)
        })
        .await
    }

    /// Every exception.
    pub async fn accepted_certificates(&self) -> Result<Vec<AcceptedCertificate>> {
        self.read(Lane::Urgent, |c| {
            let mut s = c.prepare_cached(
                "SELECT host, port, problem FROM certificate ORDER BY host, port, sha256",
            )?;
            let mut rows = s.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                let problem = serde_json::from_str(&r.get::<_, String>(2)?)?;
                out.push(AcceptedCertificate {
                    host: r.get(0)?,
                    port: r.get(1)?,
                    problem,
                });
            }
            Ok(out)
        })
        .await
    }

    /// Add one.
    pub async fn accept_certificate(&self, certificate: AcceptedCertificate) -> Result<()> {
        self.write(Lane::Urgent, Commit::Grouped, move |w| {
            let AcceptedCertificate {
                host,
                port,
                problem,
            } = certificate;
            w.conn.execute(
                "INSERT INTO certificate(host, port, sha256, problem) VALUES(?1, ?2, ?3, ?4)
                 ON CONFLICT DO UPDATE SET problem = excluded.problem",
                params![
                    host.to_lowercase(),
                    port,
                    problem.sha256,
                    serde_json::to_string(&problem)?
                ],
            )?;
            Ok(())
        })
        .await
    }

    /// Take one back. Returns whether it was there.
    pub async fn refuse_certificate(&self, host: &str, port: u16, sha256: &str) -> Result<bool> {
        let (host, sha256) = (host.to_lowercase(), sha256.to_owned());
        // Whoever takes back their trust does not want to find it again after a power failure.
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            let sql = "DELETE FROM certificate WHERE host = ?1 AND port = ?2 AND sha256 = ?3";
            Ok(w.conn.execute(sql, params![host, port, sha256])? > 0)
        })
        .await
    }

    /// The public key a server had when its certificate was valid the last time.
    pub async fn server_key(&self, host: &str, port: u16) -> Result<Option<String>> {
        let host = host.to_lowercase();
        self.read(Lane::Urgent, move |c| read_server_key(c, &host, port))
            .await
    }

    /// Remember it. Writes only if it is another one.
    pub async fn set_server_key(&self, host: &str, port: u16, public_key: &str) -> Result<()> {
        if self.server_key(host, port).await?.as_deref() == Some(public_key) {
            return Ok(());
        }
        let (host, public_key) = (host.to_lowercase(), public_key.to_owned());
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            w.conn.execute(
                "INSERT INTO server_key(host, port, public_key) VALUES(?1, ?2, ?3)
                 ON CONFLICT DO UPDATE SET public_key = excluded.public_key",
                params![host, port, public_key],
            )?;
            Ok(())
        })
        .await
    }

    /// A short text the engine wants to find again, such as whose verdicts about senders count for
    /// an account. Deleted with the account.
    pub async fn note(&self, account: Option<AccountId>, name: &str) -> Result<Option<String>> {
        let name = name.to_owned();
        self.read(Lane::Urgent, move |c| {
            Ok(
                c.prepare_cached("SELECT value FROM note WHERE account_id = ?1 AND name = ?2")?
                    .query_row(params![account.map_or(0, |a| a.0), name], |r| r.get(0))
                    .optional()?,
            )
        })
        .await
    }

    /// Remember it, or forget it.
    pub async fn set_note(
        &self,
        account: Option<AccountId>,
        name: &str,
        value: Option<&str>,
    ) -> Result<()> {
        let (name, value) = (name.to_owned(), value.map(str::to_owned));
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            let account = account.map_or(0, |a| a.0);
            match value {
                Some(v) => w.conn.execute(
                    "INSERT INTO note(account_id, name, value) VALUES(?1, ?2, ?3)
                     ON CONFLICT DO UPDATE SET value = excluded.value",
                    params![account, name, v],
                )?,
                None => w.conn.execute(
                    "DELETE FROM note WHERE account_id = ?1 AND name = ?2",
                    params![account, name],
                )?,
            };
            Ok(())
        })
        .await
    }
}

fn read_server_key(c: &Connection, host: &str, port: u16) -> Res<Option<String>> {
    Ok(
        c.prepare_cached("SELECT public_key FROM server_key WHERE host = ?1 AND port = ?2")?
            .query_row(params![host, port], |r| r.get(0))
            .optional()?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TempDir, block_on, open};
    use pr_types::api::{ProxyKind, ProxySettings, Theme};

    #[test]
    fn settings_survive_other_versions() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            assert_eq!(s.settings().await.unwrap(), Settings::default());
            // A newer version knew a theme and a field that do not exist here.
            s.write(Lane::Normal, Commit::Alone, |w| {
                let json = r#"{"theme":"sepia","undo_send_secs":30,"sidebar":"left"}"#;
                w.conn.execute(
                    "INSERT INTO meta(key, value) VALUES('settings', ?1)",
                    [json],
                )?;
                Ok(())
            })
            .await
            .unwrap();
            let mut now = s.settings().await.unwrap();
            assert_eq!((now.theme, now.undo_send_secs), (Theme::System, 30));
            now.proxy = Some(ProxySettings {
                kind: ProxyKind::Http,
                host: "proxy.test".into(),
                port: 3128,
                username: None,
                password: Some("hunter2".to_owned().into()),
            });
            s.set_settings(now).await.unwrap();
            let raw = s.read(Lane::Normal, stored).await.unwrap();
            assert_eq!(
                raw["sidebar"], "left",
                "a field of another version was lost"
            );
            assert!(!Value::Object(raw).to_string().contains("hunter2"));
            assert_eq!(s.settings().await.unwrap().proxy.unwrap().password, None);
        });
    }

    #[test]
    fn what_is_known_about_servers_is_found_again() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            s.set_server_key("Mail.Test", 993, "key 1").await.unwrap();
            s.set_server_key("mail.test", 993, "key 2").await.unwrap();
            assert_eq!(
                s.server_key("MAIL.test", 993).await.unwrap().as_deref(),
                Some("key 2")
            );
            assert_eq!(s.server_key("mail.test", 465).await.unwrap(), None);
            s.set_note(Some(AccountId(3)), "judge", Some("mx.test"))
                .await
                .unwrap();
            s.set_note(None, "judge", Some("everybody")).await.unwrap();
            assert_eq!(
                s.note(Some(AccountId(3)), "judge")
                    .await
                    .unwrap()
                    .as_deref(),
                Some("mx.test")
            );
            s.set_note(Some(AccountId(3)), "judge", None).await.unwrap();
            assert_eq!(s.note(Some(AccountId(3)), "judge").await.unwrap(), None);
            assert_eq!(
                s.note(None, "judge").await.unwrap().as_deref(),
                Some("everybody")
            );
        });
    }
}
