//! One request and its answer in SOAP 1.1, the way Exchange uses it.
//!
//! An answer is an envelope with one element in its body. For almost all operations that element
//! contains a list with one *response message* for each thing asked for, and each of them succeeds
//! or fails on its own. [`Answer`] gives them out one after the other while the rest is still on
//! the way, so a page of a hundred messages never exists as a whole.

use crate::client::Client;
use crate::error::Refusal;
use crate::http::{Body, Failed, Lane, Request, Response};
use crate::xml::{Element, Scanner, Token, Tree};
use bytes::Bytes;
use pr_types::transfer::TransferDecoder;
use pr_types::{Error, MessageSource, Result, Timestamp, TransferEncoding};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncWrite, AsyncWriteExt};

/// Largest response message in memory. Bodies are limited to a few hundred kilobytes when we ask
/// for them, and attachments never get here.
const MAX_MESSAGE: usize = 32 * 1024 * 1024;

const ACTIONS: &str = "http://schemas.microsoft.com/exchange/services/2006/messages/";

/// Versions of the protocol that we can speak, the best first.
///
/// 2013 SP1 brings the attribute that keeps "mark as read" from sending a read receipt. Everything
/// else is in 2013, and nothing newer is of use for mail.
const VERSIONS: [&str; 2] = ["Exchange2013_SP1", "Exchange2013"];

/// A request: the content of the SOAP body and how to send it.
pub(crate) struct Call<'a> {
    operation: &'static str,
    before: String,
    /// A message to put after `before`, in base64, and what follows it.
    message: Option<(&'a dyn MessageSource, String)>,
    patience: Option<Duration>,
    streamed: bool,
    repeatable: bool,
    culture: Option<&'static str>,
}

impl<'a> Call<'a> {
    /// `operation` as in the documentation, `body` with the prefixes `m` and `t`.
    pub fn new(operation: &'static str, body: impl Into<String>) -> Self {
        Self {
            operation,
            before: body.into(),
            message: None,
            patience: None,
            streamed: false,
            repeatable: true,
            culture: None,
        }
    }

    /// Dates and names in the request are written as in this language.
    pub fn in_language(mut self, culture: &'static str) -> Self {
        self.culture = Some(culture);
        self
    }

    /// Puts a message, in base64, and more text after the body so far.
    pub fn with_message(
        mut self,
        message: &'a dyn MessageSource,
        after: impl Into<String>,
    ) -> Self {
        self.message = Some((message, after.into()));
        self
    }

    /// Doing it twice is not the same as doing it once, so it is never repeated on our own.
    pub fn once(mut self) -> Self {
        self.repeatable = false;
        self
    }

    /// The answer is a stream that shows a sign of life at least this often.
    pub fn streamed(mut self, patience: Duration) -> Self {
        self.patience = Some(patience);
        self.streamed = true;
        self
    }

    fn request(&self, version: &str) -> Request<'a> {
        let culture = self
            .culture
            .map(|c| format!("<t:MailboxCulture>{c}</t:MailboxCulture>"));
        let culture = culture.unwrap_or_default();
        let start = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
             <soap:Envelope xmlns:soap=\"http://schemas.xmlsoap.org/soap/envelope/\" \
             xmlns:m=\"http://schemas.microsoft.com/exchange/services/2006/messages\" \
             xmlns:t=\"http://schemas.microsoft.com/exchange/services/2006/types\">\
             <soap:Header><t:RequestServerVersion Version=\"{version}\"/>{culture}</soap:Header>\
             <soap:Body>{}",
            self.before
        );
        const END: &str = "</soap:Body></soap:Envelope>";
        let body = match &self.message {
            None => Body::Text(Bytes::from(start + END)),
            Some((message, after)) => Body::Message {
                before: start.into(),
                message: *message,
                after: format!("{after}{END}").into(),
            },
        };
        let mut request = Request::new(format!("{ACTIONS}{}", self.operation), body);
        request.patience = self.patience.unwrap_or(request.patience);
        request.compressed = !self.streamed;
        request.repeatable = self.repeatable;
        request
    }
}

