//! Signatures on secp256k1, the curve of Bitcoin.
//!
//! An ECDSA signature `(r, s)` has a twin `(r, -s)` that is as good. For this curve the library only takes the one
//! with the smaller number, as Bitcoin prescribes, while GnuPG writes whichever comes out. So half of the signatures,
//! and half of the keys, would look forged.

use k256::ecdsa;
use pgp::packet::Signature;
use pgp::types::{EcdsaPublicParams, KeyDetails, Mpi, PublicParams, SignatureBytes};
use std::borrow::Cow;

/// A signature by `key` in the form that the library takes.
pub(super) fn fitting<'a>(
    signature: &'a SignatureBytes,
    key: &(impl KeyDetails + ?Sized),
) -> Cow<'a, SignatureBytes> {
    let is_ours = matches!(
        key.public_params(),
        PublicParams::ECDSA(EcdsaPublicParams::Secp256k1 { .. })
    );
    let twin = || {
        let [r, s] = <&[Mpi]>::try_from(signature).ok()? else {
            return None;
        };
        let given = ecdsa::Signature::from_scalars(number(r)?, number(s)?).ok()?;
        let (r, s) = given.normalize_s().split_bytes();
        let both = vec![Mpi::from_slice(&r), Mpi::from_slice(&s)];
        Some(SignatureBytes::Mpis(both))
    };
    is_ours
        .then(twin)
        .flatten()
        .map_or(Cow::Borrowed(signature), Cow::Owned)
}

/// The same for a signature over a key.
pub(super) fn fitting_packet<'a>(
    signature: &'a Signature,
    key: &(impl KeyDetails + ?Sized),
) -> Cow<'a, Signature> {
    let changed = || {
        let Cow::Owned(bytes) = fitting(signature.signature()?, key) else {
            return None;
        };
        let (config, hint) = (signature.config()?.clone(), signature.signed_hash_value()?);
        Signature::from_config(config, hint, bytes).ok()
    };
    changed().map_or(Cow::Borrowed(signature), Cow::Owned)
}

/// Numbers are written without leading zeros.
fn number(n: &Mpi) -> Option<[u8; 32]> {
    let n = n.as_ref();
    let mut out = [0; 32];
    let start = out.len().checked_sub(n.len())?;
    out.get_mut(start..)?.copy_from_slice(n);
    Some(out)
}
