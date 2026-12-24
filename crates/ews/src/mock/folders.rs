//! Operations on folders.

use super::ids::Id;
use super::render::{self, Shape};
use super::reply::{Outcome, Refused, refuse};
use super::state::{FolderId, ROOT, TOP, User, UserId, World};
use super::xml::Node;

/// The folder that `FolderId` or `DistinguishedFolderId` names.
pub(super) fn find(world: &World, user: UserId, node: &Node) -> Result<FolderId, Refused> {
    let missing = || {
        Refused::new(
            "ErrorFolderNotFound",
            "The specified folder could not be found in the store.",
        )
    };
    let u = &world.users[user];
    let id = node.attribute("Id").unwrap_or_default();
    if node.local() == "FolderId" {
        return match Id::read(id) {
            Some(Id::Folder { mailbox, folder }) if mailbox == u.guid => u
                .folders
                .iter()
                .position(|f| f.number == folder && !f.gone)
                .ok_or_else(missing),
            Some(Id::Folder { .. }) => refuse("ErrorAccessDenied", "Access is denied."),
            Some(_) => refuse(
                "ErrorCannotUseItemIdForFolderId",
                "This is the id of an item.",
            ),
            None => refuse("ErrorInvalidIdMalformed", "Id is malformed."),
        };
    }
    if let Some(address) = node.child("Mailbox").and_then(|m| m.value("EmailAddress"))
        && !u.owns(address)
    {
        return match world.user_by_address(address) {
            Some(_) => Err(missing()),
            None => refuse(
                "ErrorNonExistentMailbox",
                "The SMTP address has no mailbox associated with it.",
            ),
        };
    }
    u.folder(id).ok_or_else(missing)
}

/// The folder in a target such as `ToFolderId`.
pub(super) fn target(
    world: &World,
    user: UserId,
    node: Option<&Node>,
) -> Result<FolderId, Refused> {
    match node.and_then(|node| node.children.first()) {
        Some(node) => find(world, user, node),
        None => refuse("ErrorInvalidRequest", "The target is missing."),
    }
}

fn shown(
    world: &World,
    user: &User,
    folders: impl Iterator<Item = FolderId>,
    shape: &Shape,
) -> String {
    folders
        .map(|folder| render::folder(world, user, folder, shape))
        .collect()
}

pub(super) fn get(world: &World, user: UserId, request: &Node) -> Vec<Outcome> {
    let shape = Shape::read(request.child("FolderShape"));
    let one = |node: &Node| {
        let folder = find(world, user, node)?;
        let folder = shown(world, &world.users[user], [folder].into_iter(), &shape);
        Ok(format!("<m:Folders>{folder}</m:Folders>"))
    };
    request.list("FolderIds").map(one).collect()
}

/// Everything below a folder, parents first.
fn below(user: &User, folder: FolderId, deep: bool, all: &mut Vec<FolderId>) {
    for child in user.children(folder) {
        all.push(child);
        if deep {
            below(user, child, true, all);
        }
    }
}

/// How `IndexedPageItemView` and `IndexedPageFolderView` choose from a list: where the page begins
/// and ends.
pub(super) fn page(view: Option<&Node>, total: usize, most: usize) -> (usize, usize) {
    let number = |name: &str| view.and_then(|view| view.attribute(name)?.parse::<usize>().ok());
    let count = number("MaxEntriesReturned").unwrap_or(usize::MAX).min(most);
    let offset = number("Offset").unwrap_or_default().min(total);
    if view.and_then(|view| view.attribute("BasePoint")) == Some("End") {
        let end = total - offset;
        return (end.saturating_sub(count), end);
    }
    (offset, offset.saturating_add(count).min(total))
}

pub(super) fn list(world: &World, user: UserId, request: &Node) -> Vec<Outcome> {
    let shape = Shape::read(request.child("FolderShape"));
    let deep = request.attribute("Traversal") == Some("Deep");
    let one = |node: &Node| {
        let parent = find(world, user, node)?;
        let mut all = Vec::new();
        below(&world.users[user], parent, deep, &mut all);
        let view = request.child("IndexedPageFolderView");
        let (from, to) = page(view, all.len(), world.quirks.folder_page);
        Ok(format!(
            "<m:RootFolder IndexedPagingOffset=\"{to}\" TotalItemsInView=\"{}\" IncludesLastItemInRange=\"{}\">\
             <t:Folders>{}</t:Folders></m:RootFolder>",
            all.len(),
            to == all.len(),
            shown(
                world,
                &world.users[user],
                all[from..to].iter().copied(),
                &shape
            )
        ))
    };
    request.list("ParentFolderIds").map(one).collect()
}