/// Why there is no answer.
#[derive(Debug)]
pub(crate) enum Trouble {
    /// Something between here and there.
    Transport(Failed),
    /// The server refused the request as a whole.
    Fault(Refusal),
}

impl From<Failed> for Trouble {
    fn from(failed: Failed) -> Self {
        Self::Transport(failed)
    }
}

impl From<Trouble> for Error {
    fn from(trouble: Trouble) -> Self {
        match trouble {
            Trouble::Transport(failed) => failed.error,
            Trouble::Fault(refusal) => refusal.error(),
        }
    }
}

/// What the server says about itself, for the diagnostics page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServerVersion {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
    pub revision: u32,
}

impl ServerVersion {
    /// It says that it is Exchange 2013, but of a revision that Microsoft never made.
    pub fn is_grommunio(&self) -> bool {
        (self.major, self.minor, self.build, self.revision) == (15, 0, 847, 4040)
    }

    /// The name it is sold under.
    pub fn product(&self) -> Option<&'static str> {
        Some(match (self.major, self.minor) {
            _ if self.is_grommunio() => "grommunio",
            (15, 0) => "Exchange 2013",
            (15, 1) => "Exchange 2016",
            (15, 2) if self.build >= 2562 => "Exchange Subscription Edition",
            (15, 2) => "Exchange 2019",
            _ => return None,
        })
    }
}

/// Makes requests and remembers what the server is.
pub(crate) struct Soap {
    pub client: Client,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Index into [`VERSIONS`].
    version: usize,
    /// The server has answered to this version.
    settled: bool,
    server: Option<ServerVersion>,
}

impl Soap {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the server said about itself last.
    pub fn server(&self) -> Option<ServerVersion> {
        self.state().server.clone()
    }

    /// Whether an attribute that came with 2013 SP1 can be used. Certain after
    /// [`settle_version`](Self::settle_version).
    pub fn has_sp1(&self) -> bool {
        self.state().version == 0
    }

    /// Sends a request. The answer is positioned before its first response message.
    ///
    /// `build` makes the body and is called again if the server turns out to speak only an older
    /// version of the protocol.
    pub async fn call<'a>(
        &self,
        lane: Lane,
        build: impl Fn(&Self) -> Call<'a>,
    ) -> Result<Answer, Trouble> {
        let version = self.state().version;
        let first = self.call_as(lane, &build(self), version).await;
        let Err(Trouble::Fault(refusal)) = &first else {
            self.state().settled |= first.is_ok();
            return first;
        };
        if !refusal.is_about_version() || version + 1 >= VERSIONS.len() {
            return first;
        }
        self.state().version = version + 1;
        let second = self.call_as(lane, &build(self), version + 1).await;
        if matches!(&second, Err(Trouble::Fault(refusal)) if refusal.is_about_version()) {
            // Then it was not about the version.
            self.state().version = version;
            return first;
        }
        self.state().settled |= second.is_ok();
        second
    }

    /// Finds out which version of the protocol the server speaks, unless an answer has shown it
    /// already. For requests that are not the same in all versions.
    pub async fn settle_version(&self, lane: Lane) -> Result<()> {
        if self.state().settled {
            return Ok(());
        }
        self.ping(lane).await
    }

    /// Asks for next to nothing, to see whether the server answers.
    pub async fn ping(&self, lane: Lane) -> Result<()> {
        self.call(lane, |_| ping()).await?.only().await?;
        Ok(())
    }

    async fn call_as(
        &self,
        lane: Lane,
        call: &Call<'_>,
        version: usize,
    ) -> Result<Answer, Trouble> {
        let version = VERSIONS.get(version).copied().unwrap_or_default();
        let response = self
            .client
            .send(lane, &call.request(version), &ping().request(version))
            .await?;
        let mut answer = Answer::new(response, call.streamed);
        // From here on the server has worked on the request, and what it did is not known if its
        // answer cannot be read.
        let lost = |error| {
            Trouble::Transport(Failed {
                error,
                sent: true,
                silent: false,
            })
        };
        let begun = answer.begin().await.map_err(lost)?;
        if let Some(server) = answer.server.take() {
            self.state().server = Some(server);
        }
        match begun {
            Begin::Payload => Ok(answer),
            Begin::Fault => {
                let refusal = answer.fault().await.map_err(lost)?;
                answer.finish().await;
                Err(Trouble::Fault(refusal))
            }
            Begin::Nothing => Err(lost(Error::unsupported(
                "The answer did not come from Exchange Web Services",
            ))),
        }
    }
}

