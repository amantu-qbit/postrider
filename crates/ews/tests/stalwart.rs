//! Against Stalwart, a server by other people again, who make theirs work with Outlook for Mac, Apple
//! Mail and Thunderbird.

mod support;

use support::stalwart::Stalwart;
use support::{scenarios, sending, two_clients};

macro_rules! scenarios {
    ($($name:ident)*) => {$(
        #[tokio::test]
        async fn $name() {
            let Some(stalwart) = Stalwart::find().await else {
                return;
            };
            scenarios::$name(&stalwart.user(stringify!($name).split('_').next().unwrap())).await;
        }
    )*};
}

scenarios! {
    everything_that_arrives_is_synchronised
    flags_are_set_and_removed
    labels_come_and_go
    messages_move
    messages_are_copied_once
    deleted_is_deleted
    messages_are_stored
    drafts_keep_their_hidden_recipients
    folders_are_managed
    contents_are_fetched
    news_come_by_themselves
    only_what_has_changed_is_synchronised
    a_large_folder_shows_the_newest_first
    only_the_wanted_time_is_synchronised
    an_interrupted_sync_goes_on
    the_server_searches
    the_owner_is_away
}

macro_rules! between_three {
    ($($name:ident)*) => {$(
        #[tokio::test]
        async fn $name() {
            let Some(stalwart) = Stalwart::find().await else {
                return;
            };
            let users = ["anna", "bert", "carl"].map(|name| stalwart.user(name));
            sending::$name([&users[0], &users[1], &users[2]]).await;
        }
    )*};
}

between_three! {
    exactly_the_envelope_gets_a_copy
    what_cannot_be_sent_is_refused
    nothing_is_sent_twice
}

#[tokio::test]
async fn two_clients_and_a_bad_line() {
    let Some(stalwart) = Stalwart::find().await else {
        return;
    };
    two_clients::two_clients_and_a_bad_line(&stalwart.user("two")).await;
}
