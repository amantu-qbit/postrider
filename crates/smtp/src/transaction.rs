//! One message on an open connection.
//!
//! The rule everything here follows from: a message is sent at most once. What the server has got
//! is worth nothing to it until the end of the message arrives, so up to that point every failure
//! means that nothing was sent. The end is therefore written separately, after everything before
//! it has left ([`Session::commit`]). From then on only a clear answer counts, and without one the
//! outcome is `Uncertain`.
//!
//! With CHUNKING (RFC 3030) the server confirms every part of a large message. The end is held
//! back until it has confirmed all others, which makes an uncertain outcome very unlikely: the
//! connection has to break within the last round trip. DATA has nothing like it. There the
//! connection may already be dead while the last few hundred kilobytes seem to be on their way.

use crate::{
    order::Order,
    refusal::Stage,
    reply::Reply,
    session::{LAST_WORDS, PATIENT, Session},
    wire::{Facts, Upload},
};
use pr_types::{Error, ErrorKind, MessageSource, RejectedRecipient, Result, SubmitReceipt};
use std::time::Duration;

/// RFC 5321, 4.5.3.2: until the server is ready for the message, for each block of it, and for the
/// decision at the end, which may include a spam check.
const READY: Duration = Duration::from_secs(2 * 60);
const BLOCK: Duration = Duration::from_secs(3 * 60);
const DECISION: Duration = Duration::from_secs(10 * 60);

/// Messages up to this size go out in one chunk, because the confirmation of a first one would
/// take longer than the message.
const ONE_CHUNK: u64 = 64 * 1024;
const CHUNK: u64 = 1024 * 1024;
/// How much of a larger one is held back for the end.
const LAST_CHUNK: u64 = 1024;

/// How to transfer the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transfer {
    Data,
    Chunks,
}

/// Why a message was not sent, or perhaps was.
#[derive(Debug)]
pub(crate) struct Failed {
    pub error: Error,
    pub again: Again,
}

/// What may help right away. Always `No` if the message could have been accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Again {
    No,
    /// The connection had ended before the server heard of the message.
    NewConnection,
    /// The server does not understand BDAT although it says so.
    WithData,
}

impl From<Error> for Failed {
    fn from(error: Error) -> Self {
        Self {
            error,
            again: Again::No,
        }
    }
}

impl Session {
    /// Sends one message. `wait` is the time for the first answer.
    pub async fn submit(
        &mut self,
        order: &Order,
        facts: &Facts,
        message: &dyn MessageSource,
        transfer: Transfer,
        wait: Duration,
    ) -> Result<SubmitReceipt, Failed> {
        let parameters = self.parameters(order, facts)?;
        let rejected = self.envelope(order, &parameters, wait).await?;
        let reply = match transfer {
            Transfer::Chunks if self.extensions.chunking => self.chunks(facts, message).await?,
            _ => self.data(facts, message).await?,
        };
        if !reply.is_success() {
            return Err(self.refused(Stage::Message, &reply).into());
        }
        tracing::debug!(?reply, rejected = rejected.len(), "message accepted");
        Ok(SubmitReceipt {
            rejected,
            saved_to_sent: false,
            server_id: queue_id(&reply),
        })
    }

    /// The parameters of MAIL. Fails if the server cannot do what this message needs, before it
    /// has been told anything about it.
    fn parameters(&self, order: &Order, facts: &Facts) -> Result<String> {
        let can = &self.extensions;
        if let Some(max) = can.max_size.filter(|max| facts.size > *max) {
            return Err(Error::quota(format!(
                "The message has {} MB, and the server accepts at most {} MB",
                megabytes(facts.size),
                megabytes(max)
            )));
        }
        if order.require_tls && !can.require_tls {
            return Err(Error::unsupported(
                "The server cannot promise to pass on the message with encryption only",
            ));
        }
        if order.utf8 && !can.smtp_utf8 {
            return Err(Error::unsupported(
                "This server cannot send to or from addresses with special letters before the @",
            ));
        }
        if facts.utf8_header && !can.smtp_utf8 {
            return Err(Error::unsupported(
                "This server does not accept special letters in the header of a message",
            ));
        }
        if facts.eight_bit && !can.eight_bit_mime {
            return Err(Error::unsupported(
                "This server only accepts messages that are encoded in ASCII",
            ));
        }
        let mut parameters = String::new();
        if can.size {
            parameters.push_str(&format!(" SIZE={}", facts.size));
        }
        if facts.eight_bit {
            parameters.push_str(" BODY=8BITMIME");
        }
        if order.utf8 || facts.utf8_header {
            parameters.push_str(" SMTPUTF8");
        }
        if order.require_tls {
            parameters.push_str(" REQUIRETLS");
        }
        Ok(parameters)
    }