fn ping() -> Call<'static> {
    Call::new(
        "GetFolder",
        "<m:GetFolder><m:FolderShape><t:BaseShape>IdOnly</t:BaseShape></m:FolderShape>\
         <m:FolderIds><t:DistinguishedFolderId Id=\"inbox\"/></m:FolderIds></m:GetFolder>",
    )
}

/// An answer that is still arriving.
pub(crate) struct Answer {
    response: Option<Response>,
    scanner: Scanner,
    tree: Tree,
    place: Place,
    /// More documents follow the first.
    streamed: bool,
    server: Option<ServerVersion>,
    server_time: Timestamp,
}

/// Where in the envelope the next token is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Before, between and after documents.
    Outside,
    /// The only element of the body has begun, and is all that the tree contains.
    Payload,
    /// Inside the list of response messages.
    Messages,
    /// The payload has ended.
    Rest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Begin {
    Payload,
    Fault,
    /// No document was left.
    Nothing,
}

impl Answer {
    fn new(mut response: Response, streamed: bool) -> Self {
        let server_time = response
            .head
            .get("date")
            .and_then(|date| httpdate::parse_http_date(date).ok())
            .and_then(|date| date.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|date| Timestamp::try_from(date.as_secs()).ok())
            .unwrap_or_else(crate::time::now);
        if streamed {
            response.never_ends();
        }
        Self {
            response: Some(response),
            scanner: Scanner::new(),
            tree: Tree::new(MAX_MESSAGE),
            place: Place::Outside,
            streamed,
            server: None,
            server_time,
        }
    }

    /// What time it is for the server, as far as it says so. Its own times can be compared with
    /// this, whatever the clock here shows.
    pub fn server_time(&self) -> Timestamp {
        self.server_time
    }

