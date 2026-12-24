//! Our script on real servers, alone and among those of others.

mod common;

use common::{SERVERS, client, folders, mail, places, rule};
use pr_sieve::{Action, Condition, Rule, Text};
use pr_testbed::{Server, Testbed, User, imap::encode_name};
use pr_types::ErrorKind;
use std::collections::BTreeSet;

/// What the webmail Roundcube writes.
const ROUNDCUBE: &str = "require [\"fileinto\"];\r\n# rule:[Lists]\r\n\
    if allof (header :contains \"subject\" \"list\")\r\n{\r\n\tfileinto \"Lists\";\r\n}\r\n\
    # rule:[Everything]\r\nif allof (header :contains \"subject\" \"both\")\r\n{\r\n\tfileinto \"Lists\";\r\n\tstop;\r\n}\r\n";

fn rules() -> Vec<Rule> {
    vec![
        rule(
            "1",
            Condition::subject("invoice"),
            &[Action::File("Bills".into()), Action::star()],
        ),
        rule(
            "2",
            Condition::subject("both"),
            &[Action::File("Bills".into())],
        ),
        rule(
            "3",
            Condition::OnlyHere("what is important".into()),
            &[Action::mark_read()],
        ),
    ]
}

fn deliver(tb: &Testbed, user: &User, subjects: &[&str]) {
    let mails: Vec<String> = subjects
        .iter()
        .map(|s| mail(s, "a@example.org", &user.name, &format!("A {s}")))
        .collect();
    tb.deliver_all(user, mails.iter().map(|m| m.as_bytes()));
}

fn active(tb: &Testbed, user: &User, scripts: &[pr_sieve::Script]) -> Option<String> {
    let active = scripts.iter().find(|s| s.active).map(|s| s.name.clone());
    if user.server == Server::Full {
        assert_eq!(tb.active_sieve_script(user), active);
    }
    active
}

