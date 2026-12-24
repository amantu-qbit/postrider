//! Against a server that does what real ones do, and worse.

mod arrival;
#[path = "../common/mod.rs"]
mod common;
mod hostile;
mod manners;
mod reading;
mod removal;

use common::*;
use pr_net::{NetContext, NetOptions};
use pr_pop3::Pop3Provider;
use pr_types::{Credential, StaticCredential};
use std::sync::Arc;

fn provider(port: u16) -> Pop3Provider {
    let net = NetContext::new(NetOptions::default()).unwrap();
    let password = Credential::Password("good".into());
    Pop3Provider::new(net, plain(port), Arc::new(StaticCredential(password)))
}

fn sorted(mut raws: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    raws.sort();
    raws
}

const ALL_IDS: [Ids; 6] = [
    Ids::Unique,
    Ids::Content,
    Ids::Numbers,
    Ids::Fresh,
    Ids::Moved(0),
    Ids::Unsupported,
];

/// Servers with all kinds of ids and abilities.
fn servers() -> Vec<Behaviour> {
    let mut all = Vec::new();
    for ids in ALL_IDS {
        let usual = Behaviour {
            ids,
            ..Behaviour::default()
        };
        let mut slow = usual.clone();
        slow.capabilities = Some(vec!["TOP", "UIDL", "SASL PLAIN"]);
        let mut old = usual.clone();
        old.capabilities = None;
        let mut poor = usual.clone();
        poor.capabilities = Some(vec!["USER"]);
        poor.top = false;
        let mut liar = usual.clone();
        liar.top = false;
        all.extend([usual, slow, old, poor, liar]);
    }
    all
}

/// Half of the time the next connections break somewhere.
fn cut(server: &Popd, dice: &mut Dice) -> Option<(Side, usize)> {
    let side = [Side::Client, Side::Server][dice.below(2)];
    let most = [20, 200, 2000, 20_000][dice.below(4)];
    let cut = (dice.below(2) == 0).then(|| (side, dice.below(most)));
    server.change(|b| b.cut = cut);
    cut
}
