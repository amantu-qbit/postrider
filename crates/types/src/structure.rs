//! Decides which MIME parts are the message and which are attachments.
//!
//! IMAP describes the tree in BODYSTRUCTURE, `pr-mime` finds it by parsing. Both feed the same
//! function, so a message looks the same whichever way it arrived. The algorithm is the one from
//! RFC 8621 section 4.1.4, which is what JMAP servers apply too.
//!
//! Encryption counts only as the outermost layer. An encrypted part deeper down is listed as an
//! attachment and never decrypted in place: hiding somebody else's encrypted mail in a harmless one
//! is a known way to have it decrypted and quoted back.

use crate::{PartRole, RemotePart, TransferEncoding};

/// A node of the MIME tree. Multiparts have children, leaves do not.
#[derive(Debug, Clone, Default)]
pub struct PartNode {
    /// Lower-case `type/subtype`.
    pub mime: String,
    pub charset: Option<String>,
    pub encoding: TransferEncoding,
    pub name: Option<String>,
    /// Encoded size in bytes.
    pub size: u64,
    pub content_id: Option<String>,
    /// Lower-case disposition type, without parameters.
    pub disposition: Option<String>,
    /// The `method` parameter of `text/calendar`.
    pub calendar_method: Option<String>,
    pub children: Vec<PartNode>,
}

/// Deeper nesting than this is not mail, it is an attack.
const MAX_DEPTH: usize = 32;
/// Upper bound on parts we keep track of.
const MAX_PARTS: usize = 1000;
/// What a signature is in `multipart/signed`.
const SIGNATURES: &[&str] = &[
    "application/pgp-signature",
    "application/pkcs7-signature",
    "application/x-pkcs7-signature",
];

impl PartNode {
    fn is_multipart(&self) -> bool {
        self.mime.starts_with("multipart/")
    }
    fn subtype(&self) -> &str {
        self.mime.split_once('/').map_or("", |(_, s)| s)
    }
}

/// Flatten the tree into leaf parts in document order, each with its IMAP section number and role.
/// `RemotePart::in_text` and `in_html` say in which rendering of the message a part appears.
pub fn classify(root: &PartNode) -> Vec<RemotePart> {
    let mut c = Classifier { parts: Vec::new() };
    let mut text = Vec::new();
    let mut html = Vec::new();
    let (nodes, multipart) = if root.is_multipart() {
        (root.children.as_slice(), root.subtype())
    } else {
        (std::slice::from_ref(root), "mixed")
    };
    if !root.is_multipart() && is_smime(&root.mime) {
        c.add(root, "1", PartRole::Plumbing);
        return c.parts;
    }
    c.walk(
        nodes,
        multipart,
        "",
        false,
        Some(&mut html),
        Some(&mut text),
        0,
    );
    for i in text {
        c.parts[i].in_text = true;
    }
    for i in html {
        c.parts[i].in_html = true;
    }
    c.parts
}

/// Indexes of the parts of one rendering. `None` where a branch of an alternative has turned out
/// to belong to the other rendering; that only concerns the branch, not its parents.
type View<'a> = Option<&'a mut Vec<usize>>;

struct Classifier {
    parts: Vec<RemotePart>,
}

/// Encrypted or signed content in one piece, as S/MIME does it.
fn is_smime(mime: &str) -> bool {
    matches!(mime, "application/pkcs7-mime" | "application/x-pkcs7-mime")
}

fn is_media(mime: &str) -> bool {
    mime.starts_with("image/") || mime.starts_with("audio/") || mime.starts_with("video/")
}

impl Classifier {
    fn add(&mut self, n: &PartNode, id: &str, role: PartRole) -> usize {
        // Base64 expands by 4/3 plus line breaks, so this is close enough to show to the user.
        let size = match n.encoding {
            TransferEncoding::Base64 => n.size / 78 * 57 + (n.size % 78) * 3 / 4,
            _ => n.size,
        };
        self.parts.push(RemotePart {
            id: id.to_owned(),
            mime: n.mime.clone(),
            charset: n.charset.clone(),
            encoding: n.encoding,
            name: n.name.clone(),
            size,
            content_id: n.content_id.clone(),
            role,
            in_text: false,
            in_html: false,
        });
        self.parts.len() - 1
    }