#[tokio::test(flavor = "multi_thread")]
async fn alone() {
    let Some(tb) = Testbed::get() else { return };
    for server in SERVERS {
        let user = tb.user_on(server, "alone");
        tb.imap(&user).create("Bills");
        let client = client(&tb, &user);
        let nothing = client.filters().await.unwrap();
        assert_eq!(
            (nothing.rules.len(), nothing.version, nothing.applied),
            (0, None, false)
        );
        assert!(nothing.capabilities.has("fileinto") && nothing.problem.is_none());

        let installed = client.set_rules(&rules(), None).await.unwrap();
        let on_server: Vec<bool> = installed.outcomes.iter().map(|o| o.on_server).collect();
        assert_eq!(on_server, [true, true, false], "{installed:?}");
        assert_eq!(installed.problem, None);
        let note = installed.outcomes[2].note.as_deref();
        assert_eq!(note, Some("The server does not know what is important"));
        assert_eq!(
            active(&tb, &user, &client.list().await.unwrap()).as_deref(),
            Some("postrider")
        );

        let found = client.filters().await.unwrap();
        assert_eq!(
            (&found.rules, &found.outcomes),
            (&rules(), &installed.outcomes)
        );
        assert_eq!(found.version, installed.version);
        assert!(found.applied && !found.outdated && found.other.is_none());

        deliver(&tb, &user, &["invoice", "both", "invoices", "other"]);
        let there = places(&tb, &user, 4);
        let starred: BTreeSet<String> = ["\\Flagged".into()].into();
        assert_eq!(there["invoice"], [("Bills".into(), starred)]);
        assert_eq!(there["both"], [("Bills".into(), BTreeSet::new())]);
        assert_eq!(there["invoices"], [("INBOX".into(), BTreeSet::new())]);
        assert_eq!(there["other"], [("INBOX".into(), BTreeSet::new())]);

        // Another computer changes something.
        let other = client
            .set_rules(&rules()[..1], installed.version.as_deref())
            .await
            .unwrap();
        assert_ne!(other.version, installed.version);
        for old in [installed.version.as_deref(), None] {
            let error = client.set_rules(&rules()[1..], old).await.unwrap_err();
            assert_eq!(error.kind, ErrorKind::Conflict);
            // Both had the same idea.
            let same = client.set_rules(&rules()[..1], old).await.unwrap();
            assert_eq!(same, other);
        }
        // A filter that only this computer can apply needs no script that is applied.
        let local = client
            .set_rules(&rules()[2..], other.version.as_deref())
            .await
            .unwrap();
        assert_eq!(active(&tb, &user, &client.list().await.unwrap()), None);
        assert_eq!(client.filters().await.unwrap().rules, rules()[2..]);

        let none = client
            .set_rules(&[], local.version.as_deref())
            .await
            .unwrap();
        assert_eq!(none, pr_sieve::Installed::default());
        assert_eq!(client.list().await.unwrap(), []);
        client.remove().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn next_to_a_webmail() {
    let Some(tb) = Testbed::get() else { return };
    for server in SERVERS {
        let user = tb.user_on(server, "webmail");
        for folder in ["Bills", "Lists"] {
            tb.imap(&user).create(folder);
        }
        let client = client(&tb, &user);
        client.put("managesieve", ROUNDCUBE).await.unwrap();
        client.activate(Some("managesieve")).await.unwrap();
        let before = client.filters().await.unwrap();
        assert_eq!(before.other.as_deref(), Some("Roundcube"));
        assert_eq!((before.applied, before.problem), (false, None));

        // Nothing to do for the server: nothing changes for the webmail.
        let local = client.set_rules(&rules()[2..], None).await.unwrap();
        assert_eq!(
            active(&tb, &user, &client.list().await.unwrap()).as_deref(),
            Some("managesieve")
        );

        let installed = client
            .set_rules(&rules(), local.version.as_deref())
            .await
            .unwrap();
        assert!(installed.outcomes[0].on_server, "{installed:?}");
        let scripts = client.list().await.unwrap();
        assert_eq!(scripts.len(), 2);
        assert_eq!(active(&tb, &user, &scripts).as_deref(), Some("postrider"));
        let after = client.filters().await.unwrap();
        assert_eq!(after.other.as_deref(), Some("Roundcube"));
        assert!(after.applied && !after.outdated && after.problem.is_none());

        // What ours has put away is not theirs any more, everything else is.
        deliver(&tb, &user, &["invoice", "both", "list", "other"]);
        let there = folders(&tb, &user, 4);
        assert_eq!(there["invoice"], ["Bills"]);
        assert_eq!(there["both"], ["Bills"]);
        assert_eq!(there["list"], ["Lists"]);
        assert_eq!(there["other"], ["INBOX"]);

        assert_eq!(client.get("managesieve").await.unwrap(), ROUNDCUBE);
        client.remove().await.unwrap();
        let scripts = client.list().await.unwrap();
        assert_eq!(
            (scripts.len(), active(&tb, &user, &scripts).as_deref()),
            (1, Some("managesieve"))
        );
        deliver(&tb, &user, &["both"]);
        assert_eq!(folders(&tb, &user, 5)["both"], ["Bills", "Lists"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn somebody_changes_ours() {
    let Some(tb) = Testbed::get() else { return };
    for server in SERVERS {
        let user = tb.user_on(server, "changed");
        let client = client(&tb, &user);
        client.put("managesieve", ROUNDCUBE).await.unwrap();
        client.activate(Some("managesieve")).await.unwrap();
        let installed = client.set_rules(&rules(), None).await.unwrap();
        let changed = client.get("postrider").await.unwrap() + "# A comment\r\n";
        client.put("postrider", &changed).await.unwrap();

        let found = client.filters().await.unwrap();
        assert!(found.problem.is_some() && found.applied && found.rules.is_empty());
        assert_eq!(found.other.as_deref(), Some("Roundcube"));
        for version in [None, installed.version.as_deref()] {
            let outcome = client.set_rules(&rules()[1..], version).await.unwrap();
            assert_eq!(outcome.problem, found.problem);
            assert_eq!(outcome.outcomes.len(), 2);
            assert!(
                outcome
                    .outcomes
                    .iter()
                    .all(|o| !o.on_server && o.note == found.problem)
            );
        }
        let vacation = pr_types::Vacation::default();
        let error = client.set_vacation(&vacation, &[]).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Conflict);
        assert_eq!(client.get("postrider").await.unwrap(), changed);

        // The user does not want to keep that.
        client.remove().await.unwrap();
        let scripts = client.list().await.unwrap();
        assert_eq!(active(&tb, &user, &scripts).as_deref(), Some("managesieve"));
        assert_eq!(client.get("postrider-changed-1").await.unwrap(), changed);
        assert_eq!(scripts.len(), 2);
        assert!(
            client
                .set_rules(&rules(), None)
                .await
                .unwrap()
                .problem
                .is_none()
        );
    }
}

/// Somebody who knows Sieve has written `include "postrider";`.
#[tokio::test(flavor = "multi_thread")]
async fn others_can_include_ours() {
    let Some(tb) = Testbed::get() else { return };
    for server in SERVERS {
        let user = tb.user_on(server, "included");
        tb.imap(&user).create("Bills");
        let client = client(&tb, &user);
        let mine = "require [\"include\"];\r\ninclude :personal :optional \"postrider\";\r\n";
        client.put("mine", mine).await.unwrap();
        client.activate(Some("mine")).await.unwrap();
        let installed = client.set_rules(&rules(), None).await.unwrap();
        assert!(installed.outcomes[0].on_server);
        let found = client.filters().await.unwrap();
        assert!(found.applied && !found.outdated);
        assert_eq!(found.other.as_deref(), Some("the script \"mine\""));
        assert_eq!(
            active(&tb, &user, &client.list().await.unwrap()).as_deref(),
            Some("mine")
        );
        deliver(&tb, &user, &["invoice"]);
        assert_eq!(folders(&tb, &user, 1)["invoice"], ["Bills"]);

        // Without rules it is still there, because the other one may need it.
        client
            .set_rules(&[], installed.version.as_deref())
            .await
            .unwrap();
        assert_eq!(client.list().await.unwrap().len(), 2);
        deliver(&tb, &user, &["both"]);
        assert_eq!(folders(&tb, &user, 2)["both"], ["INBOX"]);
    }
}

/// Everything in names of folders and in texts that could mean something to a server.
#[tokio::test(flavor = "multi_thread")]
async fn odd_names() {
    let Some(tb) = Testbed::get() else { return };
    let names = [
        "Entwürfe & Co",
        "a \"b\" \\ c",
        "${folder}",
        "*?%",
        "日本語",
        "{1}",
        "x; stop;",
    ];
    for server in SERVERS {
        let user = tb.user_on(server, "odd");
        let client = client(&tb, &user);
        let mut imap = tb.imap(&user);
        let mut rules = Vec::new();
        for (n, name) in names.iter().enumerate() {
            let id = encode_name(name);
            imap.create(&id);
            let condition = Condition::header(&["Subject"], Text::Part(format!("{n} {name}")));
            rules.push(rule(name, condition, &[Action::File(id)]));
        }
        let missing = Condition::subject("missing");
        rules.push(rule(
            "missing",
            missing,
            &[Action::File("Gone".into()), Action::star()],
        ));
        let installed = client.set_rules(&rules, None).await.unwrap();
        assert!(
            installed.outcomes.iter().all(|o| o.on_server),
            "{installed:?}"
        );
        let mails: Vec<String> = names
            .iter()
            .enumerate()
            .map(|(n, name)| {
                mail(
                    &n.to_string(),
                    "a@example.org",
                    &user.name,
                    &format!("{n} {name}"),
                )
            })
            .chain([mail("missing", "a@example.org", &user.name, "missing")])
            .collect();
        tb.deliver_all(&user, mails.iter().map(|m| m.as_bytes()));
        let there = folders(&tb, &user, mails.len());
        for (n, name) in names.iter().enumerate() {
            assert_eq!(there[&n.to_string()], [*name]);
        }
        // A folder that is gone keeps nothing from working.
        assert_eq!(places(&tb, &user, mails.len())["missing"][0].0, "INBOX");
        assert!(
            places(&tb, &user, mails.len())["missing"][0]
                .1
                .contains("\\Flagged")
        );
    }
}
