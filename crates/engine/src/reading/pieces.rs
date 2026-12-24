//! A text with PGP blocks in it, taken apart.

use bytes::Bytes;
use pr_crypto::pgp::Segment;
use pr_types::api::{Security, SignatureState};
use pr_types::{PartRole, RemotePart, TransferEncoding};

/// Longest text that comes from inline PGP. Pages of it are shown, a whole archive is not.
const MAX_TEXT: usize = 2 << 20;

/// A piece of a text that contains inline PGP.
pub(crate) enum Piece {
    /// Outside of every block. Anybody on the way can have added it.
    Loose(String),
    Protected {
        text: String,
        security: Security,
    },
    /// Only its key opens it. One of the attachments is this block, for a program that can do something
    /// with it.
    Closed,
}

/// A block that was left closed, as a file.
pub(super) fn block(id: &str, data: &Bytes) -> RemotePart {
    RemotePart {
        id: id.to_owned(),
        mime: "application/pgp-encrypted".to_owned(),
        charset: None,
        encoding: TransferEncoding::Identity,
        name: Some("encrypted.asc".to_owned()),
        size: data.len() as u64,
        content_id: None,
        role: PartRole::Attachment,
        in_text: false,
        in_html: false,
    }
}

pub(super) struct Layout {
    pub pieces: Vec<Piece>,
    pub closed: Vec<(String, Bytes)>,
    pub truncated: bool,
}

/// Everything the message says as text, in its order, with the pieces in place of the part they
/// came from. `several`: more than one person claims to have written the message.
pub(super) fn lay_out(
    raw: &[u8],
    parts: &[RemotePart],
    pgp: &str,
    segments: Vec<Segment>,
    several: bool,
) -> Layout {
    let mut out = Layout {
        pieces: Vec::new(),
        closed: Vec::new(),
        truncated: false,
    };
    let mut room = MAX_TEXT;
    let mut segments = Some(segments);
    for part in parts.iter().filter(|p| p.in_text) {
        if part.id != pgp {
            let data = pr_mime::part_bytes(raw, &part.id).unwrap_or_default();
            // The bytes are decoded already, the characters are not.
            let plain = RemotePart {
                encoding: TransferEncoding::Identity,
                ..part.clone()
            };
            let text = match part.mime.as_str() {
                "text/plain" => pr_mime::decode_text(&plain, &data),
                "text/html" => pr_mime::html_to_text(&pr_mime::decode_text(&plain, &data)),
                _ => continue,
            };
            out.push(text, None, &mut room);
            continue;
        }
        for segment in segments.take().unwrap_or_default() {
            let read = |data: &[u8], charset: Option<String>| {
                let part = RemotePart {
                    charset,
                    encoding: TransferEncoding::Identity,
                    ..part.clone()
                };
                pr_mime::decode_text(&part, data)
            };
            match segment {
                Segment::Loose(data) => {
                    out.push(read(&data, part.charset.clone()), None, &mut room)
                }
                Segment::Protected {
                    data,
                    charset,
                    verdict,
                } => {
                    let mut security = verdict.security;
                    security.signed_at = security.signed_at.or(verdict.signed_at);
                    if several
                        && matches!(
                            security.signature,
                            SignatureState::Trusted | SignatureState::Valid
                        )
                    {
                        security.signature = SignatureState::Mismatch;
                    }
                    // Signed text is in the character set of the message it is a part of.
                    let charset = charset.or_else(|| {
                        if security.encrypted {
                            Some("utf-8".to_owned())
                        } else {
                            part.charset.clone()
                        }
                    });
                    out.push(read(&data, charset), Some(security), &mut room);
                }
                Segment::Closed(data) => {
                    // Not a name that a part of any server has.
                    let id = format!("pgp-{}", out.closed.len() + 1);
                    out.closed.push((id, data.into()));
                    out.pieces.push(Piece::Closed);
                }
            }
        }
    }
    out
}

impl Layout {
    fn push(&mut self, mut text: String, security: Option<Security>, room: &mut usize) {
        if text.len() > *room {
            text.truncate(text.floor_char_boundary(*room));
            self.truncated = true;
        }
        *room -= text.len();
        match security {
            Some(security) => self.pieces.push(Piece::Protected { text, security }),
            None if text.trim().is_empty() => {}
            None => self.pieces.push(Piece::Loose(text)),
        }
    }
}
