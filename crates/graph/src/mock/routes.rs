//! What each address does. Every rule comes from the document of the same name in
//! `api-reference/v1.0/api`.

use super::delta::delta;
use super::mime;
use super::query::{self, Expand, Options, compatible};
use super::render::{self, FOLDER, MESSAGE, Style, View};
use super::reply::{Refused, Reply, not_found, refuse};
use super::search;
use super::state::{File, FolderId, Message, NewMessage, Upload, UserId, World};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use pr_types::{Address, Timestamp};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

pub(super) struct Request {
    pub method: String,
    /// Without the version, still encoded.
    pub path: String,
    pub query: String,
    /// Names in lower case.
    pub headers: HashMap<String, String>,
    pub body: Bytes,
    /// Where links lead.
    pub base: String,
    pub upload_base: String,
}

impl Request {
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", String::as_str)
    }

    /// The preferences of `Prefer`.
    pub fn prefers(&self, what: &str) -> bool {
        self.header("prefer")
            .split(',')
            .any(|p| p.trim().eq_ignore_ascii_case(what))
    }

    fn style(&self) -> Style {
        Style {
            text: self.prefers("outlook.body-content-type=\"text\""),
            unsafe_html: self.prefers("outlook.allow-unsafe-html"),
        }
    }

    fn page_size(&self) -> Option<usize> {
        let find = |p: &str| {
            p.trim()
                .strip_prefix("odata.maxpagesize=")
                .and_then(|n| n.parse().ok())
        };
        self.header("prefer").split(',').find_map(find)
    }

    fn json(&self) -> Result<Value, Refused> {
        if !self
            .header("content-type")
            .to_ascii_lowercase()
            .starts_with("application/json")
        {
            return refuse(415, "UnsupportedMediaType", "The body needs a Content-Type");
        }
        match serde_json::from_slice::<Value>(&self.body) {
            Ok(v) if v.is_object() => Ok(v),
            _ => refuse(400, "BadRequest", "Unable to read JSON request payload."),
        }
    }
}

const LARGE: usize = 3 * 1024 * 1024;

pub(super) fn handle(w: &mut World, user: UserId, r: &Request) -> Result<Reply, Refused> {
    let segments: Vec<String> = r
        .path
        .trim_matches('/')
        .split('/')
        .map(query::decode_segment)
        .collect::<Result<_, _>>()?;
    let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
    let options = Options::parse(&r.query)?;
    let Some(("me", rest)) = segments.split_first().map(|(a, b)| (*a, b)) else {
        return refuse(400, "BadRequest", "Resource not found for the segment.");
    };
    match (r.method.as_str(), rest) {
        ("GET", []) => me(w, user, &options),
        ("GET", ["mailFolders"]) => folders(w, user, 0, r, &options),
        ("GET", ["mailFolders", f, "childFolders"]) => {
            folders(w, user, folder(w, user, f)?, r, &options)
        }
        ("POST", ["mailFolders"]) => create_folder(w, user, 0, r),
        ("POST", ["mailFolders", f, "childFolders"]) => {
            create_folder(w, user, folder(w, user, f)?, r)
        }
        (method, ["mailFolders", f]) => {
            one_folder(w, user, folder(w, user, f)?, method, r, &options)
        }
        ("POST", ["mailFolders", f, "move"]) => move_folder(w, user, folder(w, user, f)?, r),
        ("GET", ["mailFolders", f, "messages"]) => {
            messages(w, user, Some(folder(w, user, f)?), r, &options)
        }
        ("POST", ["mailFolders", f, "messages"]) => {
            let to = folder(w, user, f)?;
            if r.header("content-type").starts_with("text/plain") {
                return refuse(400, "BadRequest", "MIME is not supported here");
            }
            create(w, user, to, r)
        }
        ("GET", ["mailFolders", f, "messages", "delta"]) => {
            let f = folder(w, user, f)?;
            let page = r.page_size().or(options.number("$top", 1000)?);
            delta(w, user, f, &options, &format!("{}{}", r.base, r.path), page)
        }
        ("GET", ["messages"]) => messages(w, user, None, r, &options),
        ("POST", ["messages"]) => {
            let drafts = folder(w, user, "drafts")?;
            create(w, user, drafts, r)
        }
        (method, ["messages", id]) => one_message(w, user, id, method, r, &options),
        (method, ["messages", id, rest @ ..]) => {
            if !w.users[user].messages.contains_key(*id) {
                return not_found();
            }
            of_message(w, user, id, method, rest, r, &options)
        }
        ("POST", ["sendMail"]) => send_mail(w, user, r),
        ("GET", ["mailboxSettings"]) => {
            let replies = w.users[user].replies.clone();
            Ok(Reply::json(
                200,
                &json!({"timeZone": "UTC", "automaticRepliesSetting": replies}),
            ))
        }
        ("GET", ["mailboxSettings", "automaticRepliesSetting"]) => {
            Ok(Reply::json(200, &w.users[user].replies))
        }
        ("PATCH", ["mailboxSettings"]) => settings(w, user, r),
        (method, ["outlook", "masterCategories", rest @ ..]) => {
            categories(w, user, method, rest, r)
        }
        _ => refuse(400, "BadRequest", "Resource not found for the segment."),
    }
}

