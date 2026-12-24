//! Which of several keys for one address to encrypt to.

use pr_types::api::CryptoScheme;

/// What speaks for a key as that of one address. What comes first counts for more: whatever the user decided
/// for, and then what arrived by itself.
///
/// That is a matter of the key and the address together: anybody can write the address of somebody else
/// into their key, so whatever is known about it for one address says nothing about the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Standing {
    /// The user has the private part, and the address is theirs.
    Own,
    /// The user has compared it with that of the owner, or brought it here and an authority vouches for it.
    Verified,
    /// The user brought it here.
    Imported,
    /// It arrived by itself, and an authority vouches for it.
    Vouched,
    /// It came from the address, or its provider publishes it.
    Sent,
    /// Somebody else says that it belongs to the address.
    Hearsay,
    /// The user does not want it.
    Rejected,
}

impl Standing {
    /// Whether the user decided for it: they made it, brought it here or compared it.
    pub fn is_decided(self) -> bool {
        self <= Self::Imported
    }
    /// Whether anybody else than the one who sent it says that it is the right one.
    pub fn is_backed(self) -> bool {
        self <= Self::Vouched
    }
    /// Whether the user or an authority has checked whose it is.
    pub fn is_verified(self) -> bool {
        matches!(self, Self::Own | Self::Verified | Self::Vouched)
    }
}

/// A key or certificate known for an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub scheme: CryptoScheme,
    pub standing: Standing,
    /// Why nothing can be encrypted to it, from `encryption_problem` of the key.
    pub problem: Option<String>,
    /// It was made for signatures and for nothing else. That is no answer to the question which key
    /// to encrypt to, so it does not stand in the way of others.
    pub only_signs: bool,
}

/// The answer of [`choose`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// Position in the list of candidates, or a sentence that says why there is none.
    pub pgp: Result<usize, String>,
    pub smime: Result<usize, String>,
    /// What speaks for the keys. The same for both, if there is one of each kind.
    pub standing: Option<Standing>,
    /// What the user should know.
    pub note: Option<String>,
}

impl Choice {
    /// Whether the user or an authority vouches for the keys.
    pub fn is_verified(&self) -> bool {
        self.standing.is_some_and(Standing::is_verified)
    }
}

/// Chooses between the keys known for one address, given in the order in which they turned up.
///
/// The one with the best [`Standing`] is taken. Of several that the user decided for it is the latest, because
/// adding another one was a decision. Of those that arrived by themselves it is the first: anyone can send a
/// message with another key under a false name, and must not get to read the answer.
///
/// This holds for both kinds of keys together. There is one of each only if as much speaks for the one as
/// for the other. Otherwise a key of the other kind would be a way around everything the user has decided.
///
/// Rejected and unusable keys are never chosen. If the user decided for the best one and it does not work any
/// more, nothing takes its place that arrived by itself, not even if an authority vouches for it: whoever sent
/// that may only have waited for this moment. If the user never decided, and an authority vouched for the best
/// one, the next one that an authority vouches for follows, because certificates are renewed all the time.
pub fn choose(candidates: &[Candidate]) -> Choice {
    let known = Known::new(candidates);
    let (pgp, smime) = (
        known.place(CryptoScheme::OpenPgp),
        known.place(CryptoScheme::Smime),
    );
    let or_why = |place: Option<usize>, scheme| place.ok_or_else(|| known.why_none(scheme));
    Choice {
        pgp: or_why(pgp, CryptoScheme::OpenPgp),
        smime: or_why(smime, CryptoScheme::Smime),
        standing: known.taken,
        note: known.note(),
    }
}

const REJECTED: &str = "You decided not to trust the key that is known for this address.";
const TO_USE_IT: &str = "If the recipient says that it is theirs, mark it as verified to use it.";

struct Known<'a> {
    all: &'a [Candidate],
    /// Those that could be used if nothing was wrong with them, the best first, each with its position.
    sorted: Vec<(usize, &'a Candidate)>,
    /// What speaks for the keys that are used.
    taken: Option<Standing>,
}