    #[allow(clippy::too_many_arguments)]
    fn walk(
        &mut self,
        nodes: &[PartNode],
        multipart: &str,
        prefix: &str,
        in_alternative: bool,
        mut html: View<'_>,
        mut text: View<'_>,
        depth: usize,
    ) {
        let text_before = text.as_ref().map(|t| t.len());
        let html_before = html.as_ref().map(|h| h.len());

        for (i, n) in nodes.iter().enumerate() {
            if self.parts.len() >= MAX_PARTS {
                return;
            }
            let id = if prefix.is_empty() {
                format!("{}", i + 1)
            } else {
                format!("{prefix}.{}", i + 1)
            };

            if n.is_multipart() {
                if depth < MAX_DEPTH {
                    let sub = n.subtype();
                    let alt = in_alternative || sub == "alternative";
                    self.walk(
                        &n.children,
                        sub,
                        &id,
                        alt,
                        html.as_deref_mut(),
                        text.as_deref_mut(),
                        depth + 1,
                    );
                }
                continue;
            }
            if is_plumbing(nodes, i, multipart, depth) {
                self.add(n, &id, PartRole::Plumbing);
                continue;
            }
            if n.mime == "text/calendar"
                && n.calendar_method.is_some()
                && n.disposition.as_deref() != Some("attachment")
            {
                self.add(n, &id, PartRole::Calendar);
                continue;
            }

            let media = is_media(&n.mime);
            let displayable = n.mime == "text/plain" || n.mime == "text/html" || media;
            let is_body = n.disposition.as_deref() != Some("attachment")
                && displayable
                && (i == 0 || (multipart != "related" && (media || n.name.is_none())));

            if !is_body {
                // Pictures that belong to the HTML part next to them are not attachments.
                let inline = multipart == "related"
                    && n.content_id.is_some()
                    && n.disposition.as_deref() != Some("attachment");
                self.add(
                    n,
                    &id,
                    if inline {
                        PartRole::Inline
                    } else {
                        PartRole::Attachment
                    },
                );
                continue;
            }

            if multipart == "alternative" {
                match n.mime.as_str() {
                    "text/plain" => {
                        let p = self.add(n, &id, PartRole::Body);
                        if let Some(t) = text.as_deref_mut() {
                            t.push(p)
                        }
                    }
                    "text/html" => {
                        let p = self.add(n, &id, PartRole::Body);
                        if let Some(h) = html.as_deref_mut() {
                            h.push(p)
                        }
                    }
                    _ => {
                        self.add(n, &id, PartRole::Attachment);
                    }
                }
                continue;
            }
            if in_alternative {
                if n.mime == "text/plain" {
                    html = None;
                }
                if n.mime == "text/html" {
                    text = None;
                }
            }
            // Media shown in the flow of the message is still something the user may want to save,
            // so it is listed as an attachment as well as displayed.
            let p = self.add(
                n,
                &id,
                if media {
                    PartRole::Attachment
                } else {
                    PartRole::Body
                },
            );
            if let Some(t) = text.as_deref_mut() {
                t.push(p)
            }
            if let Some(h) = html.as_deref_mut() {
                h.push(p)
            }
        }

        // An alternative with only one of the two kinds serves both renderings.
        if multipart == "alternative"
            && let (Some(t), Some(h), Some(tb), Some(hb)) = (text, html, text_before, html_before)
        {
            if t.len() == tb && h.len() != hb {
                t.extend_from_slice(&h[hb..]);
            } else if h.len() == hb && t.len() != tb {
                h.extend_from_slice(&t[tb..]);
            }
        }
    }
}

