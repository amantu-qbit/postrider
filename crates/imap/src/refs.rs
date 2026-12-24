//! Messages somebody asks for, sorted by the mailbox they are in.

use pr_types::{Error, RemoteRef, Result, UidSet};
use std::collections::HashMap;

/// A mailbox under one numbering.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Place {
    pub mailbox: String,
    pub uidvalidity: u32,
}

impl Place {
    pub fn reference(&self, uid: u32) -> RemoteRef {
        RemoteRef::Uid {
            mailbox: self.mailbox.clone(),
            uidvalidity: self.uidvalidity,
            uid,
        }
    }

    /// The numbers in a reference mean something else by now.
    pub fn expired() -> Error {
        Error::state_expired("The server has numbered the messages of this mailbox anew")
    }
}

/// The place and the UID of a reference.
pub(crate) fn split(r: &RemoteRef) -> Result<(Place, u32)> {
    match r {
        RemoteRef::Uid {
            mailbox,
            uidvalidity,
            uid,
        } if *uid > 0 => Ok((
            Place {
                mailbox: mailbox.clone(),
                uidvalidity: *uidvalidity,
            },
            *uid,
        )),
        _ => Err(Error::invalid(
            "This is not the address of a message on an IMAP server",
        )),
    }
}

/// Sorts by mailbox, in the order in which each is first named.
pub(crate) fn by_place(refs: &[RemoteRef]) -> Result<Vec<(Place, UidSet)>> {
    let mut order: Vec<Place> = Vec::new();
    let mut uids: HashMap<Place, Vec<u32>> = HashMap::new();
    for r in refs {
        let (place, uid) = split(r)?;
        match uids.get_mut(&place) {
            Some(list) => list.push(uid),
            None => {
                order.push(place.clone());
                uids.insert(place, vec![uid]);
            }
        }
    }
    let set = |p: &Place| crate::wire::set::from_unsorted(uids.get(p).cloned().unwrap_or_default());
    Ok(order.iter().map(|p| (p.clone(), set(p))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorted_by_mailbox() {
        let r = |m: &str, v, uid| RemoteRef::Uid {
            mailbox: m.into(),
            uidvalidity: v,
            uid,
        };
        let got = by_place(&[
            r("b", 1, 9),
            r("a", 1, 3),
            r("b", 1, 8),
            r("b", 2, 1),
            r("b", 1, 9),
        ])
        .unwrap();
        let show: Vec<_> = got
            .iter()
            .map(|(p, s)| (p.mailbox.as_str(), p.uidvalidity, s.to_imap().unwrap()))
            .collect();
        assert_eq!(
            show,
            [
                ("b", 1, "8:9".into()),
                ("a", 1, "3".into()),
                ("b", 2, "1".into())
            ]
        );
        assert!(by_place(&[RemoteRef::Id("x".into())]).is_err());
        assert!(by_place(&[r("a", 1, 0)]).is_err());
    }
}