    /// Hands over tokens until `on` has what it wants. `None` if the input ends before.
    async fn advance<R: Send>(
        &mut self,
        mut on: impl FnMut(Token<'_>, &mut Tree) -> Result<Option<R>> + Send,
    ) -> Result<Option<R>> {
        loop {
            while let Some(token) = self.scanner.next()? {
                if let Some(found) = on(token, &mut self.tree)? {
                    return Ok(Some(found));
                }
            }
            let Some(response) = &mut self.response else {
                return Ok(None);
            };
            let scanner = &mut self.scanner;
            if !response.next(|piece| scanner.feed(piece)).await? {
                return Ok(None);
            }
        }
    }

    /// Reads up to the element in the body of the next envelope, which begins the tree.
    async fn begin(&mut self) -> Result<Begin> {
        let foreign = || Error::unsupported("The answer did not come from Exchange Web Services");
        let mut server = None;
        let mut path: Vec<&'static str> = Vec::new();
        let begun = self
            .advance(|token, tree| {
                let tag = match token {
                    Token::Start(tag) => tag,
                    Token::Text(_) => return Ok(None),
                    Token::End => {
                        path.pop();
                        return Ok(None);
                    }
                    // An envelope without a body.
                    Token::EndOfDocument => return Err(foreign()),
                };
                let name = match (path.len(), tag.name()) {
                    (0, "Envelope") => "Envelope",
                    (0, _) => return Err(foreign()),
                    (1, "Body") => "Body",
                    (2, name) if path.last() == Some(&"Body") => {
                        tree.clear();
                        tree.start(&tag)?;
                        let fault = name == "Fault";
                        return Ok(Some(if fault { Begin::Fault } else { Begin::Payload }));
                    }
                    (_, "ServerVersionInfo") => {
                        let mut numbers = [0; 4];
                        for (number, key) in numbers.iter_mut().zip([
                            "MajorVersion",
                            "MinorVersion",
                            "MajorBuildNumber",
                            "MinorBuildNumber",
                        ]) {
                            let value = tag.attribute(key)?;
                            *number = value.and_then(|v| v.parse().ok()).unwrap_or_default();
                        }
                        let [major, minor, build, revision] = numbers;
                        server = Some(ServerVersion {
                            major,
                            minor,
                            build,
                            revision,
                        });
                        ""
                    }
                    _ => "",
                };
                path.push(name);
                Ok(None)
            })
            .await
            // What is not XML at all is a web page, however it is labelled.
            .map_err(|e| match e.kind {
                pr_types::ErrorKind::Protocol if self.place == Place::Outside => foreign(),
                _ => e,
            })?;
        self.server = server;
        self.place = Place::Payload;
        Ok(begun.unwrap_or(Begin::Nothing))
    }

    /// Completes the element with which the tree begins.
    async fn fill(&mut self) -> Result<()> {
        self.advance(add).await?.ok_or_else(cut_off)
    }

    async fn fault(&mut self) -> Result<Refusal> {
        self.fill().await?;
        let fault = self.tree.root().ok_or_else(cut_off)?;
        let said = fault.child_text("faultstring").unwrap_or_default();
        Ok(Refusal::read(fault.child("detail").unwrap_or(fault), said))
    }

    /// Moves to the next response message, whose start tag begins the tree. False after the last.
    async fn next_message(&mut self) -> Result<bool> {
        if matches!(self.place, Place::Rest | Place::Outside) {
            return Ok(false);
        }
        let mut place = self.place;
        // How deep we are inside something that is of no interest.
        let mut inside = 0u32;
        let found = self
            .advance(|token, tree| {
                Ok(match token {
                    Token::Start(tag) if inside == 0 && place == Place::Messages => {
                        tree.clear();
                        tree.start(&tag)?;
                        Some(true)
                    }
                    Token::Start(tag) if inside == 0 && tag.name() == "ResponseMessages" => {
                        place = Place::Messages;
                        None
                    }
                    Token::Start(_) => {
                        inside += 1;
                        None
                    }
                    Token::End if inside > 0 => {
                        inside -= 1;
                        None
                    }
                    Token::End if place == Place::Messages => {
                        place = Place::Payload;
                        None
                    }
                    Token::End => {
                        place = Place::Rest;
                        Some(false)
                    }
                    Token::Text(_) => None,
                    Token::EndOfDocument => return Err(cut_off()),
                })
            })
            .await?;
        self.place = place;
        found.ok_or_else(cut_off)
    }

    /// The next response message, `None` after the last. Then the connection is free again, unless
    /// this is a stream.
    pub async fn next(&mut self) -> Result<Option<Reply<'_>>> {
        if !self.next_message().await? {
            if !self.streamed {
                self.finish().await;
            }
            return Ok(None);
        }
        self.fill().await?;
        Ok(self.tree.root().map(Reply))
    }

    /// Like [`next`](Self::next), but the text of every element with one of these names is decoded
    /// from base64 and written to `out` as it arrives. Returns the number of bytes, too.
    pub async fn next_into(
        &mut self,
        names: &[&str],
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<Option<(Reply<'_>, u64)>> {
        if !self.next_message().await? {
            self.finish().await;
            return Ok(None);
        }
        let mut written = 0;
        let mut decoder = None;
        let mut data = Vec::new();
        loop {
            let done = self
                .advance(|token, tree| {
                    if let Some(open) = &mut decoder {
                        match token {
                            Token::Text(text) => {
                                TransferDecoder::push(open, text.as_bytes(), &mut data);
                                return Ok((!data.is_empty()).then_some(false));
                            }
                            // There are no elements inside base64.
                            Token::Start(_) => return Err(cut_off()),
                            Token::End | Token::EndOfDocument => {
                                if let Some(open) = decoder.take() {
                                    open.finish(&mut data);
                                }
                                tree.end()?;
                                return Ok(Some(false));
                            }
                        }
                    }
                    if let Token::Start(tag) = &token
                        && names.contains(&tag.name())
                    {
                        decoder = Some(TransferDecoder::new(TransferEncoding::Base64));
                    }
                    Ok(add(token, tree)?.map(|()| true))
                })
                .await?
                .ok_or_else(cut_off)?;
            if !data.is_empty() {
                out.write_all(&data).await?;
                written += data.len() as u64;
                data.clear();
            }
            if done {
                return Ok(self.tree.root().map(|root| (Reply(root), written)));
            }
        }
    }

    /// The whole content of the body, for the few operations that do not answer with a list.
    pub async fn whole(&mut self) -> Result<Element<'_>> {
        self.fill().await?;
        self.place = Place::Rest;
        self.finish().await;
        self.tree.root().ok_or_else(cut_off)
    }