fn check_name(
    world: &World,
    user: UserId,
    parent: FolderId,
    name: &str,
    own: Option<FolderId>,
) -> Result<(), Refused> {
    if name.is_empty() || name.chars().count() > 255 {
        return refuse("ErrorInvalidFolderName", "The folder name is not valid.");
    }
    if world.is_taken(user, parent, name, own) {
        return refuse(
            "ErrorFolderExists",
            "A folder with the specified name already exists.",
        );
    }
    Ok(())
}

/// The user's own folders can be changed and those that everybody has cannot.
fn check_own(world: &World, user: UserId, folder: FolderId) -> Result<(), Refused> {
    if folder == ROOT || folder == TOP || !world.users[user].folders[folder].named.is_empty() {
        return refuse(
            "ErrorDeleteDistinguishedFolder",
            "Distinguished folders cannot be changed.",
        );
    }
    Ok(())
}

pub(super) fn create(world: &mut World, user: UserId, request: &Node) -> Vec<Outcome> {
    let mut one = |node: &Node| {
        let parent = target(world, user, request.child("ParentFolderId"))?;
        let name = node.value("DisplayName").unwrap_or_default();
        check_name(world, user, parent, name, None)?;
        let folder = world.add_folder(
            user,
            parent,
            name,
            node.value("FolderClass").unwrap_or("IPF.Note"),
        );
        let folder = shown(
            world,
            &world.users[user],
            [folder].into_iter(),
            &Shape::default(),
        );
        Ok(format!("<m:Folders>{folder}</m:Folders>"))
    };
    request.list("Folders").map(&mut one).collect()
}

pub(super) fn update(world: &mut World, user: UserId, request: &Node) -> Vec<Outcome> {
    let mut one = |change: &Node| {
        let folder = change.children.first().map(|node| find(world, user, node));
        let folder =
            folder.unwrap_or_else(|| refuse("ErrorInvalidRequest", "The folder is missing."))?;
        for update in change.list("Updates") {
            let field = update
                .child("FieldURI")
                .and_then(|f| f.attribute("FieldURI"));
            let name = update.child("Folder").and_then(|f| f.value("DisplayName"));
            let (Some("folder:DisplayName"), Some(name)) = (field, name) else {
                return refuse("ErrorInvalidPropertySet", "This property cannot be set.");
            };
            check_own(world, user, folder)?;
            check_name(
                world,
                user,
                world.users[user].folders[folder].parent,
                name,
                Some(folder),
            )?;
            world.rename_folder(user, folder, name);
        }
        let folder = shown(
            world,
            &world.users[user],
            [folder].into_iter(),
            &Shape::default(),
        );
        Ok(format!("<m:Folders>{folder}</m:Folders>"))
    };
    request.list("FolderChanges").map(&mut one).collect()
}

pub(super) fn relocate(world: &mut World, user: UserId, request: &Node) -> Vec<Outcome> {
    let mut one = |node: &Node| {
        let to = target(world, user, request.child("ToFolderId"))?;
        let folder = find(world, user, node)?;
        check_own(world, user, folder)?;
        if world.users[user].is_within(to, folder) {
            return refuse(
                "ErrorMoveCopyFailed",
                "The folder cannot be moved into itself.",
            );
        }
        let name = world.users[user].folders[folder].name.clone();
        check_name(world, user, to, &name, Some(folder))?;
        world.move_folder(user, folder, to);
        let folder = shown(
            world,
            &world.users[user],
            [folder].into_iter(),
            &Shape::default(),
        );
        Ok(format!("<m:Folders>{folder}</m:Folders>"))
    };
    request.list("FolderIds").map(&mut one).collect()
}

pub(super) fn delete(world: &mut World, user: UserId, request: &Node) -> Vec<Outcome> {
    let to_bin = request.attribute("DeleteType") == Some("MoveToDeletedItems");
    let mut one = |node: &Node| {
        let folder = find(world, user, node)?;
        check_own(world, user, folder)?;
        let bin = world.users[user].folder("deleteditems").unwrap_or(TOP);
        if !to_bin {
            if world.quirks.no_folder_removal {
                return refuse(
                    "ErrorCannotDeleteObject",
                    "The delete type is not supported for this folder.",
                );
            }
            world.delete_folder(user, folder);
        } else if !world.users[user].is_within(folder, bin) {
            // The name gets a number if there is a folder like this in the bin.
            let name = world.users[user].folders[folder].name.clone();
            let mut free = name.clone();
            let mut n = 0;
            while world.is_taken(user, bin, &free, Some(folder)) {
                n += 1;
                free = format!("{name}{n}");
            }
            world.users[user].folders[folder].name = free;
            world.move_folder(user, folder, bin);
        }
        Ok(String::new())
    };
    request.list("FolderIds").map(&mut one).collect()
}