/// Whether a part is only there for programs. That depends on what it is and not on its place alone: anybody can
/// write a contract where the signature belongs, and other programs show it.
fn is_plumbing(nodes: &[PartNode], index: usize, multipart: &str, depth: usize) -> bool {
    let is = |i: usize, types: &[&str]| {
        nodes
            .get(i)
            .is_some_and(|n| types.contains(&n.mime.as_str()))
    };
    match multipart {
        // The data can only be read together with what is in front of it. Further down it is a file: somebody else's
        // encrypted message is not decrypted in place.
        "encrypted" => {
            let is_control = |i| is(i, &["application/pgp-encrypted"]);
            is_control(index)
                || depth == 0 && index == 1 && is_control(0) && is(1, &["application/octet-stream"])
        }
        // Whatever comes after the signature has been added by somebody. It is shown, because hiding it would hide it
        // from the reader but not from other programs, and it is not covered by the signature.
        "signed" => index <= 1 && is(index, SIGNATURES),
        "alternative" => is(index, &["text/x-amp-html", "text/watch-html"]),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(mime: &str) -> PartNode {
        PartNode {
            mime: mime.into(),
            size: 100,
            ..Default::default()
        }
    }
    fn multi(sub: &str, children: Vec<PartNode>) -> PartNode {
        PartNode {
            mime: format!("multipart/{sub}"),
            children,
            ..Default::default()
        }
    }
    fn named(mime: &str, name: &str) -> PartNode {
        PartNode {
            name: Some(name.into()),
            ..leaf(mime)
        }
    }
    /// `id role` plus `t`/`h` for the renderings it appears in.
    fn show(root: &PartNode) -> Vec<String> {
        classify(root)
            .iter()
            .map(|p| {
                let r = match p.role {
                    PartRole::Body => "body",
                    PartRole::Inline => "inline",
                    PartRole::Attachment => "attachment",
                    PartRole::Calendar => "calendar",
                    PartRole::Plumbing => "plumbing",
                };
                let v = format!(
                    "{}{}",
                    if p.in_text { "t" } else { "" },
                    if p.in_html { "h" } else { "" }
                );
                format!("{} {r} {v}", p.id).trim_end().to_owned()
            })
            .collect()
    }

    #[test]
    fn single_part_serves_both_renderings() {
        assert_eq!(show(&leaf("text/plain")), ["1 body th"]);
        assert_eq!(show(&leaf("text/html")), ["1 body th"]);
        assert_eq!(show(&leaf("application/pdf")), ["1 attachment"]);
    }

    /// The worked example from RFC 8621 section 4.1.4.
    #[test]
    fn rfc8621_example() {
        let a = leaf("text/plain");
        let b = leaf("text/plain");
        let c = PartNode {
            disposition: Some("inline".into()),
            ..leaf("image/jpeg")
        };
        let d = leaf("text/plain");
        let e = leaf("text/html");
        let f = PartNode {
            content_id: Some("f".into()),
            ..leaf("image/jpeg")
        };
        let g = PartNode {
            disposition: Some("attachment".into()),
            ..leaf("image/jpeg")
        };
        let h = leaf("application/x-excel");
        let j = leaf("message/rfc822");
        let k = leaf("text/plain");
        let root = multi(
            "mixed",
            vec![
                a,
                multi(
                    "mixed",
                    vec![
                        multi(
                            "alternative",
                            vec![multi("mixed", vec![b, c, d]), multi("related", vec![e, f])],
                        ),
                        g,
                        h,
                        j,
                    ],
                ),
                k,
            ],
        );
        // textBody: A B C D K; htmlBody: A E K; attachments: C F G H J
        assert_eq!(
            show(&root),
            [
                "1 body th",
                "2.1.1.1 body t",
                "2.1.1.2 attachment t",
                "2.1.1.3 body t",
                "2.1.2.1 body h",
                "2.1.2.2 inline",
                "2.2 attachment",
                "2.3 attachment",
                "2.4 attachment",
                "3 body th",
            ]
        );
    }

    #[test]
    fn mailing_list_footer_is_part_of_the_message() {
        let root = multi(
            "mixed",
            vec![
                multi("alternative", vec![leaf("text/plain"), leaf("text/html")]),
                leaf("text/plain"),
            ],
        );
        assert_eq!(show(&root), ["1.1 body t", "1.2 body h", "2 body th"]);
    }

    #[test]
    fn named_text_is_an_attachment_unless_first() {
        let root = multi(
            "mixed",
            vec![
                named("text/plain", "a.txt"),
                named("text/plain", "notes.txt"),
            ],
        );
        assert_eq!(show(&root), ["1 body th", "2 attachment"]);
    }

    #[test]
    fn invitation_is_not_listed_as_attachment() {
        let cal = PartNode {
            calendar_method: Some("REQUEST".into()),
            ..leaf("text/calendar")
        };
        let root = multi(
            "mixed",
            vec![
                multi(
                    "alternative",
                    vec![leaf("text/plain"), leaf("text/html"), cal],
                ),
                named("application/ics", "invite.ics"),
            ],
        );
        assert_eq!(
            show(&root),
            ["1.1 body t", "1.2 body h", "1.3 calendar", "2 attachment"]
        );
    }

    #[test]
    fn signatures_and_encrypted_payloads_are_plumbing() {
        let signed = multi(
            "signed",
            vec![
                leaf("text/plain"),
                named("application/pgp-signature", "signature.asc"),
            ],
        );
        assert_eq!(show(&signed), ["1 body th", "2 plumbing"]);
        let mut more = signed.clone();
        more.children.push(leaf("text/plain"));
        more.children.push(named("application/pdf", "a.pdf"));
        assert_eq!(
            show(&more),
            ["1 body th", "2 plumbing", "3 body th", "4 attachment"]
        );
        let enc = multi(
            "encrypted",
            vec![
                leaf("application/pgp-encrypted"),
                named("application/octet-stream", "encrypted.asc"),
            ],
        );
        assert_eq!(show(&enc), ["1 plumbing", "2 plumbing"]);
        assert_eq!(
            show(&named("application/pkcs7-mime", "smime.p7m")),
            ["1 plumbing"]
        );
    }

    #[test]
    fn nothing_hides_where_a_signature_or_the_data_belongs() {
        let contract = || named("application/pdf", "contract.pdf");
        let cases: &[(&str, Vec<PartNode>, &[&str])] = &[
            (
                "signed",
                vec![leaf("text/plain"), contract()],
                &["1 body th", "2 attachment"],
            ),
            (
                "signed",
                vec![leaf("text/plain"), leaf("text/html")],
                &["1 body th", "2 body th"],
            ),
            (
                "signed",
                vec![leaf("application/pgp-signature"), leaf("text/plain")],
                &["1 plumbing", "2 body th"],
            ),
            (
                "signed",
                vec![leaf("text/plain"), leaf("application/x-pkcs7-signature")],
                &["1 body th", "2 plumbing"],
            ),
            (
                "signed",
                vec![
                    leaf("text/plain"),
                    leaf("application/pkcs7-signature"),
                    named("application/pgp-signature", "a.pdf"),
                ],
                &["1 body th", "2 plumbing", "3 attachment"],
            ),
            (
                "encrypted",
                vec![leaf("text/plain"), contract()],
                &["1 body th", "2 attachment"],
            ),
            (
                "encrypted",
                vec![leaf("application/pgp-encrypted"), contract()],
                &["1 plumbing", "2 attachment"],
            ),
            (
                "encrypted",
                vec![
                    leaf("application/pgp-encrypted"),
                    leaf("application/octet-stream"),
                    leaf("text/plain"),
                ],
                &["1 plumbing", "2 plumbing", "3 body th"],
            ),
            (
                "encrypted",
                vec![
                    leaf("application/octet-stream"),
                    leaf("application/octet-stream"),
                ],
                &["1 attachment", "2 attachment"],
            ),
        ];
        for (subtype, children, expected) in cases {
            assert_eq!(show(&multi(subtype, children.clone())), *expected);
        }
    }

    #[test]
    fn encrypted_parts_further_down_are_only_attachments() {
        let enc = multi(
            "encrypted",
            vec![
                leaf("application/pgp-encrypted"),
                named("application/octet-stream", "encrypted.asc"),
            ],
        );
        let root = multi(
            "mixed",
            vec![
                leaf("text/plain"),
                enc,
                named("application/pkcs7-mime", "smime.p7m"),
            ],
        );
        assert_eq!(
            show(&root),
            [
                "1 body th",
                "2.1 plumbing",
                "2.2 attachment",
                "3 attachment"
            ]
        );
    }

    #[test]
    fn hostile_nesting_is_bounded() {
        let mut n = leaf("text/plain");
        for _ in 0..10_000 {
            n = multi("mixed", vec![n]);
        }
        assert!(classify(&n).is_empty());
        // Unlink iteratively: the default recursive drop would overflow the stack.
        while let Some(c) = n.children.pop() {
            n = c;
        }
        let wide = multi(
            "mixed",
            (0..5000).map(|_| leaf("application/pdf")).collect(),
        );
        assert_eq!(classify(&wide).len(), MAX_PARTS);
    }
}
