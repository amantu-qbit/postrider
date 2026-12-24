//! APPEND: a message on its way to the server.

use super::{Done, During, Kind, LONG, Outcome, Response, Session, outcome, refused};
use crate::wire::{command::Command, response::Status};
use pr_types::{Error, MessageSource, Result};
use tokio::io::AsyncReadExt;

/// Messages up to this size are sent without asking, if the server allows it. For larger ones it is
/// better to hear first that the mailbox is full.
const AT_ONCE: u64 = 64 * 1024;

impl Session {
    /// Sends `command` followed by the message as a literal. Returns with the server's answer.
    pub async fn upload(
        &mut self,
        command: &Command,
        message: &dyn MessageSource,
    ) -> Result<Outcome> {
        self.settle().await?;
        let size = message.len();
        let mut source = message.open().await?;
        let at_once = size <= AT_ONCE
            && self
                .caps
                .literal_at_once(usize::try_from(size).unwrap_or(usize::MAX));
        let mut segments = self.segments(command);
        let last = segments.pop().unwrap_or_default();
        let tag = self.push(Kind::Command, command.names.clone());
        for segment in segments {
            self.conn.queue(&segment);
            if let Some(refused) = self.wait_for_request(tag).await? {
                return Ok(refused);
            }
        }
        // The size takes the place of the line end.
        self.conn.queue(last.strip_suffix(b"\r\n").unwrap_or(&last));
        self.conn
            .queue(format!("{{{size}{}}}\r\n", if at_once { "+" } else { "" }).as_bytes());
        if !at_once && let Some(refused) = self.wait_for_request(tag).await? {
            return Ok(refused);
        }
        // From here to the last byte the connection is of no use for anything else.
        self.broken = true;
        let mut left = size;
        let mut chunk = vec![0; 16 * 1024];
        while left > 0 {
            let want = chunk.len().min(usize::try_from(left).unwrap_or(usize::MAX));
            let n = source
                .read(chunk.get_mut(..want).unwrap_or_default())
                .await?;
            if n == 0 {
                return Err(Error::storage("The message is shorter than announced"));
            }
            if let Err(e) = self.conn.write(chunk.get(..n).unwrap_or_default()).await {
                return Err(self.last_words(e).await);
            }
            left = left.saturating_sub(n as u64);
        }
        self.broken = false;
        self.conn.queue(b"\r\n");
        loop {
            match self.next(LONG).await?.1 {
                Response::Done(t, answer) if t == tag => return Ok(outcome(&answer)),
                _ => {}
            }
        }
    }

    /// `None` when the server wants the rest of the command, otherwise what it said instead.
    async fn wait_for_request(&mut self, tag: u32) -> Result<Option<Outcome>> {
        loop {
            match self.next(LONG).await?.1 {
                Response::Continue(_) => return Ok(None),
                Response::Done(t, answer) if t == tag => {
                    return Ok(Some(match answer.status {
                        // Nothing was stored, whatever it says.
                        Status::Ok => {
                            Err(Error::protocol("The server did not take the message").into())
                        }
                        _ => Err(refused(&answer, During::Command)),
                    }));
                }
                _ => {}
            }
        }
    }
}

/// Where a message ended up: `APPENDUID 38505 3955`.
pub(crate) fn appended(done: &Done) -> Option<(u32, u32)> {
    if done.code != "APPENDUID" {
        return None;
    }
    let mut words = done.args.split(|b| *b == b' ').filter(|w| !w.is_empty());
    let uidvalidity = crate::wire::cursor::parse_u32(words.next()?)?;
    let uid = crate::wire::cursor::parse_u32(words.next()?)?;
    (uidvalidity > 0 && uid > 0).then_some((uidvalidity, uid))
}
