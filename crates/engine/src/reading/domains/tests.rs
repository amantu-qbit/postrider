use super::lists::{CHEAP, COMMON, FREEMAIL, HOSTS};
use super::*;

#[test]
fn the_registered_part_of_a_domain() {
    for (domain, expected) in [
        ("example.com", "example.com"),
        ("mail.example.com", "example.com"),
        ("a.b.c.example.com", "example.com"),
        ("example.co.uk", "example.co.uk"),
        ("news.example.co.uk", "example.co.uk"),
        ("deep.news.example.com.au", "example.com.au"),
        ("co.uk", "co.uk"),
        ("web.de", "web.de"),
        ("mailer.web.de", "web.de"),
        ("web.co.id", "web.co.id"),
        ("shop.web.tr", "shop.web.tr"),
        ("contoso.onmicrosoft.com", "contoso.onmicrosoft.com"),
        ("mail.contoso.onmicrosoft.com", "contoso.onmicrosoft.com"),
        ("onmicrosoft.com", "onmicrosoft.com"),
        ("a.b.blog.wordpress.com", "blog.wordpress.com"),
        ("www.somebody.github.io", "somebody.github.io"),
        ("github.io", "github.io"),
        ("mail.city.kawasaki.jp", "city.kawasaki.jp"),
        ("mail.müller.de", "müller.de"),
        ("mail.xn--mller-kva.de", "xn--mller-kva.de"),
        ("a..b", ".b"),
        ("localhost", "localhost"),
        ("[192.0.2.1]", "[192.0.2.1]"),
        ("", ""),
        (".", "."),
        ("..", ".."),
    ] {
        assert_eq!(registered(domain), expected, "{domain}");
    }
}

#[test]
fn the_domain_of_an_address() {
    assert_eq!(of("Anna@Example.COM.").as_deref(), Some("example.com"));
    assert_eq!(of("\"a@b\"@example.com").as_deref(), Some("example.com"));
    assert_eq!(of("nobody"), None);
    assert_eq!(of("nobody@"), None);
}

#[test]
fn the_lists_are_in_order() {
    for list in [FREEMAIL, CHEAP, COMMON, HOSTS] {
        assert!(list.is_sorted(), "{list:?}");
    }
    assert!(is_freemail("gmail.com") && !is_freemail("example.com"));
}

fn mistaken<'a>(known: &'a Neighbourhood, domain: &str) -> Option<&'a str> {
    known.mistaken_for(domain)
}

#[test]
fn imitations_are_noticed() {
    let known = Neighbourhood::new(
        [
            "paypal.com",
            "amazon.de",
            "mail.microsoft.com",
            "gmail.com",
            "dhl.de",
            "sparkasse-koelnbonn.de",
            "apple.com",
            "hartmann-bau.de",
            "n26.com",
            "northwind.example",
            "acme-industries.com",
            "github.com",
            "paypal.org",
        ]
        .into_iter(),
    );
    for (domain, resembles) in [
        // Letters that look alike.
        ("paypa1.com", "paypal.com"),
        ("paypai.com", "paypal.com"),
        ("rnicrosoft.com", "microsoft.com"),
        ("micros0ft.com", "microsoft.com"),
        ("amaz0n.de", "amazon.de"),
        ("mail.gmai1.com", "gmail.com"),
        ("xn--pypal-4ve.com", "paypal.com"),
        ("аррӏе.com", "apple.com"),
        ("n2б.com", "n26.com"),
        // One letter.
        ("paypall.com", "paypal.com"),
        ("payal.com", "paypal.com"),
        ("papyal.com", "paypal.com"),
        ("papyal.org", "paypal.org"),
        ("amazom.de", "amazon.de"),
        ("mircosoft.com", "microsoft.com"),
        ("hartman-bau.de", "hartmann-bau.de"),
        ("hartmann-bau.top", "hartmann-bau.de"),
        ("acme-industrles.com", "acme-industries.com"),
        ("gmial.com", "gmail.com"),
        ("githab.com", "github.com"),
        // Another ending.
        ("paypal.co", "paypal.com"),
        ("secure.paypal.info", "paypal.com"),
        ("apple.support", "apple.com"),
        ("northwind.top", "northwind.example"),
        // The name in a longer one.
        ("paypal-support.com", "paypal.com"),
        ("secure-login-paypal.com", "paypal.com"),
        ("paypalsecurity.com", "paypal.com"),
        ("paypal.com.account-check.ru", "paypal.com"),
        ("mail.paypal.com.example.net", "paypal.com"),
        ("paypal-com.info", "paypal.com"),
        ("my-paypal-com-login.info", "paypal.com"),
        ("dhl-paket.top", "dhl.de"),
        ("konto-n26.com", "n26.com"),
    ] {
        assert_eq!(mistaken(&known, domain), Some(resembles), "{domain}");
    }
}