impl<'a> Known<'a> {
    fn new(all: &'a [Candidate]) -> Self {
        let fit = |c: &Candidate| c.standing != Standing::Rejected && !c.only_signs;
        let mut sorted: Vec<_> = all.iter().enumerate().filter(|(_, c)| fit(c)).collect();
        sorted.sort_by_key(|(n, c)| {
            let is_decided = c.standing.is_decided();
            (c.standing, if is_decided { usize::MAX - n } else { *n })
        });
        let mut known = Self {
            all,
            sorted,
            taken: None,
        };
        let taken = known.working().find(|(_, c)| known.may_follow(c));
        known.taken = taken.map(|(_, c)| c.standing);
        known
    }

    /// Whether a key may take the place of the best one, should that not work any more.
    fn may_follow(&self, c: &Candidate) -> bool {
        self.sorted.first().is_none_or(|(_, best)| {
            let last = match best.standing {
                s if s.is_decided() => Standing::Imported,
                Standing::Vouched => Standing::Vouched,
                _ => Standing::Hearsay,
            };
            c.standing <= last
        })
    }

    fn working(&self) -> impl Iterator<Item = (usize, &'a Candidate)> {
        self.sorted
            .iter()
            .copied()
            .filter(|(_, c)| c.problem.is_none())
    }

    fn place(&self, scheme: CryptoScheme) -> Option<usize> {
        self.working()
            .find(|(_, c)| c.scheme == scheme && Some(c.standing) == self.taken)
            .map(|(n, _)| n)
    }

    /// The best key of this kind, if it works and is not used, because more speaks for another. What others say
    /// is of no interest next to that.
    fn passed_over(&self, scheme: CryptoScheme) -> Option<&'a Candidate> {
        if self.place(scheme).is_some() {
            return None;
        }
        let (_, best) = self.working().find(|(_, c)| c.scheme == scheme)?;
        (best.standing < Standing::Hearsay || self.taken.is_none()).then_some(best)
    }

    /// What is wrong with the best key, of one kind or of any.
    fn problem(&self, scheme: Option<CryptoScheme>) -> Option<&'a str> {
        let fits = |c: &&Candidate| scheme.is_none_or(|s| c.scheme == s);
        let best = self.sorted.iter().map(|(_, c)| *c).find(fits);
        let best = best.or_else(|| self.all.iter().filter(|c| c.only_signs).find(fits));
        best?.problem.as_deref()
    }

    fn why_none(&self, scheme: CryptoScheme) -> String {
        if let Some(other) = self.passed_over(scheme) {
            return match self.taken {
                Some(_) => there_is_also(other),
                None => self.note().unwrap_or_default(),
            };
        }
        if let Some(problem) = self.problem(Some(scheme)) {
            return problem.to_owned();
        }
        let of_kind = |c: &Candidate| c.scheme == scheme;
        let is_considered = self.sorted.iter().any(|(_, c)| of_kind(c));
        if !is_considered && self.all.iter().any(of_kind) {
            REJECTED.to_owned()
        } else if self.taken.is_some() {
            "Their key is of the other kind.".to_owned()
        } else {
            "No key is known.".to_owned()
        }
    }

    fn note(&self) -> Option<String> {
        let kinds = [CryptoScheme::OpenPgp, CryptoScheme::Smime];
        let Some(taken) = self.taken else {
            let Some(problem) = self.problem(None) else {
                return (!self.all.is_empty()).then(|| REJECTED.to_owned());
            };
            return Some(if self.working().next().is_some() {
                format!("{problem} Another key has turned up for this address. {TO_USE_IT}")
            } else {
                problem.to_owned()
            });
        };
        let best = self.sorted.first().map(|(_, c)| *c);
        // The key in use has changed, and nobody decided that. If an authority vouches for both, somebody has
        // renewed their certificate.
        let lapsed = best.filter(|c| c.standing < taken || !taken.is_backed());
        if let Some(problem) = lapsed.and_then(|c| c.problem.as_deref()) {
            let but = unless_verified(taken);
            return Some(format!("{problem} Another key is used instead{but}."));
        }
        if taken == Standing::Own {
            return None;
        }
        if let Some(other) = kinds.into_iter().find_map(|k| self.passed_over(k)) {
            return Some(there_is_also(other));
        }
        // Whoever decides has seen what was there. What others say is only news as long as the owner says
        // nothing.
        let another = |scheme| {
            let used = self.place(scheme);
            let later = |n: usize| used.is_some_and(|used| n > used);
            self.working().any(|(n, c)| {
                let is_news = !c.standing.is_decided() && c.standing <= taken.max(Standing::Sent);
                c.scheme == scheme && is_news && later(n)
            })
        };
        kinds.into_iter().any(another).then(|| {
            "Another key has turned up for this address. Ask the recipient which one is right."
                .to_owned()
        })
    }
}

