//! Reading single messages.

use crate::{
    body::Body, download::MAX_CONTENT, identity::header_len, section::Section, session::Session,
};
use pr_types::{
    ContentRequest, EncodedPart, Error, PartRole, RemoteContent, RemotePart, Result,
    transfer::TransferDecoder,
};
use tokio::io::{AsyncWrite, AsyncWriteExt};

/// A signed or encrypted message that is opened before it has been stored has to fit into memory.
const MAX_WHOLE: usize = 32 * 1024 * 1024;
/// POP3 counts in lines. Real ones are shorter, and longer ones do no harm.
const LINE: u64 = 40;
const MAX_LINES: u64 = 50_000;
/// When everything of interest has been read, this much more is read to keep the connection.
const WORTH_READING: u64 = 1024 * 1024;

/// A destination that somebody waits for.
type Out<'a> = &'a mut (dyn AsyncWrite + Send + Unpin);

/// Waits for what has been asked for. The inner error is a refusal.
async fn begin(session: &mut Session) -> Result<Result<Body>> {
    session.conn.flush().await?;
    let answer = session.answer().await?;
    Ok(answer.map(|_| Body::new()).map_err(|r| r.command()))
}

/// Passes on a whole message. Returns its size.
pub(crate) async fn raw(session: &mut Session, number: u32, out: Out<'_>) -> Result<u64> {
    session.ask_message(number);
    let mut body = begin(session).await??;
    let mut total: u64 = 0;
    let mut piece = Vec::new();
    while !body.has_ended() {
        piece.clear();
        body.read(&mut session.conn, &mut piece).await?;
        total = total.saturating_add(piece.len() as u64);
        out.write_all(&piece).await.map_err(not_written)?;
    }
    out.flush().await.map_err(not_written)?;
    Ok(total)
}

/// Passes on one part of a message, decoded. Returns its size.
pub(crate) async fn part(
    session: &mut Session,
    number: u32,
    part: &RemotePart,
    out: Out<'_>,
) -> Result<u64> {
    let mut section =
        Section::new(&part.id).ok_or_else(|| Error::invalid("There is no part with this name"))?;
    let size = size(session, number).await?;
    session.ask_message(number);
    let mut body = begin(session).await??;
    let mut decoder = TransferDecoder::new(part.encoding);
    let mut total: u64 = 0;
    let mut read: u64 = 0;
    let (mut piece, mut encoded, mut decoded) = (Vec::new(), Vec::new(), Vec::new());
    while !body.has_ended() {
        piece.clear();
        body.read(&mut session.conn, &mut piece).await?;
        read = read.saturating_add(piece.len() as u64);
        if section.is_done() {
            if size.saturating_sub(read) > WORTH_READING {
                session.is_lost = true;
                break;
            }
            continue;
        }
        encoded.clear();
        section.push(&piece, &mut encoded);
        decoded.clear();
        decoder.push(&encoded, &mut decoded);
        total = total.saturating_add(decoded.len() as u64);
        out.write_all(&decoded).await.map_err(not_written)?;
    }
    encoded.clear();
    section.finish(&mut encoded);
    if !section.was_found() {
        return Err(Error::not_found("The message has no such part"));
    }
    decoded.clear();
    decoder.push(&encoded, &mut decoded);
    decoder.finish(&mut decoded);
    total = total.saturating_add(decoded.len() as u64);
    out.write_all(&decoded).await.map_err(not_written)?;
    out.flush().await.map_err(not_written)?;
    Ok(total)
}

/// What can be read of a message right away: all of it if it is small, and otherwise its text,
/// which is almost always at the beginning.
///
/// The inner error is about this message, and the outer one about the connection.
pub(crate) async fn content(
    session: &mut Session,
    number: u32,
    request: &ContentRequest,
) -> Result<Result<RemoteContent>> {
    let size = size(session, number).await?;
    let limit = if request.want_raw {
        MAX_WHOLE
    } else {
        MAX_CONTENT
    };
    if size <= limit as u64 {
        session.ask_message(number);
        if let Err(refusal) = begin(session).await? {
            return Ok(Err(refusal));
        }
        let expected = u32::try_from(size).unwrap_or(u32::MAX);
        let (raw, is_complete) = session.message(expected, limit).await?;
        return Ok(match is_complete {
            true => Ok(RemoteContent::Raw(raw.into())),
            false => Err(Error::protocol(
                "The message is longer than the server says",
            )),
        });
    }
    if request.want_raw {
        return Ok(Err(Error::quota(
            "The message is too large to be opened before it has been stored",
        )));
    }
    if !session.has_top() {
        return Ok(Err(Error::unsupported(
            "The server cannot send the beginning of a message",
        )));
    }
    let lines = (request.max_part_bytes / LINE).saturating_mul(2);
    let lines = lines.clamp(100, MAX_LINES);
    session.queue(format_args!("TOP {number} {lines}"));
    if let Err(refusal) = begin(session).await? {
        return Ok(Err(refusal));
    }
    let (raw, _) = session.message(0, MAX_WHOLE).await?;
    let texts = texts(&raw, request.max_part_bytes);
    Ok(Ok(RemoteContent::Encoded(texts)))
}

/// The texts in the beginning of a message.
fn texts(raw: &[u8], max_part_bytes: u64) -> Vec<EncodedPart> {
    let max = usize::try_from(max_part_bytes).unwrap_or(usize::MAX);
    let end = raw.as_ptr_range().end;
    let parts = pr_mime::parse_message(raw).parts.into_iter();
    parts
        .filter(|p| matches!(p.role, PartRole::Body | PartRole::Calendar))
        .filter_map(|part| {
            let section = pr_mime::part_raw(raw, &part.id)?;
            let body = section.get(header_len(section)..)?;
            // The message goes on after this, and perhaps the part does, too.
            let is_cut = body.as_ptr_range().end == end;
            let data = body.get(..max).unwrap_or(body);
            Some(EncodedPart {
                truncated: is_cut || data.len() < body.len(),
                data: data.to_vec().into(),
                part,
            })
        })
        .collect()
}

/// What the server says. 0 if it does not.
async fn size(session: &mut Session, number: u32) -> Result<u64> {
    let answer = session.command(&format!("LIST {number}")).await?;
    let answer = answer.unwrap_or_default();
    let size = answer.split_ascii_whitespace().nth(1);
    Ok(size.and_then(|s| s.parse().ok()).unwrap_or(0))
}

/// The destination is a file, so this is not a problem of the network.
fn not_written(e: std::io::Error) -> Error {
    Error::storage(format!("The message could not be stored: {}", e.kind()))
}
