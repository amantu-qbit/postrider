//! What the user does with keys: looking at them, making one, trusting them, ending them.

use super::recipients::{describe, described, is_mine};
use super::ring::{self, New, Public, change, save, stored_form, tell, versions};
use super::{canonical, identities};
use crate::compute::compute;
use crate::reading;
use crate::session::Session;
use pr_crypto::autocrypt::Standing;
use pr_crypto::pgp::{RevocationReason, SecretKey};
use pr_types::api::{
    AppEvent, CryptoScheme, GenerateKeyReq, Identity, Key, KeyExpiryReq, KeyRef, KeySource,
    KeyTrust, RevokeKeyReq, RevokeReason, SetTrustReq,
};
use pr_types::{Error, IdentityId, Result, Timestamp};
use std::sync::Arc;

const DAY: i64 = 86_400;

/// `keys.list`
pub(super) async fn list(s: &Arc<Session>) -> Result<Vec<Key>> {
    let all = ring::examine(s, s.store.keys().await?).await?;
    describe(s, all).await
}

/// `keys.generate`
pub(super) async fn generate(s: &Arc<Session>, req: GenerateKeyReq) -> Result<Key> {
    let who = identity(s, req.identity_id).await?;
    refuse_a_second(s, &canonical(&who.email)).await?;
    let now = s.now();
    let expires = req
        .expires_days
        .map(|days| now.saturating_add(i64::from(days) * DAY));
    let key =
        compute(move || SecretKey::generate(Some(&who.name), &who.email, expires, now)).await??;
    let fingerprint = key.fingerprint();
    let (me, name) = (s.clone(), fingerprint.clone());
    change(s, async move {
        // Making the key took a moment, in which the user may have changed or deleted the identity.
        let who = identity(&me, req.identity_id).await?;
        save(&me, own(&key, &[], KeySource::Own)?).await?;
        let entered = me
            .store
            .set_identity_key(who.id, CryptoScheme::OpenPgp, who.pgp_key, Some(name))
            .await;
        tell(&me);
        me.send(AppEvent::AccountsChanged);
        entered.map(|_| ())
    })
    .await?;
    one(s, fingerprint).await
}

/// Mail sent from an address elsewhere may carry a key already. Others would encrypt to one of the two,
/// and the program with the other one could not read it.
async fn refuse_a_second(s: &Arc<Session>, email: &str) -> Result<()> {
    let known = ring::examine(s, s.store.keys_for(vec![email.to_owned()]).await?).await?;
    let elsewhere = known.iter().any(|k| {
        // Not what others say, or anybody could keep the user from having a key.
        let counts = |s| s != Standing::Rejected && s != Standing::Hearsay;
        k.is(CryptoScheme::OpenPgp)
            && !k.stored.key.private
            && k.standing(email, true).is_some_and(counts)
            && k.facts.problem.is_none()
    });
    if !elsewhere {
        return Ok(());
    }
    Err(Error::conflict(
        "There is another key for this address already, made by another program. Export it there with \
         its private part and import it here. If it is not yours, reject it in the list of keys.",
    ))
}

/// `keys.set_trust`
pub(super) async fn set_trust(s: &Arc<Session>, req: SetTrustReq) -> Result<()> {
    let me = s.clone();
    change(s, async move {
        let key = me.store.key(&req.fingerprint).await?.key;
        if req.trust == KeyTrust::Rejected && is_mine(&me, &key).await? {
            return Err(Error::invalid(
                "This is your own key. If it should not be used any more, revoke or delete it.",
            ));
        }
        me.store.set_key_trust(&req.fingerprint, req.trust).await?;
        tell(&me);
        Ok(())
    })
    .await
}

/// `keys.delete`
pub(super) async fn delete(s: &Arc<Session>, req: KeyRef) -> Result<()> {
    let me = s.clone();
    change(s, async move {
        let KeyRef { fingerprint } = req;
        let name = Some(&fingerprint);
        let entered = identities(&me)
            .await?
            .iter()
            .any(|i| i.pgp_key.as_ref() == name || i.smime_cert.as_ref() == name);
        let was_own = ring::find(&me, &fingerprint)
            .await?
            .is_some_and(|k| k.key.private);
        ring::remove(&me, &fingerprint).await?;
        tell(&me);
        if was_own {
            reading::forget_subjects(&me).await?;
        }
        if entered {
            me.send(AppEvent::AccountsChanged);
        }
        Ok(())
    })
    .await
}

