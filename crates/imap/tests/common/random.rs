//! Chance that can be repeated, trouble with the network, and our program in the middle of it.

use super::{Client, id_of};
use pr_testbed::lag::{Fault, Lag, Side};
use pr_types::{Error, ErrorKind, MailProvider, RemoteRef, Result};
use std::{collections::BTreeMap, time::Duration};

/// SplitMix64
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x5bf0_3635)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// `0..n`
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    pub fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    pub fn pick<'a, T>(&mut self, of: &'a [T]) -> &'a T {
        &of[self.below(of.len())]
    }

    /// Up to `most` of these.
    pub fn some<T: Clone>(&mut self, of: &[T], most: usize) -> Vec<T> {
        let percent = [5, 30, 100][self.below(3)];
        let mut out: Vec<T> = of
            .iter()
            .filter(|_| self.chance(percent))
            .cloned()
            .collect();
        out.truncate(most);
        out
    }
}

const SENT: [&str; 14] = [
    "UID STORE",
    "UID MOVE",
    "UID COPY",
    "UID EXPUNGE",
    "APPEND",
    "UID FETCH",
    "SELECT",
    "EXAMINE",
    "CREATE",
    "RENAME",
    "DELETE",
    "This is number",
    "AUTHENTICATE",
    "LIST",
];
const RECEIVED: [&str; 12] = [
    " OK",
    "FETCH (",
    "COPYUID",
    "APPENDUID",
    "VANISHED",
    "EXPUNGE",
    "EXISTS",
    "+ ",
    "STATUS",
    "BODYSTRUCTURE",
    "\r\n\r\n",
    "SEARCH",
];

/// At some byte, or somewhere near a word.
fn fault(r: &mut Random) -> Fault {
    let fault = match r.below(4) {
        0 => Fault::after_bytes(Side::Client, r.below(3000) as u64),
        1 => Fault::after_bytes(Side::Server, r.below(12_000) as u64),
        2 => Fault::after_text(Side::Client, r.pick(&SENT)).then_bytes(r.below(80) as u64),
        _ => {
            let n = 1 + r.below(6) as u32;
            Fault::after_text(Side::Server, r.pick(&RECEIVED))
                .occurrence(n)
                .then_bytes(r.below(80) as u64)
        }
    };
    if r.chance(40) { fault.reset() } else { fault }
}

/// The number in a Message-ID.
pub fn number(message_id: &str) -> usize {
    message_id
        .trim_start_matches("message-")
        .trim_end_matches("@example.org")
        .parse()
        .expect("one of ours")
}

/// `usual`, unless `PR_IMAP_SEEDS=from..to` says which.
pub fn seeds(usual: std::ops::Range<u64>) -> std::ops::Range<u64> {
    let Ok(text) = std::env::var("PR_IMAP_SEEDS") else {
        return usual;
    };
    let (from, to) = text.split_once("..").expect("PR_IMAP_SEEDS=from..to");
    from.parse().unwrap()..to.parse().unwrap()
}

/// Our program behind a network that fails.
pub struct Shaky<'a> {
    lag: &'a Lag,
    pub client: Client,
    /// The row each message had when we saw it first.
    rows: BTreeMap<usize, u64>,
}

impl<'a> Shaky<'a> {
    pub fn new(lag: &'a Lag, client: Client) -> Self {
        Self {
            lag,
            client,
            rows: BTreeMap::new(),
        }
    }

    /// Calls the provider, perhaps with an interruption. `None` if it was interrupted.
    pub async fn attempt<T>(
        &self,
        r: &mut Random,
        trouble: bool,
        call: impl Future<Output = Result<T>>,
    ) -> Result<Option<T>> {
        if !trouble {
            return call.await.map(Some);
        }
        let result = if r.chance(25) {
            // Nobody waits for the end.
            let time = Duration::from_micros(r.below(60_000) as u64);
            let late = |_| Err(Error::timeout("dropped by the test"));
            tokio::time::timeout(time, call).await.unwrap_or_else(late)
        } else {
            self.lag.inject(fault(r));
            let result = call.await;
            self.lag.clear_faults();
            result
        };
        match result {
            Err(e) if matches!(e.kind, ErrorKind::Network | ErrorKind::Timeout) => Ok(None),
            other => other.map(Some),
        }
    }

