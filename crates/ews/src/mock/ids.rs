//! Identifiers: long, case-sensitive, and made of nothing but where something is, so that an item in
//! another folder is another item. Two of them often differ in the case of one letter only.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

const ITEM: [u8; 4] = [0, 3, 0x24, 0];
const FOLDER: [u8; 4] = [0, 3, 0x26, 0];

pub(super) type Guid = [u8; 16];

/// What an identifier says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Id {
    Folder {
        mailbox: Guid,
        folder: u64,
    },
    Item {
        mailbox: Guid,
        folder: u64,
        item: u64,
    },
    Attachment {
        mailbox: Guid,
        folder: u64,
        item: u64,
        index: usize,
    },
}

impl Id {
    pub fn write(&self) -> String {
        let hex = |guid: &Guid| guid.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let (kind, mailbox, numbers) = match self {
            Self::Folder { mailbox, folder } => (FOLDER, mailbox, vec![*folder]),
            Self::Item {
                mailbox,
                folder,
                item,
            } => (ITEM, mailbox, vec![*folder, *item]),
            Self::Attachment {
                mailbox,
                folder,
                item,
                index,
            } => (ITEM, mailbox, vec![*folder, *item, *index as u64 + 1]),
        };
        let mut bytes = [&kind[..], hex(mailbox).as_bytes(), &[0, 0x46, 0, 0, 0, 0]].concat();
        for number in numbers {
            bytes.extend([&mailbox[..], &number.to_be_bytes()[..]].concat());
        }
        BASE64.encode(bytes)
    }

    pub fn read(text: &str) -> Option<Self> {
        let bytes = BASE64.decode(text).ok()?;
        let (kind, rest) = bytes.split_at_checked(4)?;
        let (_, rest) = rest.split_at_checked(38)?;
        let (chunks, more) = rest.as_chunks::<24>();
        let mailbox: Guid = chunks.first()?[..16].try_into().ok()?;
        let numbers: Vec<u64> = chunks
            .iter()
            .filter_map(|c| Some(u64::from_be_bytes(c[16..].try_into().ok()?)))
            .collect();
        let id = match (kind == ITEM, numbers.as_slice()) {
            (false, &[folder]) => Self::Folder { mailbox, folder },
            (true, &[folder, item]) => Self::Item {
                mailbox,
                folder,
                item,
            },
            (true, &[folder, item, index]) => Self::Attachment {
                mailbox,
                folder,
                item,
                index: usize::try_from(index).ok()?.checked_sub(1)?,
            },
            _ => return None,
        };
        (more.is_empty() && id.write() == text).then_some(id)
    }
}

pub(super) fn change_key(version: u64) -> String {
    BASE64.encode(
        [
            &[9, 0, 0, 0, 0x16, 0, 0, 0][..],
            &[0x5a; 16],
            &version.to_be_bytes(),
        ]
        .concat(),
    )
}

/// A set of numbers, small if they are close together. Exchange's sync states are made of these.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Ranges(Vec<(u64, u64)>);

impl Ranges {
    /// Everything from zero to this number.
    pub fn up_to(n: u64) -> Self {
        Self(vec![(0, n)])
    }

    pub fn of(numbers: impl IntoIterator<Item = u64>) -> Self {
        let mut numbers: Vec<u64> = numbers.into_iter().collect();
        numbers.sort_unstable();
        let mut set = Self::default();
        for n in numbers {
            match set.0.last_mut() {
                Some((_, last)) if n <= last.saturating_add(1) => *last = n.max(*last),
                _ => set.0.push((n, n)),
            }
        }
        set
    }

    pub fn contains(&self, n: u64) -> bool {
        let at = self.0.partition_point(|(first, _)| *first <= n);
        at > 0 && self.0[at - 1].1 >= n
    }

    pub fn iter(&self) -> impl Iterator<Item = u64> {
        self.0.iter().flat_map(|(first, last)| *first..=*last)
    }

    /// With these as well.
    pub fn and(&self, more: impl IntoIterator<Item = u64>) -> Self {
        let mut all = Self::of(more).0;
        all.extend(&self.0);
        all.sort_unstable();
        let mut set = Self::default();
        for (first, last) in all {
            match set.0.last_mut() {
                Some((_, end)) if first <= end.saturating_add(1) => *end = last.max(*end),
                _ => set.0.push((first, last)),
            }
        }
        set
    }

    pub fn write(&self) -> String {
        self.0
            .iter()
            .map(|(first, last)| format!("{first:x}-{last:x}"))
            .collect::<Vec<_>>()
            .join(",")
    }

    pub fn read(text: &str) -> Option<Self> {
        let one = |range: &str| {
            let (first, last) = range.split_once('-')?;
            Some((
                u64::from_str_radix(first, 16).ok()?,
                u64::from_str_radix(last, 16).ok()?,
            ))
        };
        text.split(',')
            .filter(|range| !range.is_empty())
            .map(one)
            .collect::<Option<_>>()
            .map(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_survive_the_way() {
        let mailbox = [7; 16];
        for id in [
            Id::Folder { mailbox, folder: 1 },
            Id::Item {
                mailbox,
                folder: 1,
                item: u64::MAX,
            },
            Id::Attachment {
                mailbox,
                folder: 1,
                item: 2,
                index: 0,
            },
        ] {
            let text = id.write();
            assert_eq!(Id::read(&text), Some(id));
            assert_eq!(Id::read(&text.to_uppercase()), None);
            assert_eq!(Id::read(&text[..text.len() - 4]), None);
        }
        assert_eq!(Id::read(""), None);
        assert!(
            Id::Item {
                mailbox,
                folder: 1,
                item: 2
            }
            .write()
            .len()
                > 100
        );
    }

    #[test]
    fn ranges_are_sets() {
        let mut set = Ranges::default();
        let mut model = std::collections::BTreeSet::new();
        for n in [5, 7, 6, 1, 2, 9, 9, 100, 3, 4, 8] {
            set = set.and([n]);
            model.insert(n);
            assert_eq!(
                set.iter().collect::<Vec<_>>(),
                model.iter().copied().collect::<Vec<_>>()
            );
            assert_eq!(Ranges::read(&set.write()), Some(set.clone()));
            assert!((0..102).all(|n| set.contains(n) == model.contains(&n)));
        }
        assert_eq!(set, Ranges::of([1, 2, 3, 4, 5, 6, 7, 8, 9, 100, 100]));
        assert_eq!(set.write(), "1-9,64-64");
        assert_eq!(Ranges::up_to(3).iter().count(), 4);
    }
}
