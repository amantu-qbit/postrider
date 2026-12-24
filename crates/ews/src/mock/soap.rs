//! Envelopes, and which part of the server carries out what they ask for.

use super::reply::{Refused, Reply, refuse};
use super::state::{Subscription, UserId, World};
use super::xml::Node;
use super::{Quirks, folders, items, schema, settings, sync};

/// Versions of the protocol by the first build that knows them.
const VERSIONS: [([u32; 3], &str); 9] = [
    ([8, 0, 0], "Exchange2007"),
    ([8, 1, 0], "Exchange2007_SP1"),
    ([14, 0, 0], "Exchange2010"),
    ([14, 1, 0], "Exchange2010_SP1"),
    ([14, 2, 0], "Exchange2010_SP2"),
    ([15, 0, 0], "Exchange2013"),
    ([15, 0, 847], "Exchange2013_SP1"),
    ([15, 1, 0], "Exchange2015"),
    ([15, 1, 1], "Exchange2016"),
];

pub(super) struct Envelope {
    pub version: String,
    culture: Option<String>,
    pub request: Node,
}

pub(super) fn read(body: &[u8]) -> Result<Envelope, String> {
    let text = std::str::from_utf8(body).map_err(|_| "the request is not UTF-8")?;
    let mut root = Node::parse(text)?;
    let names: Vec<&str> = root
        .children
        .iter()
        .map(|child| child.name.as_str())
        .collect();
    if root.name != "soap:Envelope" || names != ["soap:Header", "soap:Body"] {
        return Err("this is not an envelope with a header and a body".into());
    }
    let (body, header) = (
        root.children.pop().unwrap_or_default(),
        root.children.pop().unwrap_or_default(),
    );
    let mut envelope = Envelope {
        version: String::new(),
        culture: None,
        request: Node::default(),
    };
    for field in header.children {
        match field.name.as_str() {
            "t:RequestServerVersion" => {
                envelope.version = field.attribute("Version").unwrap_or_default().to_owned();
            }
            "t:MailboxCulture" => envelope.culture = Some(field.text),
            other => return Err(format!("the header {other} is not known here")),
        }
    }
    let mut payload = body.children.into_iter();
    envelope.request = payload.next().ok_or("the body is empty")?;
    match payload.next() {
        Some(_) => Err("the body has more than one element".into()),
        None => Ok(envelope),
    }
}

impl Envelope {
    pub fn operation(&self) -> &str {
        let name = self.request.local();
        // Two of them have the word in their names, but not in what they are called.
        name.strip_suffix("Request").unwrap_or(name)
    }

    /// Whether a server of this version understands the request.
    pub fn check(&self, quirks: &Quirks) -> Result<(), Refused> {
        let [major, minor, build, _] = quirks.version;
        let place = |name: &str| VERSIONS.iter().position(|(_, version)| *version == name);
        let newest = VERSIONS
            .iter()
            .rposition(|(since, _)| *since <= [major, minor, build]);
        let Some(asked) = place(&self.version).filter(|asked| Some(*asked) <= newest) else {
            let text = format!("The version {:?} is not known.", self.version);
            return refuse("ErrorInvalidServerVersion", &text);
        };
        let wrong = |text: &str| {
            let text = format!("The request failed schema validation: {text}");
            refuse("ErrorSchemaValidation", &text)
        };
        if self.request.attribute("SuppressReadReceipts").is_some()
            && Some(asked) < place("Exchange2013_SP1")
        {
            return wrong("The 'SuppressReadReceipts' attribute is not declared.");
        }
        let has_date = |text: &str| text.contains('/');
        if self
            .request
            .child("QueryString")
            .is_some_and(|q| has_date(&q.text))
            && self.culture.as_deref() != Some("en-US")
        {
            return refuse(
                "ErrorInvalidArgument",
                "This date is not in the language of the mailbox.",
            );
        }
        schema::check(&self.request).or_else(|text| wrong(&text))
    }
}

/// The part of a request that lists what it is about.
const LISTS: [&str; 5] = [
    "ItemIds",
    "FolderIds",
    "AttachmentIds",
    "ItemChanges",
    "Items",
];

/// Carries out a request. `refused` is a code for all of its items from a certain one on.
pub(super) fn operate(
    world: &mut World,
    user: UserId,
    request: &Node,
    refused: Option<&(String, usize)>,
) -> Result<Reply, Refused> {
    let mut shortened;
    let mut left_out = Vec::new();
    let mut request = request;
    if let Some((code, from)) = refused {
        let refused = Err(Refused::new(code, "Something is wrong with this one."));
        shortened = request.clone();
        let list = shortened
            .children
            .iter_mut()
            .find(|child| LISTS.contains(&child.local()));
        // What has no list is about one thing.
        let Some(list) = list else {
            return Ok(Reply::Messages(vec![refused]));
        };
        left_out = vec![refused; list.children.len().saturating_sub(*from)];
        list.children.truncate(*from);
        request = &shortened;
    }
    let mut all = match request.local() {
        "GetFolder" => folders::get(world, user, request),
        "FindFolder" => folders::list(world, user, request),
        "CreateFolder" => folders::create(world, user, request),
        "UpdateFolder" => folders::update(world, user, request),
        "MoveFolder" => folders::relocate(world, user, request),
        "DeleteFolder" => folders::delete(world, user, request),
        "GetItem" => items::get(world, user, request),
        "FindItem" => items::list(world, user, request),
        "CreateItem" => items::create(world, user, request),
        "UpdateItem" => items::update(world, user, request),
        "MoveItem" | "CopyItem" => items::relocate(world, user, request),
        "DeleteItem" => items::delete(world, user, request),
        "GetAttachment" => items::attachments(world, user, request),
        "SyncFolderItems" => sync::changes(world, user, request),
        "Subscribe" => vec![Ok(subscribe(world, user))],
        "GetUserConfiguration" => vec![settings::user_configuration(world, user, request)],
        "GetServiceConfiguration" => {
            return Ok(settings::service_configuration(world, user, request));
        }
        "ResolveNames" => return Ok(settings::resolve_names(world, request)),
        "GetUserOofSettingsRequest" => {
            return Ok(settings::automatic_replies(world, user, request));
        }
        "SetUserOofSettingsRequest" => {
            return Ok(settings::set_automatic_replies(world, user, request));
        }
        "GetStreamingEvents" => {
            return Ok(Reply::Stream {
                subscriptions: request
                    .list("SubscriptionIds")
                    .map(|id| id.text.clone())
                    .collect(),
                minutes: request
                    .value("ConnectionTimeout")
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(1),
            });
        }
        _ => return refuse("ErrorInvalidRequest", "This operation is not known here."),
    };
    all.extend(left_out);
    Ok(Reply::Messages(all))
}

/// Everything that happens in the mailbox from now on is kept for this subscription.
fn subscribe(world: &mut World, user: UserId) -> String {
    let id = format!("subscription-{}", world.next());
    world.users[user].subscriptions.push(Subscription {
        id: id.clone(),
        events: Vec::new(),
    });
    format!("<m:SubscriptionId>{id}</m:SubscriptionId>")
}