    /// Tells the server who sends the message and who gets it. At least one recipient has been
    /// accepted when this succeeds, and nothing of the message has been sent in any case.
    async fn envelope(
        &mut self,
        order: &Order,
        parameters: &str,
        wait: Duration,
    ) -> Result<Vec<RejectedRecipient>, Failed> {
        // The connection is over, which is no surprise if it had been idle for a while.
        let gone = |error: Error| Failed {
            error,
            again: Again::NewConnection,
        };
        let mut commands = vec![format!("MAIL FROM:<{}>{parameters}\r\n", order.sender)];
        let recipients = order.recipients.iter();
        commands.extend(recipients.map(|r| format!("RCPT TO:<{}>\r\n", r.wire)));

        let together = if self.extensions.pipelining {
            commands.len()
        } else {
            1
        };
        let mut wait = wait;
        let mut waiting = order.recipients.iter();
        let mut accepted = 0;
        let mut rejected: Vec<(&str, Reply)> = Vec::new();
        let mut is_mail = true;
        for group in commands.chunks(together.max(1)) {
            for command in group {
                self.conn.queue(command.as_bytes());
            }
            if let Err(e) = self.flush(BLOCK).await {
                let reply = self.last_words().await.ok_or_else(|| gone(e))?;
                return Err(gone(self.refused(Stage::Sender, &reply)));
            }
            for _ in group {
                let reply = Reply::read(&mut self.conn, wait).await.map_err(gone)?;
                wait = PATIENT;
                let stage = if is_mail {
                    Stage::Sender
                } else {
                    Stage::Recipient
                };
                if reply.code == 421 || !(reply.is_success() || reply.is_refusal()) {
                    return Err(gone(self.refused(stage, &reply)));
                }
                if is_mail {
                    is_mail = false;
                    if !reply.is_success() {
                        return Err(self.refused(stage, &reply).into());
                    }
                } else if let Some(recipient) = waiting.next() {
                    match reply.is_success() {
                        true => accepted += 1,
                        false => rejected.push((&recipient.given, reply)),
                    }
                }
            }
        }
        if accepted == 0 {
            // One that may be accepted later is a reason to try again, and the others are reported
            // then.
            let reason = rejected
                .iter()
                .find(|(_, reply)| reply.is_temporary())
                .or(rejected.first());
            return Err(match reason {
                Some((_, reply)) => self.refused(Stage::Recipient, reply).into(),
                None => Error::internal("No recipient was asked for").into(),
            });
        }
        let report = |(email, reply): (&str, Reply)| RejectedRecipient {
            email: email.to_owned(),
            code: Some(reply.code),
            message: printable(&reply.words()),
        };
        Ok(rejected.into_iter().map(report).collect())
    }

    /// DATA: everything up to a line with nothing but a dot.
    async fn data(&mut self, facts: &Facts, message: &dyn MessageSource) -> Result<Reply, Failed> {
        // Before the server is asked, because a source that cannot be opened need not bother it.
        let mut upload = Upload::open(message, facts, true).await?;
        let reply = self.command(b"DATA\r\n", READY).await?;
        if reply.code != 354 {
            return Err(self.refused(Stage::Message, &reply).into());
        }
        self.in_message = true;
        loop {
            let block = upload.next().await?;
            self.conn.queue(&block.data);
            self.hand_over(&mut 0).await?;
            if block.is_last {
                return self.commit(b".\r\n").await;
            }
        }
    }

    /// BDAT: parts that say how long they are. Saves the round trip for DATA.
    async fn chunks(
        &mut self,
        facts: &Facts,
        message: &dyn MessageSource,
    ) -> Result<Reply, Failed> {
        let mut upload = Upload::open(message, facts, false).await?;
        self.in_message = true;
        let mut unannounced = facts.size;
        // What is missing in the current chunk, and how many have no answer yet.
        let mut room = 0;
        let mut open = 0;
        loop {
            let block = upload.next().await?;
            let mut data = block.data.as_slice();
            loop {
                let fits = usize::try_from(room).unwrap_or(usize::MAX).min(data.len());
                let (part, rest) = data.split_at_checked(fits).unwrap_or((data, b""));
                self.conn.queue(part);
                room -= part.len() as u64;
                data = rest;
                if data.is_empty() {
                    break;
                }
                // The next chunk begins.
                let (size, is_last) = next_chunk(unannounced, facts.size);
                if size == 0 {
                    return Err(Error::internal("The message is longer than its size").into());
                }
                if is_last || !self.extensions.pipelining {
                    self.hand_over(&mut open).await?;
                    self.answers(&mut open, true).await?;
                }
                let last = if is_last { " LAST" } else { "" };
                self.conn.queue(format!("BDAT {size}{last}\r\n").as_bytes());
                unannounced = unannounced.saturating_sub(size);
                room = size;
                open += u32::from(!is_last);
            }
            if block.is_last {
                return self.commit(b"").await;
            }
            self.hand_over(&mut open).await?;
        }
    }

