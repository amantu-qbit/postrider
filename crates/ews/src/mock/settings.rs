//! What belongs to a mailbox or to the server and not to messages.

use super::reply::{Outcome, Refused, Reply, beside, message, refuse};
use super::state::{Away, UserId, World, mailbox};
use super::xml::{self, Node, element};
use super::{folders, time};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

/// Only the list of categories exists.
pub(super) fn user_configuration(world: &World, user: UserId, request: &Node) -> Outcome {
    let u = &world.users[user];
    let missing = || {
        Refused::new(
            "ErrorItemNotFound",
            "The specified object was not found in the store.",
        )
    };
    let name = request.child("UserConfigurationName").ok_or_else(missing)?;
    let folder = folders::target(world, user, Some(name))?;
    let list = u.category_list.as_ref().ok_or_else(missing)?;
    if name.attribute("Name") != Some("CategoryList") || Some(folder) != u.folder("calendar") {
        return Err(missing());
    }
    let wanted = request
        .value("UserConfigurationProperties")
        .unwrap_or_default();
    let data = match wanted {
        "XmlData" | "All" => format!("<t:XmlData>{}</t:XmlData>", BASE64.encode(list)),
        _ => String::new(),
    };
    Ok(format!(
        "<m:UserConfiguration><t:UserConfigurationName Name=\"CategoryList\"><t:FolderId Id=\"{}\" ChangeKey=\"AQAAAA==\"/>\
         </t:UserConfigurationName>{data}</m:UserConfiguration>",
        u.folder_id(folder)
    ))
}

pub(super) fn service_configuration(world: &World, user: UserId, request: &Node) -> Reply {
    let wanted = request
        .list("RequestedConfiguration")
        .any(|name| name.text.trim() == "MailTips");
    let domain = world.users[user]
        .address
        .split_once('@')
        .map_or("", |(_, domain)| domain);
    let tips = format!(
        "<m:MailTipsConfiguration>{}{}{}{}{}<t:InternalDomains><t:Domain Name=\"{}\" IncludeSubdomains=\"false\"/>\
         </t:InternalDomains></m:MailTipsConfiguration>",
        element("MailTipsEnabled", "true"),
        element("MaxRecipientsPerGetMailTipsRequest", "50"),
        element(
            "MaxMessageSize",
            &world
                .quirks
                .max_message_size
                .min(i32::MAX as usize)
                .to_string()
        ),
        element("LargeAudienceThreshold", "25"),
        element("ShowExternalRecipientCount", "false"),
        xml::escape(domain)
    );
    let inner = "ServiceConfigurationResponseMessageType";
    Reply::Whole(format!(
        "<m:ResponseCode>NoError</m:ResponseCode><m:ResponseMessages><m:{inner} ResponseClass=\"Success\">\
         <m:ResponseCode>NoError</m:ResponseCode>{}</m:{inner}></m:ResponseMessages>",
        if wanted { tips } else { String::new() }
    ))
}

/// Looks for people whose name, login or address begins like this.
pub(super) fn resolve_names(world: &World, request: &Node) -> Reply {
    let entry = request
        .value("UnresolvedEntry")
        .unwrap_or_default()
        .to_lowercase();
    let exact = entry.strip_prefix("smtp:");
    let found: Vec<String> = world
        .users
        .iter()
        .filter(|user| match exact {
            Some(address) => user.owns(address),
            None => [&user.address, &user.login, &user.name]
                .iter()
                .any(|name| name.to_lowercase().starts_with(&entry)),
        })
        .map(|user| {
            format!(
                "<t:Resolution>{}</t:Resolution>",
                mailbox(Some(&user.name), &user.address)
            )
        })
        .collect();
    let set = format!(
        "<m:ResolutionSet TotalItemsInView=\"{}\" IncludesLastItemInRange=\"true\">{}</m:ResolutionSet>",
        found.len(),
        found.concat()
    );
    let messages = match found.len() {
        0 => message(
            "ResolveNames",
            &refuse("ErrorNameResolutionNoResults", "No results were found."),
        ),
        1 => message("ResolveNames", &Ok(set)),
        _ => format!(
            "<m:ResolveNamesResponseMessage ResponseClass=\"Warning\"><m:MessageText>Multiple results were found.\
             </m:MessageText><m:ResponseCode>ErrorNameResolutionMultipleResults</m:ResponseCode>\
             <m:DescriptiveLinkKey>0</m:DescriptiveLinkKey>{set}</m:ResolveNamesResponseMessage>"
        ),
    };
    Reply::Whole(format!(
        "<m:ResponseMessages>{messages}</m:ResponseMessages>"
    ))
}

