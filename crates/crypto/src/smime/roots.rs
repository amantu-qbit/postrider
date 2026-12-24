//! Whether an authority vouches for a certificate.

use pr_types::Timestamp;
use rustls_pki_types::{CertificateDer, TrustAnchor, UnixTime};
use std::time::Duration;
use webpki::{
    EndEntityCert, Error, ExtendedKeyUsageValidator, KeyPurposeId, KeyPurposeIdIter, VerifiedPath,
};

/// The authorities the user trusts, usually those of the operating system.
#[derive(Clone, Default)]
pub struct Roots(Vec<TrustAnchor<'static>>);

impl Roots {
    /// `certificates` are in DER. Those that make no sense are left out: the list of a system
    /// often has a few, and they must not make the others useless.
    pub fn new<T: AsRef<[u8]>>(certificates: impl IntoIterator<Item = T>) -> Self {
        let anchors = certificates.into_iter().filter_map(|der| {
            let der = CertificateDer::from(der.as_ref());
            webpki::anchor_from_trusted_cert(&der)
                .ok()
                .map(|anchor| anchor.to_owned())
        });
        Self(anchors.collect())
    }

    /// How many of the certificates could be used.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there is nobody who could vouch for a certificate.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for Roots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Roots({})", self.0.len())
    }
}

/// Why no trusted authority vouches for a certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Doubt {
    /// It was issued by nobody we know. Anyone can make such a certificate.
    Stranger,
    /// There is an authority, but something is wrong.
    Because(&'static str),
}

/// Certificates that say what they are for have to allow mail, and so do those above them.
struct Mail;

impl ExtendedKeyUsageValidator for Mail {
    fn validate(&self, usages: KeyPurposeIdIter<'_, '_>) -> Result<(), Error> {
        // id-kp-emailProtection and anyExtendedKeyUsage
        const MAIL: KeyPurposeId<'static> = KeyPurposeId::new(&[0x2b, 6, 1, 5, 5, 7, 3, 4]);
        const ANY: KeyPurposeId<'static> = KeyPurposeId::new(&[0x55, 0x1d, 0x25, 0]);
        let mut restricted = false;
        for usage in usages {
            let usage = usage?;
            if usage == MAIL || usage == ANY {
                return Ok(());
            }
            restricted = true;
        }
        if restricted {
            Err(Error::CertDistrusted)
        } else {
            Ok(())
        }
    }
}

/// Looks for a chain from `leaf` through `others` to one of the roots that was valid at the given
/// time. `elsewhere` tells that an address is not in the usual place.
pub(super) fn vouched(
    leaf: &[u8],
    others: &[&[u8]],
    roots: &Roots,
    at: Timestamp,
    elsewhere: bool,
) -> Result<(), Doubt> {
    let time = UnixTime::since_unix_epoch(Duration::from_secs(at.max(0).unsigned_abs()));
    let leaf = CertificateDer::from(leaf);
    let others: Vec<_> = others
        .iter()
        .map(|der| CertificateDer::from(*der))
        .collect();
    let leaf = EndEntityCert::try_from(&leaf)
        .map_err(|_| Doubt::Because("The certificate does not follow the rules."))?;
    // Restrictions to certain addresses are only compared with addresses in the usual place, so
    // an authority under such restrictions could get around them.
    let unrestricted = |path: &VerifiedPath<'_>| {
        let restricted = path.anchor().name_constraints.is_some()
            || path
                .intermediate_certificates()
                .any(|c| has_name_constraints(&c.der()));
        if restricted {
            Err(Error::NameConstraintViolation)
        } else {
            Ok(())
        }
    };
    let result = leaf.verify_for_usage(
        webpki::ALL_VERIFICATION_ALGS,
        &roots.0,
        &others,
        time,
        Mail,
        None,
        if elsewhere { Some(&unrestricted) } else { None },
    );
    match result {
        Ok(_) => Ok(()),
        Err(Error::UnknownIssuer | Error::CaUsedAsEndEntity) => Err(Doubt::Stranger),
        Err(e) => Err(Doubt::Because(match e {
            Error::CertExpired { .. } => "The certificate of the authority had expired.",
            Error::CertNotValidYet { .. } => "The certificate of the authority was not valid yet.",
            Error::CertDistrusted => "The authority may not issue certificates for mail.",
            Error::NameConstraintViolation => {
                "The authority may only issue certificates for certain names, and Postrider cannot tell whether this is one."
            }
            Error::UnsupportedCriticalExtension => {
                "The certificate has conditions that Postrider does not understand."
            }
            Error::UnsupportedSignatureAlgorithmContext(_)
            | Error::UnsupportedSignatureAlgorithmForPublicKeyContext(_) => {
                "The authority signed the certificate with an outdated or unknown method."
            }
            // Forged, or the authority has another key under the same name.
            Error::InvalidSignatureForPublicKey => {
                "The certificate names a trusted authority, but was not signed by it."
            }
            _ => "The certificate does not follow the rules.",
        })),
    }
}

/// Errs on the side of caution.
fn has_name_constraints(der: &[u8]) -> bool {
    // The object identifier 2.5.29.30, which cannot appear by accident in a meaningful place.
    const NAME_CONSTRAINTS: [u8; 5] = [6, 3, 0x55, 0x1d, 0x1e];
    der.windows(NAME_CONSTRAINTS.len())
        .any(|w| w == NAME_CONSTRAINTS)
}