    pub async fn sync(&mut self, r: &mut Random, id: &str, trouble: bool) {
        let Some(scope) = self.client.known_scopes().into_iter().find(|s| s.id == id) else {
            return;
        };
        let store = self.client.store.clone();
        let mut own_problems = 0;
        for round in 0..50 {
            let context = store.context(id);
            let call = self.client.provider.sync(&scope, &context);
            match self.attempt(r, trouble && round < 3, call).await {
                Ok(Some(report)) if !report.more => break,
                Ok(_) => {}
                Err(e) if e.kind == ErrorKind::StateExpired => store.reset(id),
                Err(e) if e.kind == ErrorKind::NotFound => return,
                // Now and then Dovecot stumbles over what others do at the same moment. The program tries again later.
                Err(e) if own_problems < 3 && says_server_bug(&e) => {
                    own_problems += 1;
                    eprintln!("sync of {id}: {e} {:?}", e.detail);
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                Err(e) => panic!("sync of {id}: {e} {:?}", e.detail),
            }
            assert!(round < 49, "sync of {id} does not end");
        }
        let context = store.context(id);
        let call = self.client.provider.backfill(&scope, &context);
        match self.attempt(r, trouble, call).await {
            Err(e) if e.kind != ErrorKind::NotFound && e.kind != ErrorKind::StateExpired => {
                panic!("backfill of {id}: {e} {:?}", e.detail)
            }
            _ => {}
        }
    }

    pub async fn list(&self, r: &mut Random, trouble: bool) {
        for round in 0.. {
            let call = self.client.provider.list_mailboxes();
            if let Some(list) = self
                .attempt(r, trouble && round < 3, call)
                .await
                .expect("a list")
            {
                return self.client.store.set_mailboxes(list);
            }
        }
    }

    /// The list and all scopes, as after a reconnect.
    pub async fn catch_up(&mut self, r: &mut Random, trouble: bool) {
        self.list(r, trouble).await;
        for scope in self.client.known_scopes() {
            self.sync(r, &scope.id, trouble).await;
        }
        self.remember();
    }

    fn remember(&mut self) {
        let store = self.client.store.lock();
        for (id, row) in store.rows.iter().filter(|(_, row)| row.at.is_some()) {
            self.rows
                .entry(number(row.message_id.as_deref().unwrap()))
                .or_insert(*id);
        }
    }

    /// Where the store has this message.
    pub fn at(&self, n: usize, folder: Option<&str>) -> Option<RemoteRef> {
        let store = self.client.store.lock();
        let mut places = store
            .places
            .iter()
            .filter(|(_, id)| store.rows[id].message_id.as_deref() == Some(&id_of(n)));
        let found = places.find(|((m, ..), _)| folder.is_none_or(|f| f == m));
        found.map(|((mailbox, uidvalidity, uid), _)| RemoteRef::Uid {
            mailbox: mailbox.clone(),
            uidvalidity: *uidvalidity,
            uid: *uid,
        })
    }

    /// Panics if one of these messages has another row than it had in the beginning, or several.
    pub fn check_rows<'n>(&self, numbers: impl IntoIterator<Item = &'n usize>) {
        for n in numbers {
            let found = self.client.store.find(&id_of(*n));
            let ids: Vec<u64> = found.iter().map(|(id, _)| *id).collect();
            let first = self.rows.get(n).copied();
            assert_eq!(ids, [first.unwrap_or(ids[0])], "the row of message {n}");
        }
    }
}

/// The server has an error of its own, and refers to its log.
fn says_server_bug(e: &Error) -> bool {
    e.kind == ErrorKind::Protocol
        && e.detail
            .as_deref()
            .is_some_and(|d| d.starts_with("Internal error occurred"))
}