fn there_is_also(other: &Candidate) -> String {
    let kind = match other.scheme {
        CryptoScheme::OpenPgp => "an OpenPGP key",
        CryptoScheme::Smime => "an S/MIME certificate",
    };
    let but = unless_verified(other.standing);
    format!("There is {kind} for this address as well{but}. {TO_USE_IT}")
}

fn unless_verified(standing: Standing) -> &'static str {
    if standing.is_verified() {
        ""
    } else {
        ", which nobody has verified"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use CryptoScheme::{OpenPgp, Smime};
    use Standing::*;

    /// What works, or has expired.
    const GOOD: bool = true;
    const GONE: bool = false;

    fn candidates(list: &[(CryptoScheme, Standing, bool)]) -> Vec<Candidate> {
        let candidate = |&(scheme, standing, good): &(_, _, bool)| Candidate {
            scheme,
            standing,
            problem: (!good).then(|| "The key expired.".into()),
            only_signs: false,
        };
        list.iter().map(candidate).collect()
    }

    fn note(choice: &Choice) -> &'static str {
        const EXPIRED: &str = "The key expired.";
        match choice.note.as_deref() {
            None => "",
            Some(EXPIRED) => "expired",
            Some(REJECTED) => "rejected",
            Some(n) if n == format!("{EXPIRED} Another key is used instead.") => "replaced",
            Some(n) if n.starts_with(EXPIRED) && n.contains("used instead, which nobody") => {
                "replaced by one that is not verified"
            }
            Some(n) if n.starts_with(EXPIRED) && n.contains("Another key has turned up") => {
                "expired, and another"
            }
            Some(n) if n.starts_with("Another key has turned up") => "another",
            Some(n) if n.starts_with("There is an OpenPGP key") => "also OpenPGP",
            Some(n) if n.starts_with("There is an S/MIME certificate") => {
                match n.contains("nobody has verified") {
                    true => "also S/MIME",
                    false => "also S/MIME, by an authority",
                }
            }
            Some(n) => panic!("{n}"),
        }
    }

    /// Keys of one kind only: the one that is chosen, whether it is verified, and the note.
    fn pick(list: &[(Standing, bool)]) -> (Option<usize>, bool, &'static str) {
        let mut found = Vec::new();
        for scheme in [OpenPgp, Smime] {
            let list: Vec<_> = list.iter().map(|&(s, good)| (scheme, s, good)).collect();
            let choice = choose(&candidates(&list));
            let (one, other) = match scheme {
                OpenPgp => (&choice.pgp, &choice.smime),
                Smime => (&choice.smime, &choice.pgp),
            };
            assert!(other.is_err());
            let place = one.as_ref().ok().copied();
            found.push((place, choice.is_verified(), note(&choice)));
        }
        assert_eq!(found[0], found[1], "both kinds are treated the same");
        found[0]
    }

    #[test]
    fn a_key_that_arrives_by_itself_never_replaces_one_in_use() {
        assert_eq!(pick(&[]), (None, false, ""));
        assert_eq!(pick(&[(Sent, GOOD)]), (Some(0), false, ""));
        assert_eq!(
            pick(&[(Sent, GOOD), (Sent, GOOD)]),
            (Some(0), false, "another")
        );
        assert_eq!(
            pick(&[(Imported, GOOD), (Sent, GOOD)]),
            (Some(0), false, "another")
        );
        assert_eq!(
            pick(&[(Verified, GOOD), (Sent, GOOD)]),
            (Some(0), true, "another")
        );
        // Once the user has decided, there is nothing left to say.
        assert_eq!(pick(&[(Sent, GOOD), (Verified, GOOD)]), (Some(1), true, ""));
        assert_eq!(
            pick(&[(Sent, GOOD), (Imported, GOOD)]),
            (Some(1), false, "")
        );
        assert_eq!(
            pick(&[(Rejected, GOOD), (Verified, GOOD), (Rejected, GOOD)]),
            (Some(1), true, "")
        );
        // The latest decision counts.
        assert_eq!(
            pick(&[(Verified, GOOD), (Verified, GOOD)]),
            (Some(1), true, "")
        );
        assert_eq!(
            pick(&[(Imported, GOOD), (Imported, GOOD)]),
            (Some(1), false, "")
        );
        // But to compare a key says more than to add one.
        assert_eq!(
            pick(&[(Verified, GOOD), (Imported, GOOD)]),
            (Some(0), true, "")
        );
        assert_eq!(
            pick(&[(Own, GOOD), (Verified, GOOD), (Sent, GOOD)]),
            (Some(0), true, "")
        );
    }

    /// An authority says whose it is, but not that it is the one the user has been using.
    #[test]
    fn a_certificate_of_an_authority_does_not_replace_another_either() {
        assert_eq!(pick(&[(Vouched, GOOD)]), (Some(0), true, ""));
        for (first, verified) in [(Verified, true), (Imported, false), (Vouched, true)] {
            assert_eq!(
                pick(&[(first, GOOD), (Vouched, GOOD)]),
                (Some(0), verified, "another"),
                "{first:?}"
            );
        }
        // If the user decides afterwards, that counts, whatever they decide for.
        for (later, verified) in [(Verified, true), (Imported, false)] {
            for works in [GOOD, GONE] {
                assert_eq!(
                    pick(&[(Vouched, works), (later, GOOD)]),
                    (Some(1), verified, ""),
                    "{later:?}"
                );
            }
        }
        // Nobody has decided anything, so the word of an authority is the best there is.
        for first in [Sent, Hearsay] {
            assert_eq!(pick(&[(first, GOOD), (Vouched, GOOD)]), (Some(1), true, ""));
        }
    }

    /// Nobody should have to do anything for it.
    #[test]
    fn a_renewed_certificate_follows_the_old_one() {
        assert_eq!(
            pick(&[(Vouched, GONE), (Vouched, GOOD)]),
            (Some(1), true, "")
        );
        assert_eq!(
            pick(&[(Vouched, GONE), (Vouched, GOOD), (Vouched, GOOD)]),
            (Some(1), true, "another")
        );
        // But nothing else that arrived by itself.
        for other in [Sent, Hearsay] {
            assert_eq!(
                pick(&[(Vouched, GONE), (other, GOOD)]),
                (None, false, "expired, and another")
            );
        }
        // Once the user has decided for one, they are asked.
        assert_eq!(
            pick(&[(Vouched, GONE), (Verified, GONE), (Vouched, GOOD)]),
            (None, false, "expired, and another")
        );
        assert_eq!(
            pick(&[(Verified, GONE), (Vouched, GOOD), (Verified, GOOD)]),
            (Some(2), true, "")
        );
    }

    #[test]
    fn what_others_say_counts_until_the_owner_says_something() {
        assert_eq!(pick(&[(Hearsay, GOOD)]), (Some(0), false, ""));
        assert_eq!(pick(&[(Hearsay, GOOD), (Sent, GOOD)]), (Some(1), false, ""));
        for standing in [Sent, Imported, Verified] {
            let (place, _, note) = pick(&[(standing, GOOD), (Hearsay, GOOD)]);
            assert_eq!((place, note), (Some(0), ""));
        }
        // They do not agree.
        assert_eq!(
            pick(&[(Hearsay, GOOD), (Hearsay, GOOD)]),
            (Some(0), false, "another")
        );
        assert_eq!(
            pick(&[(Sent, GONE), (Hearsay, GOOD)]),
            (Some(1), false, "replaced by one that is not verified")
        );
    }

    #[test]
    fn unusable_keys() {
        assert_eq!(pick(&[(Sent, GONE)]), (None, false, "expired"));
        assert_eq!(pick(&[(Rejected, GOOD)]), (None, false, "rejected"));
        // This is how people renew their keys, but also what somebody would wait for.
        assert_eq!(
            pick(&[(Sent, GONE), (Sent, GOOD)]),
            (Some(1), false, "replaced by one that is not verified")
        );
        assert_eq!(
            pick(&[(Verified, GONE), (Verified, GOOD)]),
            (Some(1), true, "")
        );
        assert_eq!(
            pick(&[(Verified, GONE), (Imported, GOOD)]),
            (Some(1), false, "replaced by one that is not verified")
        );
        assert_eq!(
            pick(&[(Own, GONE), (Verified, GOOD)]),
            (Some(1), true, "replaced")
        );
    }

    /// Whoever wants to slip in only has to wait until the key expires that the user has verified.
    #[test]
    fn nothing_that_arrived_by_itself_replaces_a_decision() {
        for standing in [Own, Verified, Imported] {
            for other in [Vouched, Sent, Hearsay] {
                for list in [
                    [(standing, GONE), (other, GOOD)],
                    [(other, GOOD), (standing, GONE)],
                ] {
                    assert_eq!(pick(&list), (None, false, "expired, and another"));
                }
            }
            assert_eq!(
                pick(&[(standing, GONE), (Rejected, GOOD)]),
                (None, false, "expired")
            );
        }
        // Not even one of the other kind.
        for other in [Vouched, Sent, Hearsay] {
            let choice = choose(&candidates(&[
                (OpenPgp, Verified, GONE),
                (Smime, other, GOOD),
            ]));
            assert_eq!(note(&choice), "expired, and another");
            assert_eq!(choice.pgp.unwrap_err(), "The key expired.");
            assert!(choice.smime.unwrap_err().contains("mark it as verified"));
        }
        // Something the user added is a decision as well.
        let choice = choose(&candidates(&[
            (OpenPgp, Verified, GONE),
            (Smime, Imported, GOOD),
        ]));
        assert_eq!(choice.smime, Ok(1));
        assert_eq!(note(&choice), "replaced by one that is not verified");
    }

    /// For all that can be known about an address already, up to three keys.
    #[test]
    fn whatever_arrives_a_decision_stands_and_the_user_is_told() {
        let all = [Own, Verified, Imported, Vouched, Sent, Hearsay, Rejected];
        let of = |scheme| all.map(|s| [(scheme, s, GOOD), (scheme, s, GONE)]);
        let every = [of(OpenPgp), of(Smime)].concat().concat();
        let mut lists: Vec<Vec<_>> = vec![Vec::new()];
        for _ in 0..3 {
            let longer = |l: &Vec<_>| {
                every
                    .iter()
                    .map(|c| [&l[..], &[*c]].concat())
                    .collect::<Vec<_>>()
            };
            lists.extend(lists.iter().flat_map(longer).collect::<Vec<_>>());
        }
        for list in lists
            .iter()
            .filter(|l| l.iter().any(|(_, s, _)| s.is_decided()))
        {
            let before = choose(&candidates(list));
            for new in every
                .iter()
                .filter(|(_, s, _)| [Vouched, Sent, Hearsay].contains(s))
            {
                let after = choose(&candidates(&[&list[..], &[*new]].concat()));
                assert_eq!(
                    (after.pgp.as_ref().ok(), after.smime.as_ref().ok()),
                    (before.pgp.as_ref().ok(), before.smime.as_ref().ok()),
                    "{list:?}, {new:?}"
                );
                let is_news = new.2 == GOOD && new.1 != Hearsay && before.standing != Some(Own);
                assert!(!is_news || after.note.is_some(), "{list:?}, {new:?}");
            }
        }
    }

    #[test]
    fn both_kinds_together() {
        let both = |list: &[(CryptoScheme, Standing, bool)]| {
            let choice = choose(&candidates(list));
            let places = (choice.pgp.clone().ok(), choice.smime.clone().ok());
            (places, choice.is_verified(), note(&choice))
        };
        for (standing, verified) in [
            (Own, true),
            (Verified, true),
            (Imported, false),
            (Sent, false),
        ] {
            assert_eq!(
                both(&[(Smime, standing, GOOD), (OpenPgp, standing, GOOD)]),
                ((Some(1), Some(0)), verified, ""),
                "{standing:?}"
            );
        }
        // Whichever was first.
        for list in [
            [(Smime, Verified, GOOD), (OpenPgp, Sent, GOOD)],
            [(Smime, Verified, GOOD), (OpenPgp, Imported, GOOD)],
        ] {
            assert_eq!(both(&list), ((None, Some(0)), true, "also OpenPGP"));
            let list = [list[1], list[0]];
            assert_eq!(both(&list), ((None, Some(1)), true, "also OpenPGP"));
        }
        assert_eq!(
            both(&[(OpenPgp, Imported, GOOD), (Smime, Sent, GOOD)]),
            ((Some(0), None), false, "also S/MIME")
        );
        // An authority alone is not enough next to a decision of the user.
        for (standing, verified) in [(Verified, true), (Imported, false)] {
            for list in [
                [(OpenPgp, standing, GOOD), (Smime, Vouched, GOOD)],
                [(Smime, Vouched, GOOD), (OpenPgp, standing, GOOD)],
            ] {
                let ((pgp, smime), v, note) = both(&list);
                assert!(pgp.is_some() && smime.is_none(), "{list:?}");
                assert_eq!((v, note), (verified, "also S/MIME, by an authority"));
            }
        }
        assert_eq!(
            both(&[(OpenPgp, Sent, GOOD), (Smime, Vouched, GOOD)]),
            ((None, Some(1)), true, "also OpenPGP")
        );
        assert_eq!(
            both(&[(OpenPgp, Hearsay, GOOD), (Smime, Sent, GOOD)]),
            ((None, Some(1)), false, "")
        );
        assert_eq!(
            both(&[
                (OpenPgp, Sent, GOOD),
                (Smime, Sent, GOOD),
                (Smime, Sent, GOOD)
            ]),
            ((Some(0), Some(1)), false, "another")
        );

        let choice = choose(&candidates(&[
            (Smime, Verified, GOOD),
            (OpenPgp, Sent, GOOD),
        ]));
        assert!(
            choice
                .pgp
                .unwrap_err()
                .starts_with("There is an OpenPGP key")
        );
        let choice = choose(&candidates(&[
            (Smime, Sent, GOOD),
            (OpenPgp, Hearsay, GOOD),
        ]));
        assert_eq!(choice.pgp.unwrap_err(), "Their key is of the other kind.");
        let choice = choose(&candidates(&[(Smime, Sent, GOOD)]));
        assert_eq!(choice.pgp.unwrap_err(), "Their key is of the other kind.");
        assert_eq!(choose(&[]).pgp.unwrap_err(), "No key is known.");
        let choice = choose(&candidates(&[(Smime, Rejected, GOOD)]));
        assert_eq!(choice.smime.unwrap_err(), REJECTED);
        assert_eq!(choice.pgp.unwrap_err(), "No key is known.");
    }

    /// Many people have one certificate for signing and another for encryption.
    #[test]
    fn keys_for_signatures_only_are_no_answer() {
        let mut list = candidates(&[(Smime, Verified, GONE), (Smime, Imported, GOOD)]);
        list[0].only_signs = true;
        list[0].problem = Some("It only signs.".into());
        let choice = choose(&list);
        assert_eq!((&choice.smime, &choice.note), (&Ok(1), &None));
        let choice = choose(&list[..1]);
        let why = "It only signs.".to_owned();
        assert_eq!(choice.note.as_ref(), Some(&why));
        assert_eq!(choice.smime, Err(why));
        list[1].standing = Standing::Sent;
        assert_eq!(choose(&list).smime, Ok(1));
    }
}