    /// Sends what is queued of a message that is not complete yet.
    async fn hand_over(&mut self, open: &mut u32) -> Result<(), Failed> {
        let Err(e) = self.flush(BLOCK).await else {
            return self.answers(open, false).await;
        };
        // The server hung up. It may have said why, after the answers it still owed.
        for _ in 0..=*open {
            match Reply::read(&mut self.conn, LAST_WORDS).await {
                Ok(reply) if reply.is_success() => {}
                Ok(reply) => return Err(self.refused(Stage::Message, &reply).into()),
                Err(_) => break,
            }
        }
        Err(e.into())
    }

    /// Takes the answers to chunks that are there, or waits for all of them. Anything else that
    /// the server says before the end of the message is a refusal.
    async fn answers(&mut self, open: &mut u32, all: bool) -> Result<(), Failed> {
        loop {
            if self.conn.buffer().is_empty() && !(all && *open > 0) {
                match self.conn.fill_within(1, Duration::ZERO).await {
                    Ok(_) => {}
                    Err(e) if e.kind == ErrorKind::Timeout => return Ok(()),
                    Err(e) => return Err(e.into()),
                }
            }
            let reply = Reply::read(&mut self.conn, BLOCK).await?;
            if *open > 0 && reply.is_success() {
                *open -= 1;
                continue;
            }
            let error = self.refused(Stage::Message, &reply);
            // Nothing is wrong with the message then.
            let again = match reply.code {
                500..=504 if *open > 0 => Again::WithData,
                _ => Again::No,
            };
            return Err(Failed { error, again });
        }
    }

    /// Sends the end of the message. Afterwards it may have been accepted, whatever happens, unless
    /// the server says something else.
    async fn commit(&mut self, end: &[u8]) -> Result<Reply, Failed> {
        self.conn.queue(end);
        let wait = match self.flush(BLOCK).await {
            Ok(()) => DECISION,
            // Perhaps it was refused before the end arrived.
            Err(_) => LAST_WORDS,
        };
        match Reply::read(&mut self.conn, wait).await {
            Ok(reply) if reply.is_success() || reply.is_refusal() => {
                self.in_message = false;
                let again = match reply.code {
                    500..=504 if end.is_empty() => Again::WithData,
                    _ => Again::No,
                };
                if again == Again::No {
                    return Ok(reply);
                }
                let error = self.refused(Stage::Message, &reply);
                Err(Failed { error, again })
            }
            _ => Err(Error::uncertain(
                "The connection broke before the server confirmed the message. It may have been sent",
            )
            .into()),
        }
    }
}

/// How much the next chunk takes of what is left, and whether it is the last.
fn next_chunk(left: u64, total: u64) -> (u64, bool) {
    if total <= ONE_CHUNK || left <= LAST_CHUNK {
        (left, true)
    } else {
        (CHUNK.min(left - LAST_CHUNK), false)
    }
}

fn megabytes(bytes: u64) -> String {
    let tenths = bytes.div_ceil(100_000);
    format!("{}.{}", tenths / 10, tenths % 10)
}

/// For the user, who gets to see it as it is.
fn printable(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(500).collect()
}

/// The name under which the server's administrator finds the message, if the server mentions one.
fn queue_id(reply: &Reply) -> Option<String> {
    let words = reply.words();
    let after = |marker: &str| words.split_once(marker).map(|(_, id)| id);
    let id = after("queued as ")
        .or_else(|| after("with id "))
        .or_else(|| after("id="))?;
    let id = id
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ')'))
        .next()?;
    let id = id.trim_end_matches('.');
    let is_id = |c: char| c.is_ascii_graphic();
    (!id.is_empty() && id.len() <= 100 && id.chars().all(is_id)).then(|| id.to_owned())
}