fn folder(w: &World, user: UserId, id: &str) -> Result<FolderId, Refused> {
    match w.users[user].folder(id) {
        Some(f) => Ok(f),
        None => not_found(),
    }
}

fn me(w: &World, user: UserId, options: &Options) -> Result<Reply, Refused> {
    options.only(&["$select"])?;
    let known = [
        "id",
        "displayName",
        "mail",
        "userPrincipalName",
        "proxyAddresses",
        "givenName",
        "surname",
    ];
    let select = options.select(&known)?;
    let wants = |n: &str| select.as_ref().is_some_and(|s| s.iter().any(|s| s == n));
    if wants("proxyAddresses") && w.quirks.no_proxy_addresses {
        return refuse(
            403,
            "Authorization_RequestDenied",
            "Insufficient privileges to complete the operation.",
        );
    }
    let u = &w.users[user];
    let mut out = Map::from_iter([
        ("displayName".to_owned(), json!(u.name)),
        ("mail".to_owned(), json!(u.address)),
        ("userPrincipalName".to_owned(), json!(u.address)),
    ]);
    if wants("proxyAddresses") {
        let others = u.aliases.iter().map(|a| format!("smtp:{a}"));
        let all: Vec<String> = [format!("SMTP:{}", u.address), format!("SIP:{}", u.address)]
            .into_iter()
            .chain(others)
            .collect();
        out.insert("proxyAddresses".into(), json!(all));
    }
    Ok(Reply::json(200, &Value::Object(out)))
}

/// One page of a list, with the link to the next. `by` is the option that the link uses.
fn page(r: &Request, by: &str, skip: usize, top: usize, mut items: Vec<Value>) -> Reply {
    let more = items.len() > top;
    items.truncate(top);
    let mut out = Map::new();
    out.insert(
        "@odata.context".into(),
        json!("https://graph.microsoft.com/v1.0/$metadata#x"),
    );
    out.insert("value".into(), Value::Array(items));
    if more {
        let old = |p: &str| {
            p.trim_start_matches("%24")
                .trim_start_matches('$')
                .starts_with(&format!("{by}="))
        };
        let rest: Vec<&str> = r
            .query
            .split('&')
            .filter(|p| !p.is_empty() && !old(p))
            .collect();
        let query = [rest.join("&"), format!("${by}={}", skip + top)].join("&");
        out.insert(
            "@odata.nextLink".into(),
            json!(format!(
                "{}{}?{}",
                r.base,
                r.path,
                query.trim_start_matches('&')
            )),
        );
    }
    Reply::json(200, &Value::Object(out))
}

fn folders(
    w: &World,
    user: UserId,
    parent: FolderId,
    r: &Request,
    options: &Options,
) -> Result<Reply, Refused> {
    options.only(&[
        "$select",
        "$top",
        "$skip",
        "$expand",
        "$filter",
        "includeHiddenFolders",
    ])?;
    let select = options.select(FOLDER)?;
    let expand = options
        .get("$expand")
        .map(Expand::parse)
        .transpose()?
        .unwrap_or_default();
    if !expand.properties.is_empty() && w.quirks.no_folder_class {
        return refuse(
            400,
            "ExpandNotSupported",
            "Expand is not allowed for this method.",
        );
    }
    let (skip, top) = (
        options.number("$skip", usize::MAX)?.unwrap_or(0),
        options.number("$top", 1000)?.unwrap_or(10),
    );
    let hidden = options.get("includeHiddenFolders") == Some("true");
    let u = &w.users[user];
    let all = u
        .children(parent)
        .filter(|f| hidden || !u.folders[*f].hidden);
    let list = all.skip(skip).take(top + 1);
    let class = !expand.properties.is_empty();
    Ok(page(
        r,
        "skip",
        skip,
        top,
        list.map(|f| render::folder(u, f, select.as_deref(), class))
            .collect(),
    ))
}

fn name_of(body: &Value) -> Result<String, Refused> {
    match body["displayName"].as_str().map(str::trim) {
        Some(name) if !name.is_empty() => Ok(name.to_owned()),
        _ => refuse(400, "ErrorInvalidRequest", "The folder needs a name."),
    }
}

fn taken(w: &World, user: UserId, parent: FolderId, name: &str, except: Option<FolderId>) -> bool {
    let u = &w.users[user];
    u.children(parent)
        .any(|f| Some(f) != except && u.folders[f].name.to_lowercase() == name.to_lowercase())
}

fn exists<T>() -> Result<T, Refused> {
    refuse(
        409,
        "ErrorFolderExists",
        "A folder with the specified name already exists.",
    )
}

fn create_folder(
    w: &mut World,
    user: UserId,
    parent: FolderId,
    r: &Request,
) -> Result<Reply, Refused> {
    let name = name_of(&r.json()?)?;
    if taken(w, user, parent, &name, None) {
        return exists();
    }
    let f = w.add_folder(user, Some(parent), &name);
    Ok(Reply::json(
        201,
        &render::folder(&w.users[user], f, None, false),
    ))
}