#[test]
fn neighbours_are_left_alone() {
    let known = Neighbourhood::new(
        [
            "paypal.com",
            "amazon.com",
            "siemens.com",
            "gmail.com",
            "gmx.de",
            "web.de",
            "aol.com",
            "post.at",
            "mail.de",
            "mueller.de",
            "hoffmann.de",
            "uni-koeln.de",
            "sparkasse-koelnbonn.de",
            "apple.com",
            "google.com",
            "visa.com",
            "studio1.de",
            "acme.com",
            "bank.com",
            "facebook.com",
            "example.co.uk",
            "live.com",
            "dkb.de",
            "office.com",
            "comcast.com",
            "mozilla.org",
            "zoom.us",
            "chase.com",
            "ing.de",
            "otto.de",
            "dell.com",
            "meta.com",
        ]
        .into_iter(),
    );
    for domain in [
        // The same, and what is below it.
        "paypal.com",
        "service.paypal.com",
        "e.siemens.com",
        "shop.example.co.uk",
        // Endings of the same company.
        "siemens.de",
        "amazon.de",
        "amazon.co.uk",
        "google.de",
        "apple.eu",
        "mozilla.com",
        "comcast.net",
        "acme.io",
        // Others who have a similar name.
        "bol.com",
        "mall.de",
        "olive.com",
        "vista.com",
        "studio2.de",
        "studio.de",
        "poste.it",
        "postbank.de",
        "ample.com",
        "uni-bonn.de",
        "uni-koblenz.de",
        "sparkasse-dortmund.de",
        "berliner-sparkasse.de",
        "doom.us",
        "chaser.com",
        "king.de",
        "lotto.de",
        "bell.com",
        "beta.com",
        "dkv.de",
        "chess.com",
        "acne.com",
        "wing.de",
        // Mail for everybody.
        "ymail.com",
        "mail.com",
        "email.com",
        "googlemail.com",
        "gmx.net",
        "gmx.at",
        "yahoo.com",
        "me.com",
        "live.de",
        // Names of one company that contain another of its names, or a common word.
        "facebookmail.com",
        "amazonses.com",
        "applemusic.com",
        "googlegroups.com",
        "bankofamerica.com",
        "paypal-communication.com",
        "siemens-energy.com",
        "siemens-healthineers.com",
        "acmegroup.com",
        "webhosting.de",
        "mailchimp.com",
        "post-service.at",
        "office-discount.de",
        // The way services give customers a name of their own.
        "acme.zendesk.com",
        "acme.sharepoint.com",
        "siemens.onmicrosoft.com",
        "paypal.mailgun.org",
        // The same name, spelled in the two usual ways.
        "müller.de",
        "xn--mller-kva.de",
        // Nothing to compare.
        "localhost",
        "[192.0.2.7]",
        "",
        "com",
        "a.b",
    ] {
        assert_eq!(mistaken(&known, domain), None, "{domain}");
    }
}

#[test]
fn nothing_a_stranger_writes_makes_it_fail_or_take_long() {
    let known = Neighbourhood::new(
        (0..5000)
            .map(|i| format!("company-number-{i}.com"))
            .collect::<Vec<_>>()
            .iter()
            .map(String::as_str),
    );
    let long = "x".repeat(100_000);
    let dots = ".".repeat(10_000);
    let parts = "paypal.com.".repeat(80);
    let started = std::time::Instant::now();
    for domain in [
        long.as_str(),
        &dots,
        &parts,
        "xn--",
        "xn--\u{fffd}.com",
        "\u{202e}moc.lapyap",
        "ｐａｙｐａｌ.com",
        "-",
        "a-.b",
        "🙂.com",
    ] {
        let _ = known.mistaken_for(domain);
        let _ = registered(domain);
    }
    // It is a tenth of that, unless the computer has a lot to do.
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
}