    /// Like [`whole`](Self::whole), for operations that put the code beside the result and not
    /// around it.
    pub async fn whole_success(&mut self) -> Result<Element<'_>> {
        let root = self.whole().await?;
        let message = root.child("ResponseMessage").ok_or_else(cut_off)?;
        Reply(message).check().map_err(|refusal| refusal.error())?;
        Ok(root)
    }

    /// The only response message of an answer that must have one, if it is a success.
    pub async fn only(&mut self) -> Result<Element<'_>> {
        if !self.next_message().await? {
            return Err(cut_off());
        }
        self.fill().await?;
        // Nothing may follow, but the connection is worth waiting for the end.
        while self.skip_message().await? {}
        self.finish().await;
        let root = self.tree.root().ok_or_else(cut_off)?;
        Reply(root).check().map_err(|refusal| refusal.error())
    }

    /// Reads over one response message without touching the tree.
    async fn skip_message(&mut self) -> Result<bool> {
        let mut inside = 0u32;
        let mut place = self.place;
        let found = self
            .advance(|token, _| {
                match token {
                    Token::Start(_) => inside += 1,
                    Token::Text(_) => {}
                    Token::End if inside > 1 => inside -= 1,
                    Token::End if inside == 1 => return Ok(Some(true)),
                    Token::End if place == Place::Messages => place = Place::Payload,
                    Token::End => {
                        place = Place::Rest;
                        return Ok(Some(false));
                    }
                    Token::EndOfDocument => return Err(cut_off()),
                }
                Ok(None)
            })
            .await?;
        self.place = place;
        found.ok_or_else(cut_off)
    }

    /// Goes on to the next envelope of a stream. False when the server has ended the stream.
    pub async fn next_document(&mut self) -> Result<bool> {
        if self.place != Place::Outside {
            self.advance(|token, _| Ok((token == Token::EndOfDocument).then_some(())))
                .await?
                .ok_or_else(cut_off)?;
            self.place = Place::Outside;
        }
        match self.begin().await? {
            Begin::Payload => Ok(true),
            Begin::Nothing => {
                self.finish().await;
                Ok(false)
            }
            Begin::Fault => Err(self.fault().await?.error()),
        }
    }

    async fn finish(&mut self) {
        if let Some(response) = self.response.take() {
            response.finish().await;
        }
    }
}

/// Puts a token into the tree. Returns something when the outermost element ends.
fn add(token: Token<'_>, tree: &mut Tree) -> Result<Option<()>> {
    match token {
        Token::Start(tag) => tree.start(&tag)?,
        Token::Text(text) => tree.text(text)?,
        Token::End | Token::EndOfDocument => return Ok(tree.end()?.then_some(())),
    }
    Ok(None)
}

fn cut_off() -> Error {
    Error::network("The answer of the server is not complete")
}

/// A response message.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Reply<'a>(Element<'a>);

impl<'a> Reply<'a> {
    /// The content if it is a success, possibly with a warning.
    pub fn check(self) -> Result<Element<'a>, Refusal> {
        let element = self.0;
        match element.attribute("ResponseClass") {
            Some("Success" | "Warning") => Ok(element),
            _ => Err(Refusal::read(element, "")),
        }
    }
}
