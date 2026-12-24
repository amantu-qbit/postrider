//! Finding messages again.
//!
//! The number of a message is only good for one session, so every request begins with the server's
//! list of ids. And the header of whatever is found there is compared with the address before
//! anything else happens, because an id that now belongs to another message would be enough to
//! delete the wrong one.
//!
//! If an id is not in the list, the message has been deleted, or the server has given it another
//! id. To find out, the headers of all messages have to be read. That is only done where there is a
//! reason: the server is known for it, the ids are plain numbers, or none of the ids that were
//! there at the last `sync` is left.

use crate::{
    identity::{Fingerprint, Id, clean_uidl},
    plan::MAX_MESSAGES,
    session::Session,
};
use pr_types::{Error, Result};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// As long as nothing is known about the server's ids, reading this many headers is the quickest
/// way to be sure.
const FEW: u32 = 2000;

/// Where a message is in this session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Place {
    /// It has these numbers. Several if the server has copies that it does not tell apart.
    At(Vec<u32>),
    /// The server does not have it any more.
    Gone,
    /// The server does not show every message that this one could be.
    Hidden,
}

/// Why something cannot be done with a message that is [`Place::Hidden`].
pub(crate) fn hidden() -> Error {
    Error::permission("The server cannot read this message, or one that could be it")
}

/// What is known about the server's ids.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum Ids {
    /// There was no `sync` yet since the program was started.
    #[default]
    Unknown,
    /// A message whose id does not exist has been deleted. This holds as long as one of these ids
    /// still exists.
    Reliable(Arc<[String]>),
    /// It may also have another id now.
    Misleading,
}

/// What the server's list says about the messages that are wanted.
#[derive(Default)]
struct Listing<'a> {
    count: u32,
    /// Messages with one of the ids, by their number.
    found: HashMap<u32, &'a str>,
    /// The ids mean what they did before.
    is_familiar: bool,
    /// Every id is the number of the message, so it moves when another one is deleted.
    is_numbered: bool,
}

impl<'a> Listing<'a> {
    async fn read(session: &mut Session, wanted: &'a [Id], ids: &Ids) -> Result<Self> {
        let known: &[String] = match ids {
            Ids::Reliable(known) => known,
            Ids::Unknown | Ids::Misleading => &[],
        };
        let known: HashSet<&str> = known.iter().map(String::as_str).collect();
        let uidls = wanted.iter().map(|id| id.uidl.as_str());
        let uidls: HashSet<&str> = uidls.filter(|uidl| !uidl.is_empty()).collect();
        let mut listing = Self::default();
        if session.command("UIDL").await?.is_ok() {
            listing.is_numbered = true;
            let read = |line: &[u8]| {
                let end = memchr::memchr(b' ', line).unwrap_or(line.len());
                let (number, uidl) = line.split_at_checked(end).unwrap_or_default();
                let Some(n) = str::from_utf8(number).ok().and_then(|n| n.parse().ok()) else {
                    return Ok(());
                };
                listing.count = listing.count.max(MAX_MESSAGES.min(n));
                listing.is_numbered &= uidl.trim_ascii() == number;
                let uidl = clean_uidl(uidl);
                listing.is_familiar |= known.contains(uidl.as_str());
                if let Some(uidl) = uidls.get(uidl.as_str()) {
                    listing.found.insert(n, uidl);
                }
                Ok(())
            };
            session.list(read).await?;
        } else if let Some(Ok(stat)) = session.answers(&["STAT".into()]).await?.pop() {
            let first = stat.split_ascii_whitespace().next();
            let count = first.and_then(|n| n.parse().ok()).unwrap_or(0);
            listing.count = MAX_MESSAGES.min(count);
        }
        Ok(listing)
    }
}

/// Looks for messages by their addresses.
pub(crate) async fn locate(session: &mut Session, wanted: &[Id], ids: &Ids) -> Result<Vec<Place>> {
    let listing = Listing::read(session, wanted, ids).await?;
    let mut numbers: Vec<u32> = listing.found.keys().copied().collect();
    numbers.sort_unstable();
    let mut hidden: HashSet<&str> = listing.found.values().copied().collect();
    let mut found: HashMap<(&str, Fingerprint), Vec<u32>> = HashMap::new();
    let shown = session.fingerprints(&numbers).await?;
    let is_hidden = shown.len() < numbers.len();
    for (number, fingerprint) in shown {
        let uidl = listing.found.get(&number).copied().unwrap_or_default();
        hidden.remove(uidl);
        found.entry((uidl, fingerprint)).or_default().push(number);
    }
    let place = |id: &Id| match found.get(&(id.uidl.as_str(), id.fingerprint)) {
        Some(numbers) => Place::At(numbers.clone()),
        None if is_hidden && hidden.contains(id.uidl.as_str()) => Place::Hidden,
        None => Place::Gone,
    };
    let places: Vec<Place> = wanted.iter().map(place).collect();

    let missing: Vec<&Id> = wanted
        .iter()
        .zip(&places)
        .filter(|(_, place)| **place == Place::Gone)
        .map(|(id, _)| id)
        .collect();
    // An id that was found, with another message behind it.
    let is_moved = |id: &&Id| listing.found.values().any(|uidl| *uidl == id.uidl);
    let is_worth_it = listing.is_numbered
        || missing.iter().any(|id| id.uidl.is_empty())
        || missing.iter().any(is_moved)
        || match ids {
            Ids::Unknown => listing.count <= FEW,
            Ids::Reliable(_) => !listing.is_familiar,
            Ids::Misleading => true,
        };
    if missing.is_empty() || !is_worth_it {
        return Ok(places);
    }
    by_content(session, wanted, places, listing.count).await
}

/// Looks for what has not been found yet among all other messages.
async fn by_content(
    session: &mut Session,
    wanted: &[Id],
    mut places: Vec<Place>,
    count: u32,
) -> Result<Vec<Place>> {
    let taken: HashSet<u32> = places
        .iter()
        .flat_map(|place| match place {
            Place::At(numbers) => numbers.as_slice(),
            Place::Gone | Place::Hidden => &[],
        })
        .copied()
        .collect();
    let mut copies: HashMap<Fingerprint, Vec<u32>> = wanted
        .iter()
        .zip(&places)
        .filter(|(_, place)| **place == Place::Gone)
        .map(|(id, _)| (id.fingerprint, Vec::new()))
        .collect();
    let mut others = (1..=count).filter(|n| !taken.contains(n));
    let mut is_hidden = false;
    loop {
        let group: Vec<u32> = others.by_ref().take(1000).collect();
        if group.is_empty() {
            break;
        }
        let shown = session.fingerprints(&group).await?;
        is_hidden |= shown.len() < group.len();
        for (number, fingerprint) in shown {
            if let Some(copies) = copies.get_mut(&fingerprint) {
                copies.push(number);
            }
        }
    }
    for (id, place) in wanted.iter().zip(&mut places) {
        if *place != Place::Gone {
            continue;
        }
        let copies = copies.get_mut(&id.fingerprint);
        // Without ids all copies have the same address. Otherwise each has its own.
        let numbers = match (copies, id.uidl.as_str()) {
            (Some(copies), "") => copies.clone(),
            (Some(copies), _) => copies.pop().into_iter().collect(),
            (None, _) => Vec::new(),
        };
        if !numbers.is_empty() {
            *place = Place::At(numbers);
        } else if is_hidden {
            *place = Place::Hidden;
        }
    }
    Ok(places)
}
