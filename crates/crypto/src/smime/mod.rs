//! S/MIME for mail (RFC 8551): certificates, `multipart/signed` and `application/pkcs7-mime`.
//!
//! Certificates are read with `x509-cert`, chains to an authority are checked by `webpki`, and the
//! algorithms come from RustCrypto. The message format is read here, because real messages use
//! encodings that the `cms` crate refuses, and one odd certificate must not make a message
//! unreadable.

mod asn1;
mod cert;
mod cipher;
mod encrypted;
mod keys;
mod pkcs12;
mod roots;
mod signed;

pub use cert::{Certificate, OwnCertificate};
pub use encrypted::{Encrypted, Recipients, encrypt, open};
pub use pkcs12::{Import, import};
pub use roots::Roots;
pub use signed::{Checked, Detached, sign_detached, sign_opaque, verify_detached};

use crate::{Hidden, Verdict};
use pr_types::Timestamp;
use pr_types::api::KeyTrust;

/// What is needed to read a message.
#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    /// All certificates of the user, former ones included: old messages are encrypted to them.
    /// Signatures made by them count as trusted.
    pub own: &'a [OwnCertificate],
    /// The certificates stored for the address of the sender, and how far the user trusts each.
    pub known: &'a [(Certificate, KeyTrust)],
    /// The authorities that can vouch for a certificate the user has not decided about.
    pub roots: &'a Roots,
    /// Address of the sender. A genuine signature with the certificate of someone else is a
    /// mismatch. `None` only where there is no sender, such as for files.
    pub from: Option<&'a str>,
    /// The present. Certificates and signatures have dates that are compared with it.
    pub now: Timestamp,
}

/// The content of an `application/pkcs7-mime` message.
#[derive(Clone, PartialEq)]
pub struct Opened {
    /// A MIME entity.
    pub data: Vec<u8>,
    /// What is known about this layer. If the content is signed on its own, see
    /// [`Verdict::with_content`].
    pub verdict: Verdict,
    /// See [`Checked::certificate`]. Only for signed messages.
    pub certificate: Option<Certificate>,
}

impl std::fmt::Debug for Opened {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Opened")
            .field("data", &Hidden(&self.data))
            .field("verdict", &self.verdict)
            .field("certificate", &self.certificate)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::asn1::{OCTET_STRING, Reader, element};
    use super::cert::Facts;
    use super::*;
    use pr_types::api::SignatureState;

    /// The same content in the loosest encoding there is: no lengths given in advance, strings in
    /// small pieces.
    fn loosen(der: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut reader = Reader::new(der);
        while !reader.is_empty() {
            let part = reader.next().unwrap();
            let open = |tag: u8, content: Vec<u8>| [&[tag, 0x80], &content[..], &[0, 0]].concat();
            let pieces = || {
                part.content
                    .chunks(7)
                    .flat_map(|piece| element(OCTET_STRING, &[piece]))
                    .collect()
            };
            // Certificates are signed as they are.
            if Facts::read(part.raw).is_some() {
                out.extend_from_slice(part.raw);
            } else if part.tag & 0x20 != 0 {
                out.extend(open(part.tag, loosen(part.content)));
            } else if part.tag == OCTET_STRING && part.content.len() > 40 {
                // Short ones are parameters, which nobody cuts up. Those in PKCS #12 files contain
                // more of the same.
                let inner = Reader::new(part.content)
                    .take(asn1::SEQUENCE)
                    .is_ok_and(|e| e.raw.len() == part.content.len());
                if inner {
                    let content = loosen(part.content);
                    let pieces = content
                        .chunks(7)
                        .flat_map(|piece| element(OCTET_STRING, &[piece]))
                        .collect();
                    out.extend(open(0x24, pieces));
                } else {
                    out.extend(open(0x24, pieces()));
                }
            } else if part.tag == 0x80 {
                out.extend(open(0xa0, pieces()));
            } else {
                out.extend_from_slice(part.raw);
            }
        }
        out
    }

    #[test]
    fn loose_encodings() {
        let own = import(include_bytes!("../../tests/fixtures/smime.pem"), None)
            .unwrap()
            .own;
        let roots = Roots::default();
        let ctx = Context {
            own: &own,
            known: &[],
            roots: &roots,
            from: Some("ada@example.org"),
            now: 1_796_083_200,
        };
        let text = b"Content-Type: text/plain\r\n\r\nHello, world. Hello, world.\r\n";
        let (ada, bob) = (own[0].certificate(), own[1].certificate());

        let signed = loosen(&sign_opaque(text, &own[0], ctx.now).unwrap());
        assert_eq!(signed[..2], [0x30, 0x80]);
        let opened = open(&signed, &ctx).unwrap();
        assert_eq!(
            (&opened.data[..], opened.verdict.security.signature),
            (&text[..], SignatureState::Trusted)
        );
        let detached = loosen(&sign_detached(text, &own[0], ctx.now).unwrap().der);
        assert_eq!(
            verify_detached(text, &detached, &ctx)
                .verdict
                .security
                .signature,
            SignatureState::Trusted
        );
        for others in [&[][..], &[ada]] {
            let message = loosen(
                &encrypt(text, &Recipients { own: bob, others }, ctx.now)
                    .unwrap()
                    .der,
            );
            assert_eq!(open(&message, &ctx).unwrap().data, text);
        }
    }

    /// Apple writes PKCS #12 files like this.
    #[test]
    fn loose_files() {
        let password = "secret".into();
        let own = import(include_bytes!("../../tests/fixtures/smime.pem"), None)
            .unwrap()
            .own;
        let old = import(
            include_bytes!("../../tests/fixtures/smime-old.p12"),
            Some(&password),
        )
        .unwrap();
        assert_eq!(old.own[0].certificate(), own[0].certificate());
        // Without a checksum, which would no longer fit.
        let file = own[0].to_pkcs12(&password).unwrap();
        let mut fields = Reader::new(&file).sequence().unwrap();
        let (version, content) = (fields.next().unwrap().raw, fields.next().unwrap().raw);
        let file = loosen(&asn1::sequence(&[version, content]));
        assert_eq!(
            import(&file, Some(&password)).unwrap().own[0].certificate(),
            own[0].certificate()
        );
    }
}