/// `keys.set_expiry`
pub(super) async fn set_expiry(s: &Arc<Session>, req: KeyExpiryReq) -> Result<Key> {
    let me = s.clone();
    let KeyExpiryReq {
        fingerprint,
        expires,
    } = req;
    let name = fingerprint.clone();
    change(s, async move {
        rewrite(&me, &name, move |key, now| key.set_expiry(expires, now)).await?;
        tell(&me);
        Ok(())
    })
    .await?;
    one(s, fingerprint).await
}

/// `keys.revoke`
pub(super) async fn revoke(s: &Arc<Session>, req: RevokeKeyReq) -> Result<Key> {
    let me = s.clone();
    let RevokeKeyReq {
        fingerprint,
        reason,
    } = req;
    let reason = match reason {
        RevokeReason::Compromised => RevocationReason::Compromised,
        RevokeReason::Replaced => RevocationReason::Replaced,
        RevokeReason::Retired => RevocationReason::Retired,
    };
    let name = fingerprint.clone();
    change(s, async move {
        rewrite(&me, &name, move |key, now| key.revoke(reason, now)).await?;
        tell(&me);
        // Nothing will ever be signed with it again. An identity without a key gets a new one when the user
        // wants to encrypt.
        let mut entered = false;
        for who in identities(&me).await? {
            entered |= me
                .store
                .set_identity_key(who.id, CryptoScheme::OpenPgp, Some(name.clone()), None)
                .await?;
        }
        if entered {
            me.send(AppEvent::AccountsChanged);
        }
        Ok(())
    })
    .await?;
    one(s, fingerprint).await
}

/// Make a new version of one of the user's own OpenPGP keys. Only as part of a [`change`].
async fn rewrite(
    s: &Arc<Session>,
    fingerprint: &str,
    how: impl Fn(&SecretKey, Timestamp) -> Result<SecretKey> + Send + 'static,
) -> Result<()> {
    let key = s.store.key(fingerprint).await?.key;
    if key.scheme != CryptoScheme::OpenPgp {
        return Err(Error::invalid(
            "A certificate can only be renewed or withdrawn by the authority that issued it",
        ));
    }
    let private = s.store.private_key(fingerprint).await?;
    let private = private.ok_or_else(|| Error::invalid("Only the owner of a key can change it"))?;
    let now = s.now();
    let new = compute(move || {
        let (mut changed, mut others, mut problem) = (Vec::new(), Vec::new(), None);
        for key in versions(&private)? {
            match how(&key, now) {
                Ok(new) => changed.push(new),
                // Without the main private key it cannot be changed, but it may still read old mail.
                Err(e) => {
                    problem.get_or_insert(e);
                    others.push(key);
                }
            }
        }
        match (changed.split_first(), problem) {
            // Where it came from stays as it is.
            (Some((first, more)), _) => own(first, &[more, &others].concat(), KeySource::Imported),
            (None, problem) => {
                Err(problem
                    .unwrap_or_else(|| Error::storage("A private key in the store is damaged")))
            }
        }
    });
    save(s, new.await??).await?;
    Ok(())
}

/// A key with its private part, for [`save`], and with other versions of it.
pub(super) fn own(key: &SecretKey, others: &[SecretKey], source: KeySource) -> Result<New> {
    let mut all = vec![key.clone()];
    all.extend_from_slice(others);
    Ok(New {
        public: Public::Pgp(Box::new(key.public().clone())),
        private: Some(stored_form(&all)?),
        source,
        arrived: None,
    })
}

async fn identity(s: &Session, id: IdentityId) -> Result<Identity> {
    let found = identities(s).await?.into_iter().find(|i| i.id == id);
    found.ok_or_else(|| Error::not_found("This identity no longer exists"))
}

async fn one(s: &Arc<Session>, fingerprint: String) -> Result<Key> {
    let found = described(s, &[fingerprint]).await?.pop();
    found.ok_or_else(|| Error::not_found("This key no longer exists"))
}