/// Nobody can see or write the automatic replies of others.
fn check_mailbox(world: &World, user: UserId, request: &Node) -> Result<(), Refused> {
    let address = request
        .child("Mailbox")
        .and_then(|mailbox| mailbox.value("Address"))
        .unwrap_or_default();
    if world.users[user].owns(address) {
        return Ok(());
    }
    match world.user_by_address(address) {
        Some(_) => refuse(
            "ErrorAccessDenied",
            "Access is denied. Check credentials and try again.",
        ),
        None => refuse(
            "ErrorMailRecipientNotFound",
            "Unable to resolve the e-mail address to an Active Directory object.",
        ),
    }
}

pub(super) fn automatic_replies(world: &World, user: UserId, request: &Node) -> Reply {
    let away = &world.users[user].away;
    let settings = || {
        let reply = |name: &str, text: &str| match text {
            "" => format!("<t:{name}/>"),
            text => format!(
                "<t:{name} xml:lang=\"en-US\">{}</t:{name}>",
                element("Message", text)
            ),
        };
        // There is always a time, also if it means nothing.
        let (from, to) = away
            .duration
            .unwrap_or_else(|| (world.now(), world.now() + 86_400_000));
        format!(
            "<t:OofSettings>{}{}<t:Duration>{}{}</t:Duration>{}{}</t:OofSettings><m:AllowExternalOof>All</m:AllowExternalOof>",
            element("OofState", &away.state),
            element("ExternalAudience", &away.audience),
            element("StartTime", &time::format(from)),
            element("EndTime", &time::format(to)),
            reply("InternalReply", &away.inside),
            reply("ExternalReply", &away.outside),
        )
    };
    Reply::Whole(beside(
        &check_mailbox(world, user, request).map(|()| settings()),
    ))
}

pub(super) fn set_automatic_replies(world: &mut World, user: UserId, request: &Node) -> Reply {
    let mut set = || {
        check_mailbox(world, user, request)?;
        let invalid = |text| Refused::new("ErrorInvalidUserOofSettings", text);
        let new = request
            .child("UserOofSettings")
            .ok_or_else(|| invalid("There are no settings."))?;
        let text = |name: &str| {
            new.child(name)
                .and_then(|reply| reply.child("Message"))
                .map(|m| m.text.clone())
        };
        let at = |name: &str| {
            new.child("Duration")
                .and_then(|d| time::parse(d.value(name)?))
        };
        let state = new.value("OofState").unwrap_or_default();
        let duration = at("StartTime").zip(at("EndTime"));
        if state == "Scheduled" {
            let (from, to) = duration.ok_or_else(|| invalid("The duration is missing."))?;
            if to <= from || to <= world.now() {
                return refuse(
                    "ErrorInvalidScheduledOofDuration",
                    "The duration must end after its beginning, and in the future.",
                );
            }
        }
        let away = &mut world.users[user].away;
        *away = Away {
            state: state.to_owned(),
            audience: new.value("ExternalAudience").unwrap_or("All").to_owned(),
            duration: duration.or(away.duration),
            // A text that is not mentioned is gone.
            inside: text("InternalReply").unwrap_or_default(),
            outside: text("ExternalReply").unwrap_or_default(),
        };
        Ok(String::new())
    };
    let outcome = set();
    Reply::Whole(beside(&outcome))
}
