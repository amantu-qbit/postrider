//! Sets of UIDs and sequence numbers.

use super::cursor::parse_u32;
use pr_types::{UidRange, UidSet};

/// `1:4,7,9:12` in any order. Zero, `*` and whatever is no number is left out.
pub(crate) fn parse_set(s: &[u8]) -> UidSet {
    let mut ranges: Vec<(u32, u32)> = s
        .split(|b| *b == b',')
        .filter_map(|piece| {
            let mut ends = piece.splitn(2, |b| *b == b':');
            let a = parse_u32(ends.next()?.trim_ascii())?;
            let b = match ends.next() {
                Some(b) => parse_u32(b.trim_ascii())?,
                None => a,
            };
            let (a, b) = (a.min(b).max(1), a.max(b));
            (b > 0).then_some((a, b))
        })
        .collect();
    // Inserting in any order takes quadratic time.
    ranges.sort_unstable();
    let mut set = UidSet::new();
    for (a, b) in ranges {
        set.insert_range(a, b);
    }
    set
}

/// Builds a set in any order without quadratic time.
pub(crate) fn from_unsorted(mut uids: Vec<u32>) -> UidSet {
    uids.sort_unstable();
    uids.into_iter().filter(|u| *u > 0).collect()
}

/// Everything that is in one of them, in linear time.
pub(crate) fn union(mut a: UidSet, b: &UidSet) -> UidSet {
    if a.last() < b.first() || b.ranges().len() == 1 {
        for r in b.ranges() {
            a.insert_range(r.first, r.last);
        }
        return a;
    }
    let mut out = UidSet::new();
    let (mut a, mut b) = (a.ranges().iter().peekable(), b.ranges().iter().peekable());
    loop {
        let next = match (a.peek(), b.peek()) {
            (Some(x), Some(y)) if y.first < x.first => b.next(),
            (Some(_), _) => a.next(),
            (None, _) => b.next(),
        };
        let Some(r) = next else { return out };
        out.insert_range(r.first, r.last);
    }
}

/// The same messages in fewer ranges, for a mailbox in which the only other messages are `others`.
pub(crate) fn simplify(set: &UidSet, others: &UidSet) -> UidSet {
    let mut others = others.ranges().iter().peekable();
    let mut out = UidSet::new();
    let mut open: Option<UidRange> = None;
    for r in set.ranges() {
        open = Some(match open {
            Some(o) => {
                while others.next_if(|x| x.first < o.last).is_some() {}
                if others.peek().is_none_or(|x| x.first > r.first) {
                    UidRange {
                        first: o.first,
                        last: r.last,
                    }
                } else {
                    out.insert_range(o.first, o.last);
                    *r
                }
            }
            None => *r,
        });
    }
    if let Some(o) = open {
        out.insert_range(o.first, o.last);
    }
    out
}

/// The numbers in the order they are written, for sets that correspond to each other. `None` if
/// there are more than `most`, or something is no number.
pub(crate) fn in_order(s: &[u8], most: usize) -> Option<Vec<u32>> {
    let mut out = Vec::new();
    for piece in s.split(|b| *b == b',') {
        let mut ends = piece.splitn(2, |b| *b == b':');
        let a = parse_u32(ends.next()?)?;
        let b = ends.next().map_or(Some(a), parse_u32)?;
        let (first, last) = (a.min(b), a.max(b));
        let left = most.checked_sub(out.len())?;
        if first == 0 || usize::try_from(last.saturating_sub(first)).ok()? >= left {
            return None;
        }
        // `4:2` is the same as `2:4` (RFC 3501, 9).
        out.extend(first..=last);
    }
    Some(out)
}

/// The set in pieces that keep a command line below the 1000 bytes old servers may insist on
/// (RFC 2683, 3.2.1.5), in ascending order.
pub(crate) fn pieces(set: &UidSet) -> impl Iterator<Item = String> + '_ {
    parts(set, u64::MAX).map(|(_, s)| s)
}

/// The same with the sets themselves, of at most about `most` messages each.
pub(crate) fn parts(set: &UidSet, most: u64) -> impl Iterator<Item = (UidSet, String)> + '_ {
    const LONGEST: usize = 900;
    let mut ranges = set.ranges().iter().copied().peekable();
    let mut rest: Option<UidRange> = None;
    std::iter::from_fn(move || {
        let (mut out, mut part, mut left) = (String::new(), UidSet::new(), most.max(1));
        while left > 0
            && let Some(mut r) = rest.take().or_else(|| ranges.next())
        {
            let size = u64::from(r.last.saturating_sub(r.first)).saturating_add(1);
            if size > left {
                let last = r
                    .first
                    .saturating_add(u32::try_from(left).unwrap_or(u32::MAX).saturating_sub(1));
                rest = last.checked_add(1).map(|first| UidRange {
                    first,
                    last: r.last,
                });
                r.last = last;
            }
            let piece = write_range(&r);
            if !out.is_empty() {
                if out.len().saturating_add(piece.len()) >= LONGEST {
                    rest = Some(UidRange {
                        first: r.first,
                        last: rest.map_or(r.last, |x| x.last),
                    });
                    break;
                }
                out.push(',');
            }
            out.push_str(&piece);
            part.insert_range(r.first, r.last);
            left = left.saturating_sub(size);
        }
        (!out.is_empty()).then_some((part, out))
    })
}

