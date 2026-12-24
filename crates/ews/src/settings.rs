//! What belongs to the mailbox and not to a message: the automatic reply and the user's address.
//!
//! Exchange has two texts for the reply, one for the organisation and one for everybody else, both
//! in HTML and without a subject. Here it is one plain text. So a reply is read before it is
//! written, and what has not been changed is written back as it was: a formatted text stays
//! formatted, and two texts stay two.

use crate::folders::named;
use crate::http::Lane;
use crate::soap::{Call, Soap};
use crate::xml::{Element, escape};
use crate::{text, time};
use pr_types::{Address, Error, Result, Timestamp, Vacation};
use std::fmt::Write;
use std::sync::{Mutex, PoisonError};

/// Exchange wants an end for a reply that has a beginning. Whatever ends then has none.
const NEVER: Timestamp = 4_070_908_800; // 2099-01-01
/// People with a similar name among whom the owner of the mailbox is looked for.
const CANDIDATES: usize = 20;

/// Whose mailbox this is. The name for signing in need not be an address, and if it looks like one
/// it need not be the one for mail.
#[derive(Default)]
pub(crate) struct Owner(Mutex<Option<Address>>);

impl Owner {
    /// The user's main address, if the server gives it away.
    ///
    /// The directory knows who has a name like the one used for signing in. Whoever of them has the
    /// very folder that is our inbox is the one.
    pub async fn address(&self, soap: &Soap) -> Result<Option<Address>> {
        if let Some(known) = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            return Ok(Some(known));
        }
        let user = soap.client.username();
        let is_address = user.contains('@');
        let short = user.rsplit(['\\', '/']).next().unwrap_or(user);
        let entry = if is_address {
            format!("smtp:{user}")
        } else {
            short.to_owned()
        };
        let mut candidates = resolve(soap, &entry).await?;
        if is_address
            && !candidates
                .iter()
                .any(|a| a.email.eq_ignore_ascii_case(user))
        {
            // Not everybody is in the directory for all to see.
            candidates.push(Address::new(None, user));
        }
        let owner = own(soap, candidates).await?;
        if let Some(owner) = &owner {
            *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(owner.clone());
        }
        Ok(owner)
    }
}

/// People with this name or address in the directory.
async fn resolve(soap: &Soap, entry: &str) -> Result<Vec<Address>> {
    let body = format!(
        "<m:ResolveNames ReturnFullContactData=\"false\" SearchScope=\"ActiveDirectory\">\
         <m:UnresolvedEntry>{}</m:UnresolvedEntry></m:ResolveNames>",
        escape(entry)
    );
    let mut answer = soap
        .call(Lane::Interactive, |_| {
            Call::new("ResolveNames", body.clone())
        })
        .await?;
    let Some(reply) = answer.next().await? else {
        return Ok(Vec::new());
    };
    let message = match reply.check() {
        Ok(message) => message,
        Err(refusal) if refusal.error().is_transient() => return Err(refusal.error()),
        // Nobody has such a name, or the directory is not open to everybody.
        Err(_) => return Ok(Vec::new()),
    };
    let set = message
        .child("ResolutionSet")
        .into_iter()
        .flat_map(|set| set.children());
    let people = set.filter_map(|resolution| {
        let mailbox = resolution.child("Mailbox")?;
        let of = |name: &str| {
            mailbox
                .child_text(name)
                .map(str::trim)
                .filter(|text| !text.is_empty())
        };
        let is = |name: &str, expected: &str| {
            of(name).is_none_or(|kind| kind.eq_ignore_ascii_case(expected))
        };
        let email = of("EmailAddress").filter(|email| email.contains('@'))?;
        let is_person = is("RoutingType", "SMTP") && is("MailboxType", "Mailbox");
        is_person.then(|| Address::new(of("Name"), email))
    });
    Ok(people.take(CANDIDATES).collect())
}