fn one_folder(
    w: &mut World,
    user: UserId,
    f: FolderId,
    method: &str,
    r: &Request,
    options: &Options,
) -> Result<Reply, Refused> {
    let fixed = w.users[user].folders[f].well_known.is_some();
    match method {
        "GET" => {
            options.only(&["$select", "$expand"])?;
            let select = options.select(FOLDER)?;
            Ok(Reply::json(
                200,
                &render::folder(&w.users[user], f, select.as_deref(), false),
            ))
        }
        "PATCH" | "DELETE" if fixed => refuse(
            403,
            "ErrorAccessDenied",
            "Distinguished folders cannot be changed.",
        ),
        "PATCH" => {
            let name = name_of(&r.json()?)?;
            let parent = w.users[user].folders[f].parent.unwrap_or(0);
            if taken(w, user, parent, &name, Some(f)) {
                return exists();
            }
            w.users[user].folders[f].name = name;
            Ok(Reply::json(
                200,
                &render::folder(&w.users[user], f, None, false),
            ))
        }
        "DELETE" => {
            w.delete_folder(user, f);
            Ok(Reply::empty(204))
        }
        _ => refuse(405, "MethodNotAllowed", "Not allowed"),
    }
}

fn destination(w: &World, user: UserId, r: &Request) -> Result<FolderId, Refused> {
    match r.json()?["destinationId"].as_str() {
        Some(id) => folder(w, user, id),
        None => refuse(400, "ErrorInvalidRequest", "destinationId is missing"),
    }
}

fn move_folder(w: &mut World, user: UserId, f: FolderId, r: &Request) -> Result<Reply, Refused> {
    let to = destination(w, user, r)?;
    let name = w.users[user].folders[f].name.clone();
    if taken(w, user, to, &name, Some(f)) {
        return exists();
    }
    let mut up = Some(to);
    while let Some(at) = up {
        if at == f {
            return refuse(
                400,
                "ErrorMoveCopyFailed",
                "A folder cannot be moved into itself.",
            );
        }
        up = w.users[user].folders[at].parent;
    }
    w.users[user].folders[f].parent = Some(to);
    Ok(Reply::json(
        201,
        &render::folder(&w.users[user], f, None, false),
    ))
}

fn expansion(w: &World, options: &Options) -> Result<Expand, Refused> {
    let Some(text) = options.get("$expand") else {
        return Ok(Expand::default());
    };
    let expand = Expand::parse(text)?;
    match &expand.attachments {
        Some(_) if w.quirks.no_attachments_in_lists => refuse(
            400,
            "ExpandNotSupported",
            "Expand is not allowed for this method.",
        ),
        Some(names) if w.quirks.no_content_id && names.iter().any(|n| n.contains('/')) => refuse(
            400,
            "RequestBroker--ParseUri",
            "Could not find a property named 'contentId'",
        ),
        _ if !expand.properties.is_empty() && w.quirks.no_extended_properties => refuse(
            400,
            "ErrorInvalidProperty",
            "The extended property attribute is not supported.",
        ),
        _ => Ok(expand),
    }
}

