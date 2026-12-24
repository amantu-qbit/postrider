//! The scenarios on servers that differ in everything the documentation leaves open.

mod support;

use pr_ews::mock::{Offer, Quirks, SyncOrder};
use support::{User, mock, scenarios, sending};

/// Lists are given out in small pieces and in the other direction, and folders tell little about
/// themselves.
fn sparing(quirks: &mut Quirks, user: &mut support::Quirks) {
    quirks.sync_order = SyncOrder::OldestFirst;
    quirks.sync_page = 40;
    quirks.empty_sync_pages = true;
    quirks.list_page = 60;
    quirks.folder_page = 10;
    quirks.no_folder_times = true;
    quirks.no_folder_names = true;
    quirks.no_folder_removal = true;
    quirks.no_chunks = true;
    quirks.bcc_in_mime = true;
    quirks.no_search_key = true;
    user.no_search_key = true;
    user.folders_say_little = true;
    user.folders_go_to_the_bin = true;
}

/// Changes come in no order and more than once, messages lack what they can lack, and every request
/// has to sign in.
fn unruly(quirks: &mut Quirks, user: &mut support::Quirks) {
    quirks.sync_order = SyncOrder::Shuffled;
    quirks.sync_page = 100;
    quirks.repeating_sync_pages = true;
    quirks.reading_is_a_change = true;
    quirks.needs_change_key = true;
    quirks.no_preview = true;
    quirks.no_header_lines = true;
    quirks.nothing_is_inline = true;
    quirks.forgets_sign_in = true;
    user.no_preview = true;
    user.nothing_is_inline = true;
}

/// Exchange 2013 before its first service pack, behind something that closes connections.
fn old(quirks: &mut Quirks, _: &mut support::Quirks) {
    quirks.version = [15, 0, 516, 32];
    quirks.offers = vec![Offer::Basic];
    quirks.requests_per_connection = Some(7);
    quirks.no_gzip = true;
}

async fn start(
    names: &[&str],
    profile: fn(&mut Quirks, &mut support::Quirks),
) -> (pr_ews::mock::EwsServer, Vec<User>) {
    let server = mock::start().await;
    let mut users: Vec<User> = names.iter().map(|name| mock::user(&server, name)).collect();
    for user in &mut users {
        server.quirks(|quirks| profile(quirks, &mut user.quirks));
    }
    (server, users)
}

macro_rules! scenarios {
    ($profile:ident) => {
        mod $profile {
            use super::*;
            scenarios! { $profile:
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

            #[tokio::test]
            async fn exactly_the_envelope_gets_a_copy() {
                let (server, users) = start(&["anna", "bert", "carl"], $profile).await;
                sending::exactly_the_envelope_gets_a_copy([&users[0], &users[1], &users[2]]).await;
                mock::check(&server);
            }
        }
    };
    ($profile:ident: $($name:ident)*) => {$(
        #[tokio::test]
        async fn $name() {
            let (server, users) = start(&["anna"], $profile).await;
            scenarios::$name(&users[0]).await;
            mock::check(&server);
        }
    )*};
}

scenarios!(sparing);
scenarios!(unruly);
scenarios!(old);