pub(crate) fn write_range(r: &UidRange) -> String {
    if r.first == r.last {
        r.first.to_string()
    } else {
        format!("{}:{}", r.first, r.last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets_from_a_server() {
        let read = |s: &str| parse_set(s.as_bytes()).to_imap().unwrap_or_default();
        assert_eq!(read("1:4,7,9:12"), "1:4,7,9:12");
        assert_eq!(read("12:9,7,1:4,2:5"), "1:5,7,9:12");
        assert_eq!(read("0,0:3,*,5:*,x, 8"), "1:3,8");
        assert_eq!(read("4294967295,4294967296,1:4294967295"), "1:4294967295");
        assert_eq!(read(""), "");
        assert_eq!(read("0"), "");
    }

    #[test]
    fn long_sets_in_reverse_do_not_take_quadratic_time() {
        let text: String = (0..300_000)
            .rev()
            .map(|n| format!("{},", n * 2 + 1))
            .collect();
        let t = std::time::Instant::now();
        assert_eq!(parse_set(text.as_bytes()).len(), 300_000);
        assert_eq!(
            from_unsorted((1..300_000).rev().map(|n| n * 2).collect()).len(),
            299_999
        );
        assert!(t.elapsed().as_secs() < 5, "{:?}", t.elapsed());
    }

    #[test]
    fn unions() {
        for (a, b, both) in [
            ("1:4,9", "3:6,20", "1:6,9,20"),
            ("", "3:6,20", "3:6,20"),
            ("3:6,20", "", "3:6,20"),
            ("10:12", "1:2,4", "1:2,4,10:12"),
            ("1,3,5", "2,4", "1:5"),
            ("1:100", "50", "1:100"),
        ] {
            assert_eq!(
                union(parse_set(a.as_bytes()), &parse_set(b.as_bytes()))
                    .to_imap()
                    .unwrap_or_default(),
                both
            );
        }
    }

    #[test]
    fn sets_get_shorter_where_nothing_is_between() {
        for (set, others, short) in [
            ("1,3,5,9:12", "", "1:12"),
            ("1,3,5,9:12", "4", "1:3,5:12"),
            ("3,5", "1,2,8", "3:5"),
            ("3,5,9", "1,4,6,7,20", "3,5,9"),
            ("", "1", ""),
        ] {
            let short_one = simplify(&parse_set(set.as_bytes()), &parse_set(others.as_bytes()));
            assert_eq!(short_one.to_imap().unwrap_or_default(), short);
        }
    }

    #[test]
    fn pieces_are_short_and_complete() {
        let set: UidSet = (0..5000).map(|n| 4_000_000_000 + n * 3).collect();
        let parts: Vec<String> = pieces(&set).collect();
        assert!(parts.len() > 10 && parts.iter().all(|p| p.len() <= 900));
        assert_eq!(parse_set(parts.join(",").as_bytes()), set);
        assert_eq!(pieces(&UidSet::new()).count(), 0);
        assert_eq!(pieces(&parse_set(b"5:9")).collect::<Vec<_>>(), ["5:9"]);
    }

    #[test]
    fn parts_have_a_limited_number_of_messages() {
        let show = |set: &str, most| {
            let set = parse_set(set.as_bytes());
            let all: Vec<_> = parts(&set, most).collect();
            assert_eq!(all.iter().fold(UidSet::new(), |a, (s, _)| union(a, s)), set);
            assert!(
                all.iter()
                    .all(|(s, text)| s.len() <= most && s.to_imap().as_deref() == Some(text))
            );
            all.into_iter().map(|(_, s)| s).collect::<Vec<_>>()
        };
        assert_eq!(show("1:10", 4), ["1:4", "5:8", "9:10"]);
        assert_eq!(show("1:3,7,9:12", 4), ["1:3,7", "9:12"]);
        assert_eq!(show("1:3,7:9", 4), ["1:3,7", "8:9"]);
        assert_eq!(
            show("4294967290:4294967295", 5),
            ["4294967290:4294967294", "4294967295"]
        );
        // Both limits at once.
        let set: String = (1..400)
            .map(|n| format!("{}:{},", n * 1_000_000, n * 1_000_000 + 20))
            .collect();
        assert!(show(&set, 500).iter().all(|s| s.len() <= 900));
    }

    #[test]
    fn corresponding_sets_keep_their_order() {
        assert_eq!(in_order(b"304,319:320", 9), Some(vec![304, 319, 320]));
        assert_eq!(in_order(b"9,3:1", 9), Some(vec![9, 1, 2, 3]));
        for bad in ["", "1:4294967295", "1:10", "0", "0:3", "1,,2", "*", "1:*"] {
            assert_eq!(in_order(bad.as_bytes(), 9), None, "{bad}");
        }
        assert_eq!(in_order(b"1:9", 9).map(|v| v.len()), Some(9));
    }
}