fn messages(
    w: &World,
    user: UserId,
    folder: Option<FolderId>,
    r: &Request,
    options: &Options,
) -> Result<Reply, Refused> {
    options.only(&[
        "$select",
        "$expand",
        "$filter",
        "$orderby",
        "$top",
        "$skip",
        "$search",
        "$skiptoken",
    ])?;
    let select = options.select(MESSAGE)?;
    let expand = expansion(w, options)?;
    let skip = options.number("$skip", usize::MAX)?.unwrap_or(0);
    let top = options.number("$top", 1000)?.unwrap_or(10);
    let size = top.min(w.quirks.list_page);
    let filter = options.get("$filter").map(query::filter).transpose()?;
    let order = options
        .get("$orderby")
        .map(query::order)
        .transpose()?
        .unwrap_or_default();
    if let Some(filter) = &filter {
        compatible(filter, &order)?;
    }
    if w.quirks.empty_lists && folder.is_some() {
        return Ok(page(r, "skip", 0, size, Vec::new()));
    }
    let u = &w.users[user];
    let search = match options.get("$search") {
        Some(_) if filter.is_some() || !order.is_empty() || skip > 0 => {
            return refuse(
                400,
                "SearchWithFilter",
                "$search cannot be used with $filter, $orderby or $skip",
            );
        }
        Some(s) => Some(search::parse(s, w.quirks.search_dates)?),
        None => None,
    };
    // The results of a search are not counted by the client.
    let by = if search.is_some() {
        "skiptoken"
    } else {
        "skip"
    };
    let skip = if search.is_some() {
        options.number("$skiptoken", 1000)?.unwrap_or(0)
    } else {
        skip
    };
    let everywhere: Vec<FolderId> = match folder {
        Some(f) => vec![f],
        None => (0..u.folders.len())
            .filter(|f| !u.folders[*f].deleted && !u.folders[*f].hidden)
            .collect(),
    };
    let (from, until) = filter
        .as_ref()
        .map_or((Timestamp::MIN, Timestamp::MAX), query::Expr::received);
    let mut found: Vec<View<'_>> = Vec::new();
    // Sorting by date in one folder is what we do most, so it does not touch the whole folder.
    let by_date = order
        .first()
        .is_none_or(|(p, desc)| p == "receivedDateTime" && *desc)
        && order.len() < 2;
    let enough = if by_date && everywhere.len() == 1 {
        skip + size + 1
    } else {
        usize::MAX
    };
    for f in everywhere {
        if from >= until {
            break;
        }
        for (_, id) in u.folders[f]
            .index
            .range((from, String::new())..(until, String::new()))
            .rev()
        {
            if found.len() >= enough {
                break;
            }
            let Some(m) = u.messages.get(id) else {
                continue;
            };
            let view = View::new(m, u);
            let fits = filter.as_ref().is_none_or(|f| f.holds(&|p| view.value(p)));
            if fits && search.as_ref().is_none_or(|s| s.matches(&view)) {
                found.push(view);
            }
        }
    }
    let key = |v: &View<'_>| (v.m.received, v.m.id.clone());
    if !by_date || enough == usize::MAX {
        found.sort_by_key(|v| std::cmp::Reverse(key(v)));
    }
    if let Some((path, desc)) = order.first().filter(|_| !by_date) {
        let key = |v: &View<'_>| format!("{:?}", v.value(path));
        found.sort_by_key(key);
        if *desc {
            found.reverse();
        }
    }
    let style = r.style();
    let show = |v: &View<'_>| {
        Value::Object(v.json(select.as_deref(), &expand, style, w.quirks.whole_files))
    };
    let most = if search.is_some() { 1000 } else { usize::MAX };
    if found
        .iter()
        .take(most)
        .skip(skip)
        .take(size)
        .any(|v| v.is_damaged(select.as_deref(), &expand))
    {
        return broken();
    }
    let items = found
        .iter()
        .take(most)
        .skip(skip)
        .take(size + 1)
        .map(show)
        .collect();
    Ok(page(r, by, skip, size, items))
}

fn broken<T>() -> Result<T, Refused> {
    refuse(
        500,
        "ErrorInternalServerError",
        "An internal server error occurred. The operation failed.",
    )
}

fn shown(w: &World, user: UserId, id: &str, status: u16) -> Result<Reply, Refused> {
    let u = &w.users[user];
    let Some(m) = u.messages.get(id) else {
        return not_found();
    };
    let json = View::new(m, u).json(None, &Expand::default(), Style::default(), false);
    Ok(Reply::json(status, &Value::Object(json)))
}

fn one_message(
    w: &mut World,
    user: UserId,
    id: &str,
    method: &str,
    r: &Request,
    options: &Options,
) -> Result<Reply, Refused> {
    match method {
        "GET" => {
            options.only(&["$select", "$expand"])?;
            let select = options.select(MESSAGE)?;
            let expand = expansion(w, options)?;
            let u = &w.users[user];
            let Some(m) = u.messages.get(id) else {
                return not_found();
            };
            let view = View::new(m, u);
            if view.is_damaged(select.as_deref(), &expand) {
                return broken();
            }
            let json = view.json(select.as_deref(), &expand, r.style(), w.quirks.whole_files);
            Ok(Reply::json(200, &Value::Object(json)))
        }
        "PATCH" => patch(w, user, id, r),
        "DELETE" => {
            let Some(m) = w.users[user].messages.get(id) else {
                return not_found();
            };
            check_version(w, m, r)?;
            let deleted = folder(w, user, "deleteditems")?;
            if w.quirks.delete_moves && w.users[user].messages[id].folder != deleted {
                w.move_message(user, id, deleted);
            } else {
                // From here it goes to Recoverable Items, which nobody sees.
                w.delete_message(user, id);
            }
            Ok(Reply::empty(204))
        }
        _ => refuse(405, "MethodNotAllowed", "Not allowed"),
    }
}

pub(super) fn addresses(v: &Value) -> Vec<Address> {
    let one = |r: &Value| {
        let a = &r["emailAddress"];
        Some(Address::new(a["name"].as_str(), a["address"].as_str()?))
    };
    v.as_array().into_iter().flatten().filter_map(one).collect()
}

/// What `If-Match` demands.
fn check_version(w: &World, m: &Message, r: &Request) -> Result<(), Refused> {
    let wanted = r.header("if-match");
    let etag = format!("W/\"{}\"", render::version(m.version));
    if wanted.is_empty() || w.quirks.no_if_match || wanted == etag || wanted == "*" {
        return Ok(());
    }
    refuse(
        412,
        "ErrorIrresolvableConflict",
        "The send or update operation could not be performed.",
    )
}

