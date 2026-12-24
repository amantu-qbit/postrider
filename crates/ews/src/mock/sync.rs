//! `SyncFolderItems`. The server keeps nothing: what a client knows is written in its sync state.

use super::ids::Ranges;
use super::render::{self, Shape};
use super::reply::{Outcome, Refused, refuse};
use super::state::{Item, UserId, World};
use super::xml::Node;
use super::{SyncOrder, folders, items};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

/// What a client knows about a folder.
struct State {
    folder: u64,
    /// See `User::epoch`.
    epoch: u64,
    /// The items it has been told of.
    given: Ranges,
    /// The versions of their content, and of being read.
    seen: Ranges,
    read: Ranges,
    /// Its last page had nothing on it.
    paused: bool,
}

impl State {
    fn write(&self) -> String {
        let sets = [&self.given, &self.seen, &self.read].map(Ranges::write);
        BASE64.encode(format!(
            "{:x}|{:x}|{}|{}",
            self.folder,
            self.epoch,
            sets.join("|"),
            u8::from(self.paused)
        ))
    }

    fn read(text: &str) -> Option<Self> {
        let text = String::from_utf8(BASE64.decode(text).ok()?).ok()?;
        let parts: Vec<&str> = text.split('|').collect();
        let [folder, epoch, given, seen, read, paused] = parts[..] else {
            return None;
        };
        Some(Self {
            folder: u64::from_str_radix(folder, 16).ok()?,
            epoch: u64::from_str_radix(epoch, 16).ok()?,
            given: Ranges::read(given)?,
            seen: Ranges::read(seen)?,
            read: Ranges::read(read)?,
            paused: paused == "1",
        })
    }
}

enum Change<'a> {
    Create(&'a Item),
    Update(&'a Item),
    Read(&'a Item),
    Delete(u64),
}

pub(super) fn changes(world: &World, user: UserId, request: &Node) -> Vec<Outcome> {
    vec![one(world, user, request)]
}

fn one(world: &World, user: UserId, request: &Node) -> Outcome {
    items::check_list_shape(request)?;
    let shape = Shape::read(request.child("ItemShape")).for_lists();
    let folder =
        folders::target(world, user, request.child("SyncFolderId")).map_err(|refused| Refused {
            code: refused
                .code
                .replace("ErrorFolderNotFound", "ErrorSyncFolderNotFound"),
            ..refused
        })?;
    let (u, quirks) = (&world.users[user], &world.quirks);
    let number = u.folders[folder].number;
    let invalid = || {
        Refused::new(
            "ErrorInvalidSyncStateData",
            "Synchronization state data is corrupt or otherwise invalid.",
        )
    };
    let state = match request.value("SyncState").filter(|state| !state.is_empty()) {
        Some(state) => State::read(state)
            .filter(|state| state.folder == number && state.epoch == u.epoch)
            .ok_or_else(invalid)?,
        None => State {
            folder: number,
            epoch: u.epoch,
            given: Ranges::default(),
            seen: Ranges::default(),
            read: Ranges::default(),
            paused: false,
        },
    };
    let ignored: Vec<&str> = request
        .list("Ignore")
        .filter_map(|id| id.attribute("Id"))
        .collect();

    let mut all: Vec<Change<'_>> = Vec::new();
    let here = &u.folders[folder].index;
    for (_, item) in here.iter().rev() {
        let item = &u.items[item];
        if !state.given.contains(item.number) {
            all.push(Change::Create(item));
        } else if !state.seen.contains(item.version) {
            all.push(Change::Update(item));
        } else if !state.read.contains(item.read_version) {
            all.push(Change::Read(item));
        }
    }
    let gone = |item: &u64| u.items.get(item).is_none_or(|item| item.folder != folder);
    all.extend(state.given.iter().filter(gone).map(Change::Delete));
    match quirks.sync_order {
        SyncOrder::NewestFirst => {}
        SyncOrder::OldestFirst => all.reverse(),
        SyncOrder::Shuffled => all.sort_by_key(|change| {
            let (Change::Create(Item { number, .. })
            | Change::Update(Item { number, .. })
            | Change::Read(Item { number, .. })
            | Change::Delete(number)) = change;
            number.wrapping_mul(0x9e37_79b9_7f4a_7c15)
        }),
    }

    let most = request
        .value("MaxChangesReturned")
        .and_then(|n| n.parse().ok())
        .unwrap_or(512);
    let most = quirks.sync_page.min(most);
    let paused = quirks.empty_sync_pages && !state.paused && !all.is_empty();
    let is_last = !paused && all.len() <= most;
    all.truncate(if paused { 0 } else { most });
    let known = |change: &Change<'_>| match change {
        Change::Create(item) | Change::Update(item) | Change::Read(item) => {
            Some((item.number, item.version, item.read_version))
        }
        Change::Delete(_) => None,
    };
    let told: Vec<_> = all.iter().filter_map(known).collect();
    let versions = match told.split_last() {
        // It is forgotten which version of the last of them was told, but not that there is one:
        // that would be a server that loses deletions.
        Some((_, others)) if quirks.repeating_sync_pages && !is_last && !others.is_empty() => {
            others
        }
        _ => &told[..],
    };
    let removed = |n: &u64| {
        all.iter()
            .any(|change| matches!(change, Change::Delete(gone) if gone == n))
    };
    let everything = Ranges::up_to(world.last());
    let state = State {
        given: Ranges::of(
            state
                .given
                .iter()
                .filter(|n| !removed(n))
                .chain(told.iter().map(|t| t.0)),
        ),
        seen: if is_last {
            everything.clone()
        } else {
            state.seen.and(versions.iter().map(|t| t.1))
        },
        read: if is_last {
            everything
        } else {
            state.read.and(versions.iter().map(|t| t.2))
        },
        paused,
        ..state
    };
    let shown: String = all
        .iter()
        .filter(|change| {
            known(change).is_none_or(|(n, ..)| !ignored.contains(&u.item_id(folder, n).as_str()))
        })
        .map(|change| match change {
            Change::Create(item) => format!(
                "<t:Create>{}</t:Create>",
                render::item(world, u, item, &shape)
            ),
            Change::Update(item) => format!(
                "<t:Update>{}</t:Update>",
                render::item(world, u, item, &shape)
            ),
            Change::Read(item) => {
                format!(
                    "<t:ReadFlagChange>{}<t:IsRead>{}</t:IsRead></t:ReadFlagChange>",
                    u.item_ref(item),
                    item.read
                )
            }
            Change::Delete(n) => {
                format!(
                    "<t:Delete><t:ItemId Id=\"{}\" ChangeKey=\"CQAAAA==\"/></t:Delete>",
                    u.item_id(folder, *n)
                )
            }
        })
        .collect();
    if request.value("MaxChangesReturned").is_none() {
        return refuse("ErrorInvalidRequest", "MaxChangesReturned is missing.");
    }
    Ok(format!(
        "<m:SyncState>{}</m:SyncState><m:IncludesLastItemInRange>{is_last}</m:IncludesLastItemInRange>\
         <m:Changes>{shown}</m:Changes>",
        state.write()
    ))
}
