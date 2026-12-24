//! Responses that outlive the buffer they came in, and searches.

use super::{LONG, Outcome, Refused, Response, Session, outcome};
use crate::wire::{
    command::Command,
    fetch::Fetch,
    response::{ESearch, search_numbers},
    set::{from_unsorted, parse_set, union},
};
use pr_types::{Error, Result, UidSet};
use std::time::Duration;

/// What a command brought.
#[derive(Debug)]
pub(crate) enum Event {
    Message(Box<Fetch>),
    /// These UIDs do not exist any more.
    Vanished(UidSet),
    /// Results of the search with this number. Without ESEARCH the server does not say which one it
    /// was, and the order does not tell for sure: Dovecot works on several searches at a time.
    Found(Option<u32>, UidSet),
    Done(u32, Outcome),
    Other,
}

type Finding = std::result::Result<UidSet, Refused>;

impl Session {
    /// Like [`next`](Self::next), but the result is independent of the session.
    pub async fn event(&mut self, wait: Duration) -> Result<Event> {
        Ok(match self.next(wait).await?.1 {
            Response::Fetch(seq, c) => Event::Message(Box::new(Fetch::parse(seq, c))),
            Response::Vanished { uids, .. } => Event::Vanished(parse_set(uids)),
            Response::Search(c) => {
                let mut numbers = Vec::new();
                search_numbers(c, &mut numbers);
                Event::Found(None, from_unsorted(numbers))
            }
            Response::ESearch(c) => {
                let found = ESearch::parse(c);
                Event::Found(found.tag, found.all.unwrap_or_default())
            }
            Response::Done(tag, answer) => Event::Done(tag, outcome(&answer)),
            _ => Event::Other,
        })
    }

    /// Searches say which one a result is from, so several can be sent at once.
    pub fn searches_are_told_apart(&self) -> bool {
        self.caps.has_or_rev2("ESEARCH")
    }

    /// A search for UIDs. Where the server can do it, it answers in ranges.
    pub fn uid_search(&self, criteria: &str) -> Command {
        let answer = if self.searches_are_told_apart() {
            "RETURN (ALL) "
        } else {
            ""
        };
        Command::new(format!("UID SEARCH {answer}{criteria}"))
    }

    /// Several searches, in one round trip if possible.
    pub async fn find(&mut self, criteria: &[String]) -> Result<Vec<Finding>> {
        if self.searches_are_told_apart() && criteria.len() > 1 {
            if let Some(found) = self.find_at_once(criteria).await? {
                return Ok(found);
            }
            self.give_up("ESEARCH");
        }
        let mut out = Vec::with_capacity(criteria.len());
        for c in criteria {
            let found = self.find_at_once(std::slice::from_ref(c)).await?;
            out.extend(found.into_iter().flatten());
        }
        Ok(out)
    }

    /// `None` if it is not clear which result belongs to which search.
    async fn find_at_once(&mut self, criteria: &[String]) -> Result<Option<Vec<Finding>>> {
        let mut searches = Vec::with_capacity(criteria.len());
        for c in criteria {
            let command = self.uid_search(c);
            searches.push((self.send(&command).await?, UidSet::new(), None));
        }
        let mut mixed = false;
        while self.is_busy() {
            match self.event(LONG).await? {
                Event::Found(tag, uids) => match searches
                    .iter_mut()
                    .find(|(t, ..)| tag.is_none_or(|tag| *t == tag))
                {
                    Some(_) if tag.is_none() && criteria.len() > 1 => mixed = true,
                    Some((_, set, _)) => *set = union(std::mem::take(set), &uids),
                    None => {}
                },
                Event::Done(tag, outcome) => {
                    if let Some((.., done)) = searches.iter_mut().find(|(t, ..)| *t == tag) {
                        *done = Some(outcome);
                    }
                }
                _ => {}
            }
        }
        if mixed {
            return Ok(None);
        }
        let results = searches.into_iter().map(|(_, set, done)| match done {
            Some(Ok(_)) => Ok(Ok(set)),
            Some(Err(refused)) => Ok(Err(refused)),
            None => Err(Error::internal("A search has no outcome")),
        });
        results.collect::<Result<Vec<Finding>>>().map(Some)
    }

    /// One search.
    pub async fn find_one(&mut self, criteria: String) -> Result<Finding> {
        self.find(&[criteria])
            .await?
            .pop()
            .ok_or_else(|| Error::internal("A search has no outcome"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Scripted, connector, password};

    async fn find(script: &str) -> (Session, Vec<Option<String>>) {
        let server = Scripted::new(&[script]);
        let mut s = connector(server.port, password("secret"))
            .open()
            .await
            .unwrap();
        let found = s.find(&["A".into(), "B".into(), "C".into()]).await.unwrap();
        assert!(s.is_clean());
        server.finish();
        (
            s,
            found
                .into_iter()
                .map(|r| r.ok().map(|s| s.to_imap().unwrap_or_default()))
                .collect(),
        )
    }

    fn sets<const N: usize>(s: [&str; N]) -> Vec<Option<String>> {
        s.into_iter().map(|s| Some(s.to_owned())).collect()
    }

    /// Dovecot was seen to send the results of three searches before the end of the first.
    #[tokio::test]
    async fn one_at_a_time_where_results_have_no_tag() {
        let (_, found) = find(
            "S: * PREAUTH [CAPABILITY IMAP4rev1] ready
             C: %a UID SEARCH A
             S: * SEARCH 3 4
             S: * 5 EXISTS
             S: * SEARCH 1
             S: %a OK done
             C: %b UID SEARCH B
             S: %b NO not that
             C: %c UID SEARCH C
             S: * SEARCH
             S: %c OK done",
        )
        .await;
        assert_eq!(found, [Some("1,3:4".into()), None, Some(String::new())]);
    }

    #[tokio::test]
    async fn at_once_where_they_have() {
        let (_, found) = find(
            "S: * PREAUTH [CAPABILITY IMAP4rev1 ESEARCH] ready
             C: %a UID SEARCH RETURN (ALL) A
             C: %b UID SEARCH RETURN (ALL) B
             C: %c UID SEARCH RETURN (ALL) C
             S: * ESEARCH (TAG \"p3\") UID
             S: * ESEARCH (TAG \"p2\") UID ALL 5:9
             S: %b OK done
             S: * ESEARCH (TAG \"p1\") UID ALL 1:3
             S: %a OK done
             S: %c OK done",
        )
        .await;
        assert_eq!(found, sets(["1:3", "5:9", ""]));
    }

    /// The extension is announced, and the old kind of answer comes nevertheless.
    #[tokio::test]
    async fn an_answer_without_a_tag_is_not_guessed() {
        let (s, found) = find(
            "S: * PREAUTH [CAPABILITY IMAP4rev1 ESEARCH] ready
             C: %a UID SEARCH RETURN (ALL) A
             C: %b UID SEARCH RETURN (ALL) B
             C: %c UID SEARCH RETURN (ALL) C
             S: * SEARCH 1
             S: * SEARCH 2
             S: * SEARCH 3
             S: %a OK done
             S: %b OK done
             S: %c OK done
             C: %a UID SEARCH A
             S: * SEARCH 7
             S: %a OK done
             C: %b UID SEARCH B
             S: * SEARCH 8
             S: %b OK done
             C: %c UID SEARCH C
             S: * SEARCH 9
             S: %c OK done",
        )
        .await;
        assert_eq!(found, sets(["7", "8", "9"]));
        assert!(!s.caps.has("ESEARCH"));
    }
}