/// `api-reference/v1.0/api/message-update.md` lists what can be changed, and when.
fn patch(w: &mut World, user: UserId, id: &str, r: &Request) -> Result<Reply, Refused> {
    let body = r.json()?;
    let Some(m) = w.users[user].messages.get(id) else {
        return not_found();
    };
    check_version(w, m, r)?;
    let draft = m.draft;
    let always = [
        "categories",
        "flag",
        "isRead",
        "importance",
        "isReadReceiptRequested",
        "isDeliveryReceiptRequested",
    ];
    let drafts = [
        "bccRecipients",
        "ccRecipients",
        "toRecipients",
        "replyTo",
        "subject",
        "internetMessageId",
        "inferenceClassification",
    ];
    for name in body
        .as_object()
        .into_iter()
        .flatten()
        .map(|(n, _)| n.as_str())
    {
        let ok = always.contains(&name)
            || name == "singleValueExtendedProperties"
            || draft && drafts.contains(&name);
        if !ok {
            return refuse(
                400,
                "ErrorInvalidPropertySet",
                &format!("{name} cannot be changed"),
            );
        }
    }
    let verb = body["singleValueExtendedProperties"]
        .as_array()
        .and_then(|l| l.first().cloned());
    if verb.is_some() && w.quirks.no_verb {
        return refuse(
            403,
            "ErrorAccessDenied",
            "Access is denied. Check credentials and try again.",
        );
    }
    let bad = |what: &str| refuse(400, "BadRequest", &format!("{what} has the wrong type"));
    if !body["isRead"].is_null() && !body["isRead"].is_boolean() {
        return bad("isRead");
    }
    let flag = match body.pointer("/flag/flagStatus").and_then(Value::as_str) {
        None => None,
        Some("flagged") => Some("flagged"),
        Some("notFlagged") => Some("notFlagged"),
        Some("complete") => Some("complete"),
        Some(_) => return bad("flagStatus"),
    };
    // The sender asked to be told, and nobody has said that it is the reader's business.
    let m = &w.users[user].messages[id];
    let wants = || {
        !View::new(m, &w.users[user])
            .taken()
            .parsed
            .headers
            .disposition_notification_to
            .is_empty()
    };
    let becomes_read = body["isRead"] == true && !m.read;
    if becomes_read && body["isReadReceiptRequested"] != false && !m.own && wants() {
        w.receipts.push(id.to_owned());
    }
    let ids = w.quirks.own_message_ids;
    w.change(user, id, |m| {
        let mut set =
            |name: &str, value: String| m.raw = mime::with_field(&m.raw, name, Some(&value));
        for (property, field) in [
            ("toRecipients", "To"),
            ("ccRecipients", "Cc"),
            ("bccRecipients", "Bcc"),
            ("replyTo", "Reply-To"),
        ] {
            if body[property].is_array() {
                set(field, mime::list(&addresses(&body[property])));
            }
        }
        for (property, field) in [("subject", "Subject"), ("internetMessageId", "Message-ID")] {
            if let Some(value) = body[property]
                .as_str()
                .filter(|_| property == "subject" || !ids)
            {
                set(field, value.to_owned());
            }
        }
        if let Some(read) = body["isRead"].as_bool() {
            m.read = read;
        }
        if let Some(flag) = flag {
            m.flag = flag;
        }
        if let Some(list) = body["categories"].as_array() {
            m.categories = list
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
        }
        if body["bccRecipients"].is_array() {
            m.bcc = addresses(&body["bccRecipients"]);
        }
        if let Some(verb) = verb.filter(|v| {
            v["id"]
                .as_str()
                .is_some_and(|i| i.to_lowercase().ends_with("1081"))
        }) {
            m.verb = verb["value"].as_str().and_then(|v| v.parse().ok());
        }
    });
    shown(w, user, id, 200)
}

/// What the service makes of a header that it gets as MIME.
fn understood(w: &mut World, raw: Bytes) -> (Bytes, Vec<Address>) {
    let quirks = w.quirks.clone();
    let mut raw = raw;
    let mut headers = pr_mime::parse_headers(&raw);
    if quirks.mime_without_bcc && !headers.bcc.is_empty() {
        raw = mime::with_field(&raw, "Bcc", None);
        headers.bcc.clear();
    }
    if quirks.own_message_ids || headers.message_id.is_none() {
        raw = mime::with_field(
            &raw,
            "Message-ID",
            Some(&format!("<{}@mock.example>", w.next())),
        );
    }
    if quirks.names_as_addresses || quirks.main_addresses {
        for (field, list) in [
            ("To", &mut headers.to),
            ("Cc", &mut headers.cc),
            ("Bcc", &mut headers.bcc),
        ] {
            for a in list.iter_mut() {
                let name = a
                    .name
                    .take()
                    .filter(|n| n.contains('@') && quirks.names_as_addresses);
                a.email = name.unwrap_or(std::mem::take(&mut a.email));
                if let Some(user) = w
                    .user_by_address(&a.email)
                    .filter(|_| quirks.main_addresses)
                {
                    a.email = w.users[user].address.clone();
                }
            }
            if !list.is_empty() {
                raw = mime::with_field(&raw, field, Some(&mime::list(list)));
            }
        }
    }
    (raw, headers.bcc)
}