/// The one of them whose inbox is ours.
async fn own(soap: &Soap, candidates: Vec<Address>) -> Result<Option<Address>> {
    if candidates.is_empty() {
        return Ok(None);
    }
    let mut body = format!(
        "<m:GetFolder><m:FolderShape><t:BaseShape>IdOnly</t:BaseShape></m:FolderShape><m:FolderIds>{}",
        named("inbox")
    );
    for candidate in &candidates {
        let _ = write!(
            body,
            "<t:DistinguishedFolderId Id=\"inbox\"><t:Mailbox><t:EmailAddress>{}</t:EmailAddress>\
             </t:Mailbox></t:DistinguishedFolderId>",
            escape(&candidate.email)
        );
    }
    body.push_str("</m:FolderIds></m:GetFolder>");
    let mut answer = soap
        .call(Lane::Interactive, |_| Call::new("GetFolder", body.clone()))
        .await?;
    let id = |folder: Element<'_>| Some(folder.descendant("FolderId")?.attribute("Id")?.to_owned());
    let Some(ours) = answer.next().await? else {
        return Ok(None);
    };
    let ours = ours.check().map_err(|refusal| refusal.error())?;
    let Some(ours) = id(ours) else {
        return Ok(None);
    };
    for candidate in candidates {
        let Some(reply) = answer.next().await? else {
            break;
        };
        if reply.check().ok().and_then(id).as_ref() == Some(&ours) {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

/// The automatic reply as the server has it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Settings {
    state: String,
    audience: String,
    duration: Option<(Timestamp, Timestamp)>,
    /// In HTML.
    inside: String,
    outside: String,
}

impl Settings {
    fn read(answer: Element<'_>) -> Result<Self> {
        let settings = answer
            .child("OofSettings")
            .ok_or_else(|| Error::protocol("The server did not say what the automatic reply is"))?;
        let text = |name: &str| {
            settings
                .child_text(name)
                .unwrap_or_default()
                .trim()
                .to_owned()
        };
        let reply = |name: &str| {
            let message = settings
                .child(name)
                .and_then(|reply| reply.child_text("Message"));
            message.unwrap_or_default().to_owned()
        };
        let duration = settings.child("Duration").and_then(|duration| {
            let at = |name: &str| duration.child_text(name).and_then(time::parse);
            at("StartTime").zip(at("EndTime"))
        });
        Ok(Self {
            state: text("OofState"),
            audience: text("ExternalAudience"),
            duration,
            inside: reply("InternalReply"),
            outside: reply("ExternalReply"),
        })
    }

    fn vacation(&self) -> Vacation {
        // For the other states the server gives dates that mean nothing.
        let duration = self.duration.filter(|_| self.state == "Scheduled");
        let (inside, outside) = (
            text::from_html(&self.inside),
            text::from_html(&self.outside),
        );
        Vacation {
            enabled: matches!(self.state.as_str(), "Enabled" | "Scheduled"),
            from: duration.map(|(from, _)| from),
            until: duration
                .map(|(_, until)| until)
                .filter(|until| *until < NEVER),
            subject: String::new(),
            message: if inside.is_empty() { outside } else { inside },
            // Nobody outside is less than the contacts, so that is the honest answer of the two.
            contacts_only: self.audience != "All" && !self.audience.is_empty(),
        }
    }

    /// What the server is to have so that it says `new`. `None` if it does so already.
    fn changed(&self, new: &Vacation, now: Timestamp) -> Result<Option<Self>> {
        let old = self.vacation();
        let mut changed = self.clone();
        if (new.enabled, new.from, new.until) != (old.enabled, old.from, old.until) {
            // What has begun and does not end needs no dates.
            let from = new.from.filter(|from| *from > now || new.until.is_some());
            (changed.state, changed.duration) = match (new.enabled, from, new.until) {
                (false, ..) => ("Disabled".to_owned(), None),
                (true, None, None) => ("Enabled".to_owned(), None),
                (true, from, until) => {
                    let (from, until) = (from.unwrap_or(now), until.unwrap_or(NEVER));
                    if from >= until || until <= now {
                        return Err(Error::invalid(
                            "The automatic reply has to end later than it begins, and in the future",
                        ));
                    }
                    ("Scheduled".to_owned(), Some((from, until)))
                }
            };
        }
        if new.contacts_only != old.contacts_only {
            changed.audience = if new.contacts_only { "Known" } else { "All" }.to_owned();
        }
        if new.message.trim() != old.message.trim() {
            changed.inside = text::to_html(new.message.trim());
            changed.outside.clone_from(&changed.inside);
        }
        if new.enabled && new.message.trim().is_empty() {
            return Err(Error::invalid("The automatic reply needs a text"));
        }
        Ok((changed != *self).then_some(changed))
    }

    fn write(&self) -> String {
        let mut out = format!(
            "<t:UserOofSettings><t:OofState>{}</t:OofState><t:ExternalAudience>{}</t:ExternalAudience>",
            escape(&self.state),
            escape(&self.audience)
        );
        if let Some((from, until)) = self.duration {
            let _ = write!(
                out,
                "<t:Duration><t:StartTime>{}</t:StartTime><t:EndTime>{}</t:EndTime></t:Duration>",
                time::format(from),
                time::format(until)
            );
        }
        let _ = write!(
            out,
            "<t:InternalReply><t:Message>{}</t:Message></t:InternalReply>\
             <t:ExternalReply><t:Message>{}</t:Message></t:ExternalReply></t:UserOofSettings>",
            escape(&self.inside),
            escape(&self.outside)
        );
        out
    }
}

/// `<t:Mailbox>` for the owner. These operations want an address, unlike all others.
async fn mailbox(soap: &Soap, owner: &Owner) -> Result<String> {
    let address = match owner.address(soap).await? {
        Some(owner) => owner.email,
        None if soap.client.username().contains('@') => soap.client.username().to_owned(),
        None => {
            return Err(Error::unsupported(
                "The server does not tell the address that the automatic reply belongs to",
            ));
        }
    };
    Ok(format!(
        "<t:Mailbox><t:Address>{}</t:Address></t:Mailbox>",
        escape(&address)
    ))
}

async fn settings(soap: &Soap, mailbox: &str) -> Result<Settings> {
    let body = format!("<m:GetUserOofSettingsRequest>{mailbox}</m:GetUserOofSettingsRequest>");
    let mut answer = soap
        .call(Lane::Interactive, |_| {
            Call::new("GetUserOofSettings", body.clone())
        })
        .await?;
    Settings::read(answer.whole_success().await?)
}

pub(crate) async fn vacation(soap: &Soap, owner: &Owner) -> Result<Vacation> {
    let mailbox = mailbox(soap, owner).await?;
    Ok(settings(soap, &mailbox).await?.vacation())
}

pub(crate) async fn set_vacation(soap: &Soap, owner: &Owner, new: &Vacation) -> Result<()> {
    let mailbox = mailbox(soap, owner).await?;
    let Some(changed) = settings(soap, &mailbox).await?.changed(new, time::now())? else {
        return Ok(());
    };
    let body = format!(
        "<m:SetUserOofSettingsRequest>{mailbox}{}</m:SetUserOofSettingsRequest>",
        changed.write()
    );
    let mut answer = soap
        .call(Lane::Interactive, |_| {
            Call::new("SetUserOofSettings", body.clone())
        })
        .await?;
    answer.whole_success().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Timestamp = 1_800_000_000;

    fn settings(state: &str, audience: &str) -> Settings {
        Settings {
            state: state.into(),
            audience: audience.into(),
            duration: Some((NOW - 100, NOW + 1000)),
            inside: "<p>Away, <b>really</b></p>".into(),
            outside: "<p>Not here</p>".into(),
        }
    }

    #[test]
    fn what_is_not_changed_stays() {
        for state in ["Disabled", "Enabled", "Scheduled"] {
            for audience in ["None", "Known", "All"] {
                let old = settings(state, audience);
                assert_eq!(
                    old.changed(&old.vacation(), NOW).unwrap(),
                    None,
                    "{state} {audience}"
                );
            }
        }
        let old = settings("Enabled", "None");
        let new = Vacation {
            enabled: false,
            ..old.vacation()
        };
        let changed = old.changed(&new, NOW).unwrap().unwrap();
        // Both texts are the old ones, and still nobody outside gets one.
        assert_eq!(
            changed,
            Settings {
                state: "Disabled".into(),
                duration: None,
                ..old.clone()
            }
        );
        let new = Vacation {
            message: "Back <soon>".into(),
            ..old.vacation()
        };
        let changed = old.changed(&new, NOW).unwrap().unwrap();
        assert_eq!(changed.vacation(), new);
        assert_eq!(
            (changed.audience.as_str(), &changed.inside),
            ("None", &changed.outside)
        );
    }

    #[test]
    fn dates() {
        let old = settings("Disabled", "All");
        let v = old.vacation();
        assert_eq!(
            (v.enabled, v.from, v.until, v.contacts_only),
            (false, None, None, false)
        );
        let wish = |from, until| Vacation {
            enabled: true,
            from,
            until,
            ..v.clone()
        };
        let state = |new: &Vacation| {
            let changed = old.changed(new, NOW).unwrap().unwrap();
            assert_eq!(changed.changed(&changed.vacation(), NOW).unwrap(), None);
            (changed.state.clone(), changed.duration)
        };
        assert_eq!(state(&wish(None, None)), ("Enabled".into(), None));
        assert_eq!(state(&wish(Some(NOW - 5), None)), ("Enabled".into(), None));
        assert_eq!(
            state(&wish(Some(NOW + 5), None)),
            ("Scheduled".into(), Some((NOW + 5, NEVER)))
        );
        assert_eq!(
            state(&wish(None, Some(NOW + 9))),
            ("Scheduled".into(), Some((NOW, NOW + 9)))
        );
        for bad in [
            wish(Some(NOW + 9), Some(NOW + 9)),
            wish(None, Some(NOW - 1)),
            wish(Some(NOW - 9), Some(NOW)),
        ] {
            assert!(old.changed(&bad, NOW).is_err());
        }
        let empty = Vacation {
            message: " ".into(),
            ..wish(None, None)
        };
        assert!(old.changed(&empty, NOW).is_err());
        // An end that means "none" is not shown.
        let old = Settings {
            duration: Some((NOW, NEVER)),
            ..settings("Scheduled", "All")
        };
        assert_eq!(
            (old.vacation().from, old.vacation().until),
            (Some(NOW), None)
        );
    }
}