/// A new message from MIME or JSON. Always a draft, except for what `MAPI` can say.
fn create(w: &mut World, user: UserId, to: FolderId, r: &Request) -> Result<Reply, Refused> {
    if w.users[user].full {
        return refuse(403, "ErrorQuotaExceeded", "The mailbox is full.");
    }
    if r.header("content-type").starts_with("text/plain") {
        let (raw, bcc) = understood(w, mime_body(r)?);
        let new = NewMessage {
            draft: true,
            own: true,
            read: true,
            bcc,
            ..NewMessage::received(raw, w.now())
        };
        let id = w.add_message(user, to, new);
        return shown(w, user, &id, 201);
    }
    let body = r.json()?;
    let known = [
        "internetMessageId",
        "attachments",
        "singleValueExtendedProperties",
    ];
    let unknown = |n: &&String| !MESSAGE.contains(&n.as_str()) && !known.contains(&n.as_str());
    if let Some(name) = body.as_object().and_then(|o| o.keys().find(unknown)) {
        return refuse(
            400,
            "RequestBodyRead",
            &format!("The property '{name}' does not exist"),
        );
    }
    let properties = body["singleValueExtendedProperties"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if properties
        .iter()
        .any(|p| p["id"].as_str().and_then(query::property_id).is_none() || !p["value"].is_string())
    {
        return refuse(
            400,
            "ErrorInvalidProperty",
            "Extended properties have an id and a value, which is a string",
        );
    }
    let find = |tag: u32| {
        let is = |p: &&Value| {
            p["id"]
                .as_str()
                .and_then(query::property_id)
                .is_some_and(|(_, t)| t == tag)
        };
        properties
            .iter()
            .find(is)
            .and_then(|p| p["value"].as_str())
            .map(str::to_owned)
    };
    let mut files = Vec::new();
    for file in body["attachments"].as_array().into_iter().flatten() {
        files.push(attached(w, file)?);
    }
    let own = format!("<{}@mock.example>", w.next());
    let id = body["internetMessageId"]
        .as_str()
        .filter(|_| !w.quirks.own_message_ids)
        .map_or(own, str::to_owned);
    let date = find(0x0039)
        .and_then(|t| crate::time::parse(&t))
        .map(mime::date)
        .unwrap_or_default();
    let more = [
        ("Message-ID", id),
        ("Date", date),
        ("References", find(0x1039).unwrap_or_default()),
        ("In-Reply-To", find(0x1042).unwrap_or_default()),
    ];
    let new = NewMessage {
        // MSGFLAG_UNSENT is 8. Without the property, the service sets it.
        draft: find(0x0E07).is_none_or(|flags| {
            w.quirks.always_drafts || flags.parse::<u32>().is_ok_and(|f| f & 8 != 0)
        }),
        own: true,
        read: body["isRead"].as_bool().unwrap_or(true),
        high: body["importance"]
            .as_str()
            .is_some_and(|i| i.eq_ignore_ascii_case("high")),
        bcc: addresses(&body["bccRecipients"]),
        files,
        transport: find(0x007D),
        ..NewMessage::received(
            mime::from_json(&body, &more),
            find(0x0E06)
                .and_then(|t| crate::time::parse(&t))
                .unwrap_or(w.now()),
        )
    };
    let id = w.add_message(user, to, new);
    let verb = find(0x1081)
        .filter(|_| !w.quirks.no_verb)
        .and_then(|v| v.parse().ok());
    w.change(user, &id, |m| {
        if body
            .pointer("/flag/flagStatus")
            .is_some_and(|f| f == "flagged")
        {
            m.flag = "flagged";
        }
        m.categories = body["categories"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        m.verb = verb;
    });
    shown(w, user, &id, 201)
}

fn mime_body(r: &Request) -> Result<Bytes, Refused> {
    match BASE64.decode(&r.body) {
        Ok(raw) => Ok(raw.into()),
        Err(_) => refuse(
            400,
            "ErrorMimeContentInvalidBase64String",
            "Invalid base64 string for MIME content.",
        ),
    }
}

fn of_message(
    w: &mut World,
    user: UserId,
    id: &str,
    method: &str,
    rest: &[&str],
    r: &Request,
    options: &Options,
) -> Result<Reply, Refused> {
    match (method, rest) {
        ("GET", ["$value"]) => {
            let m = &w.users[user].messages[id];
            if m.damage.is_some() {
                return broken();
            }
            let raw = if m.files.is_empty() {
                m.raw.clone()
            } else {
                mime::outgoing(&m.raw, &m.files)
            };
            Ok(Reply::raw("text/plain", raw))
        }
        ("POST", ["move"]) => {
            let to = destination(w, user, r)?;
            w.move_message(user, id, to);
            shown(w, user, id, 201)
        }
        ("POST", ["copy"]) => {
            let to = destination(w, user, r)?;
            let m = &w.users[user].messages[id];
            let new = NewMessage {
                raw: m.raw.clone(),
                received: m.received,
                read: m.read,
                draft: m.draft,
                own: m.own,
                high: m.high,
                bcc: m.bcc.clone(),
                files: m.files.clone(),
                transport: m.transport.clone(),
            };
            let (flag, categories) = (m.flag, m.categories.clone());
            let copy = w.add_message(user, to, new);
            w.change(user, &copy, |m| (m.flag, m.categories) = (flag, categories));
            shown(w, user, &copy, 201)
        }
        ("POST", ["permanentDelete"]) if w.quirks.no_permanent_delete => refuse(
            400,
            "BadRequest",
            "Resource not found for the segment 'permanentDelete'.",
        ),
        ("POST", ["permanentDelete"]) => {
            check_version(w, &w.users[user].messages[id], r)?;
            w.delete_message(user, id);
            Ok(Reply::empty(204))
        }
        ("POST", ["send"]) => {
            if !r.body.is_empty() {
                return refuse(400, "ErrorInvalidRequest", "The body has to be empty.");
            }
            let m = &w.users[user].messages[id];
            if !m.draft {
                return refuse(400, "ErrorInvalidRequest", "The message is not a draft.");
            }
            let (raw, bcc, files) = (m.raw.clone(), m.bcc.clone(), m.files.clone());
            super::submit::send(w, user, &raw, &bcc, &files)?;
            w.change(user, id, |m| m.draft = false);
            let sent = folder(w, user, "sentitems")?;
            w.move_message(user, id, sent);
            Ok(Reply::empty(202))
        }
        ("GET", ["attachments", ..]) if w.users[user].messages[id].damage.is_some() => broken(),
        (_, ["attachments", rest @ ..]) => attachments(w, user, id, method, rest, r, options),
        _ => refuse(400, "BadRequest", "Resource not found for the segment."),
    }
}

fn attachments(
    w: &mut World,
    user: UserId,
    id: &str,
    method: &str,
    rest: &[&str],
    r: &Request,
    options: &Options,
) -> Result<Reply, Refused> {
    let files = |w: &World| View::new(&w.users[user].messages[id], &w.users[user]).files();
    let find = |w: &World, a: &str| files(w).into_iter().find(|f| f.id == a);
    match (method, rest) {
        ("GET", []) => {
            // `$filter` would be ignored, so it is a mistake to rely on it.
            options.only(&["$select", "$top", "$skip"])?;
            let select = options
                .get("$select")
                .map(|s| query::select(s, query::ATTACHMENT))
                .transpose()?;
            if w.quirks.no_content_id && select.iter().flatten().any(|n| n.contains('/')) {
                return refuse(
                    400,
                    "RequestBroker--ParseUri",
                    "Could not find a property named 'contentId'",
                );
            }
            let (skip, top) = (
                options.number("$skip", usize::MAX)?.unwrap_or(0),
                options.number("$top", 1000)?.unwrap_or(10),
            );
            let list = files(w);
            let list = list
                .iter()
                .skip(skip)
                .take(top + 1)
                .map(|f| render::file(f, select.as_deref(), false));
            Ok(page(r, "skip", skip, top, list.collect()))
        }
        ("GET", [a]) => match find(w, a) {
            Some(f) => Ok(Reply::json(200, &render::file(&f, None, false))),
            None => not_found(),
        },
        ("GET", [a, "$value"]) => match find(w, a) {
            Some(f) if f.mime == "message/external-body" => {
                refuse(405, "MethodNotAllowed", "OData request is not supported.")
            }
            Some(f) => Ok(Reply::raw("application/octet-stream", f.data)),
            None => not_found(),
        },
        ("POST", _) if !w.users[user].messages[id].draft => {
            refuse(400, "ErrorInvalidRequest", "Not a draft.")
        }
        ("POST", []) => {
            let file = attached(w, &r.json()?)?;
            let json = render::file(&file, None, false);
            w.change(user, id, |m| m.files.push(file));
            Ok(Reply::json(201, &json))
        }
        ("POST", ["createUploadSession"]) => {
            let body = r.json()?;
            let item = &body["AttachmentItem"];
            let size = item["size"].as_u64().unwrap_or(0);
            if item["attachmentType"] != "file" {
                return refuse(400, "ErrorInvalidRequest", "attachmentType");
            }
            if size < LARGE as u64 {
                let code = "ErrorAttachmentSizeShouldNotBeLessThanMinimumSize";
                return refuse(
                    400,
                    code,
                    "The attachment size is smaller than the minimum.",
                );
            }
            if size > 150 * 1024 * 1024 {
                return refuse(
                    413,
                    "ErrorMessageSizeExceeded",
                    "The attachment is too large.",
                );
            }
            let file = described(w, item)?;
            let key = format!("{:016x}", w.next().wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let upload = Upload {
                user,
                message: id.to_owned(),
                file,
                size,
                received: Vec::new(),
            };
            w.uploads.insert(key.clone(), upload);
            let expires = render::time(w.now() + 3600);
            let url = format!("{}/upload/{key}?authtoken=secret", r.upload_base);
            Ok(Reply::json(
                201,
                &json!({"uploadUrl": url, "expirationDateTime": expires, "nextExpectedRanges": ["0-"]}),
            ))
        }
        _ => refuse(405, "MethodNotAllowed", "Not allowed"),
    }
}

/// A file that comes with its content.
fn attached(w: &mut World, body: &Value) -> Result<File, Refused> {
    if body["@odata.type"] != "#microsoft.graph.fileAttachment" {
        return refuse(400, "ErrorInvalidRequest", "Only files here");
    }
    let data = body["contentBytes"]
        .as_str()
        .and_then(|b| BASE64.decode(b).ok());
    let Some(data) = data else {
        return refuse(400, "ErrorInvalidRequest", "contentBytes");
    };
    if data.len() >= LARGE {
        return refuse(
            413,
            "ErrorMessageSizeExceeded",
            "The attachment is too large for one request.",
        );
    }
    Ok(File {
        data: data.into(),
        ..described(w, body)?
    })
}

fn described(w: &mut World, v: &Value) -> Result<File, Refused> {
    let Some(name) = v["name"].as_str().filter(|n| !n.is_empty()) else {
        return refuse(400, "ErrorInvalidRequest", "An attachment needs a name");
    };
    Ok(File {
        id: format!("added-{}=", w.next()),
        name: name.to_owned(),
        mime: v["contentType"]
            .as_str()
            .unwrap_or("application/octet-stream")
            .to_owned(),
        inline: v["isInline"].as_bool().unwrap_or(false),
        content_id: v["contentId"].as_str().map(str::to_owned),
        data: Bytes::new(),
    })
}

fn send_mail(w: &mut World, user: UserId, r: &Request) -> Result<Reply, Refused> {
    if !r.header("content-type").starts_with("text/plain") {
        return refuse(400, "BadRequest", "This server takes MIME only");
    }
    let (raw, bcc) = understood(w, mime_body(r)?);
    super::submit::send(w, user, &raw, &bcc, &[])?;
    let sent = folder(w, user, "sentitems")?;
    let copy = NewMessage {
        own: true,
        read: true,
        bcc,
        ..NewMessage::received(raw, w.now())
    };
    w.add_message(user, sent, copy);
    Ok(Reply::empty(202))
}

fn settings(w: &mut World, user: UserId, r: &Request) -> Result<Reply, Refused> {
    let body = r.json()?;
    if body
        .as_object()
        .is_none_or(|o| o.keys().any(|k| k != "automaticRepliesSetting"))
    {
        return refuse(400, "ErrorInvalidRequest", "Unknown setting");
    }
    let new = body["automaticRepliesSetting"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let known = &mut w.users[user].replies;
    let mut merged = known.clone();
    for (name, value) in new {
        if merged.get(&name).is_none() {
            return refuse(400, "ErrorInvalidRequest", "Unknown setting");
        }
        merged[name] = value;
    }
    let one_of =
        |name: &str, values: &[&str]| merged[name].as_str().is_some_and(|v| values.contains(&v));
    let zone =
        |name: &str| merged[name]["timeZone"].is_string() && merged[name]["dateTime"].is_string();
    if !one_of("status", &["disabled", "alwaysEnabled", "scheduled"])
        || !one_of("externalAudience", &["none", "contactsOnly", "all"])
        || !zone("scheduledStartDateTime")
        || !zone("scheduledEndDateTime")
    {
        return refuse(400, "ErrorInvalidRequest", "Invalid automatic reply");
    }
    let time = |name: &str| {
        merged[name]["dateTime"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    if merged["status"] == "scheduled"
        && time("scheduledStartDateTime") >= time("scheduledEndDateTime")
    {
        return refuse(
            400,
            "ErrorInvalidTimeSettings",
            "The start has to be before the end.",
        );
    }
    *known = merged;
    Ok(Reply::json(200, &json!({"automaticRepliesSetting": known})))
}

fn categories(
    w: &mut World,
    user: UserId,
    method: &str,
    rest: &[&str],
    r: &Request,
) -> Result<Reply, Refused> {
    if w.quirks.no_categories {
        return refuse(
            403,
            "ErrorAccessDenied",
            "Access is denied. Check credentials and try again.",
        );
    }
    let show =
        |c: &super::state::Category| json!({"id": c.id, "displayName": c.name, "color": c.color});
    let list = &mut w.users[user].categories;
    match (method, rest) {
        ("GET", []) => Ok(Reply::json(
            200,
            &json!({"value": list.iter().map(show).collect::<Vec<_>>()}),
        )),
        ("POST", []) => {
            let body = r.json()?;
            let name = name_of(&body)?;
            if list
                .iter()
                .any(|c| c.name.to_lowercase() == name.to_lowercase())
            {
                return refuse(409, "ErrorNameAlreadyExists", "The category exists.");
            }
            let color = body["color"].as_str().unwrap_or("none").to_owned();
            let new = w.add_category(user, &name, &color);
            Ok(Reply::json(201, &show(&w.users[user].categories[new])))
        }
        ("DELETE", [id]) => match list.iter().position(|c| c.id == *id) {
            Some(at) => {
                list.remove(at);
                Ok(Reply::empty(204))
            }
            None => not_found(),
        },
        _ => refuse(405, "MethodNotAllowed", "Not allowed"),
    }
}
