//! Sorts mail into the tabs of the inbox by its header.

use pr_types::{Category, MessageHeaders};

/// Domains from which people are told what happens in a network.
const SOCIAL: &[&str] = &[
    "facebookmail.com",
    "facebook.com",
    "instagram.com",
    "threads.net",
    "twitter.com",
    "x.com",
    "linkedin.com",
    "xing.com",
    "pinterest.com",
    "tiktok.com",
    "snapchat.com",
    "reddit.com",
    "redditmail.com",
    "tumblr.com",
    "quora.com",
    "youtube.com",
    "discord.com",
    "discordapp.com",
    "nextdoor.com",
    "nextdoor.de",
    "meetup.com",
    "vk.com",
    "ok.ru",
    "weibo.com",
    "bsky.app",
    "mastodon.social",
    "strava.com",
    "flickr.com",
    "vimeo.com",
    "twitch.tv",
    "last.fm",
    "academia-mail.com",
    "researchgate.net",
    "researchgatemail.net",
    "tinder.com",
    "bumble.com",
    "couchsurfing.org",
    "goodreads.com",
    "deviantart.com",
    "myspace.com",
    "stayfriends.de",
];

/// Services that write to a list, but where nobody discusses anything.
const TOOLS: &[&str] = &[
    "github.com",
    "gitlab.com",
    "bitbucket.org",
    "atlassian.net",
    "atlassian.com",
    "sentry.io",
    "travis-ci.com",
    "travis-ci.org",
    "circleci.com",
    "launchpad.net",
    "phabricator.com",
    "trello.com",
    "asana.com",
    "notion.so",
    "slack.com",
    "zendesk.com",
    "stripe.com",
    "paypal.com",
];

/// First parts of addresses that nobody reads.
const ROBOTS: &[&str] = &[
    "noreply",
    "donotreply",
    "notreply",
    "neverreply",
    "nepasrepondre",
    "nichtantworten",
    "keineantwort",
    "norespond",
    "noresponder",
    "notification",
    "notifications",
    "notify",
    "notifier",
    "alert",
    "alerts",
    "automated",
    "automailer",
    "autoresponse",
    "bot",
    "robot",
    "daemon",
    "cron",
    "monitoring",
    "receipt",
    "receipts",
    "invoice",
    "invoices",
    "orderconfirmation",
    "verify",
    "verification",
    "accountsecurity",
    "securityalert",
    "statement",
    "statements",
    "reminder",
    "reminders",
];

/// First parts behind which there can be a person, but not one who advertises.
const DESKS: &[&str] = &[
    "billing",
    "rechnung",
    "rechnungen",
    "orders",
    "bestellung",
    "bestellungen",
    "shipping",
    "shipment",
    "versand",
    "tracking",
    "delivery",
    "confirmation",
    "confirm",
    "bestaetigung",
    "ticket",
    "tickets",
    "booking",
    "bookings",
    "reservation",
    "reservations",
    "system",
    "service",
    "services",
    "security",
];

/// Words in subjects of mail that is about something the user did, and not about something to buy.
const TRANSACTIONS: &[&str] = &[
    "invoice",
    "receipt",
    "your order",
    "order confirmation",
    "has shipped",
    "shipped",
    "out for delivery",
    "delivered",
    "tracking number",
    "password",
    "verification code",
    "verify your",
    "security alert",
    "sign-in",
    "new login",
    "log-in",
    "account statement",
    "payment",
    "refund",
    "appointment",
    "itinerary",
    "boarding pass",
    "reservation",
    "booking confirmation",
    "subscription confirmation",
    "terms of service",
    "privacy policy",
    "rechnung",
    "bestellung",
    "lieferung",
    "versandt",
    "zugestellt",
    "passwort",
    "zahlung",
    "kontoauszug",
    "buchung",
    "termin",
    "bestätigung",
    "facture",
    "commande",
    "livraison",
    "mot de passe",
    "paiement",
    "réservation",
    "factura",
    "pedido",
    "envío",
    "contraseña",
    "pago",
    "reserva",
    "fattura",
    "ordine",
    "spedizione",
    "pagamento",
    "factuur",
    "bestelling",
    "fatura",
    "senha",
];

/// Which tab a message belongs to. When in doubt, it is `Primary`: a letter that is overlooked in
/// another tab costs more than an advertisement among the letters.
pub fn classify(headers: &MessageHeaders) -> Category {
    let Some(from) = headers.from.first() else {
        return Category::Primary;
    };
    let Some((local, domain)) = from.email.rsplit_once('@') else {
        return Category::Primary;
    };
    let domain = domain.to_lowercase();
    let is_robot = is_robot(local);
    let is_in = |list: &[&str]| {
        list.iter()
            .any(|d| domain == *d || domain.strip_suffix(d).is_some_and(|h| h.ends_with('.')))
    };
    let is_bulk = headers.bulk || headers.list_id.is_some() || !headers.list_unsubscribe.is_empty();
    let is_transaction =
        is_robot || is_one_of(DESKS, local) || has_transaction_words(&headers.subject);

    // People who work there have addresses in the same domain.
    if is_in(SOCIAL) && (is_bulk || is_robot || headers.auto_submitted) {
        return Category::Social;
    }
    if is_in(TOOLS) && (is_bulk || is_robot || headers.auto_submitted) {
        return Category::Updates;
    }
    // Newsletters have an id as well, but only a discussion has an address to write to.
    if headers.list_post {
        return Category::Forums;
    }
    if !headers.list_unsubscribe.is_empty() || headers.bulk {
        return if is_transaction {
            Category::Updates
        } else {
            Category::Promotions
        };
    }
    if headers.list_id.is_some() {
        return if is_transaction {
            Category::Updates
        } else {
            Category::Forums
        };
    }
    // Bounces and vacation notes are answers to something the user has written.
    if is_robot && headers.in_reply_to.is_empty() {
        return Category::Updates;
    }
    Category::Primary
}

/// `no-reply+123` becomes `noreply`, and so does `No_Reply`.
fn joined(local: &str) -> String {
    let name = local.split('+').next().unwrap_or_default();
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn is_one_of(list: &[&str], local: &str) -> bool {
    list.contains(&joined(local).as_str())
}

fn is_robot(local: &str) -> bool {
    let name = joined(local);
    let words = || local.split(['-', '_', '.', '+']).map(str::to_lowercase);
    is_one_of(ROBOTS, local)
        || ["noreply", "donotreply", "nepasrepondre"]
            .iter()
            .any(|r| name.starts_with(r) || name.ends_with(r))
        || words().any(|w| matches!(w.as_str(), "notification" | "notifications"))
}

fn has_transaction_words(subject: &str) -> bool {
    let subject = subject.to_lowercase();
    TRANSACTIONS.iter().any(|w| {
        // As a whole word at the beginning, so that `reservation` finds `reservations`, but
        // `pago` not `Pagoda`. Short ones have to be whole.
        subject.match_indices(w).any(|(i, _)| {
            let before = subject.get(..i).and_then(|s| s.chars().next_back());
            let after = subject.get(i + w.len()..).and_then(|s| s.chars().next());
            let is_end = after.is_none_or(|c| !c.is_alphanumeric());
            before.is_none_or(|c| !c.is_alphanumeric()) && (is_end || w.len() > 6)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_headers;

    #[test]
    fn tabs() {
        use Category::{Forums, Primary, Promotions, Social, Updates};
        const UNSUB: &str = "List-Unsubscribe: <https://x.org/u>\r\n";
        let cases = [
            (Primary, "From: Ann <ann@example.org>\r\nSubject: Lunch?\r\n".to_owned()),
            (Primary, "From: Ann <ann@example.org>\r\nSubject: Your invoice\r\n".into()),
            (Primary, "From: Mail Delivery System <MAILER-DAEMON@x.org>\r\nAuto-Submitted: auto-replied\r\nSubject: Undelivered\r\n".into()),
            (Primary, "From: ann@example.org\r\nAuto-Submitted: auto-replied\r\nIn-Reply-To: <1@me>\r\nSubject: Out of office\r\n".into()),
            (Primary, "From: support@shop.example\r\nIn-Reply-To: <1@me>\r\nSubject: Re: Broken lamp\r\n".into()),
            (Primary, "From: noreply@bank.example\r\nIn-Reply-To: <1@me>\r\nSubject: Re: Question\r\n".into()),
            (Primary, "Subject: nobody\r\n".into()),
            (Primary, "From: undisclosed\r\n".into()),
            (Primary, "From: Jane <jane@linkedin.com>\r\nSubject: Your application\r\n".into()),
            (Social, format!("From: LinkedIn <messages-noreply@linkedin.com>\r\n{UNSUB}")),
            (Social, format!("From: Facebook <notification+x@facebookmail.com>\r\n{UNSUB}")),
            (Social, "From: YouTube <noreply@youtube.com>\r\nSubject: New video\r\n".into()),
            (Primary, "From: Landlord <billing@home.example>\r\nSubject: A question\r\n".into()),
            (Updates, format!("From: Shop <Service@shop.example>\r\nSubject: Hello\r\n{UNSUB}")),
            (Promotions, format!("From: Shop <news@shop.example>\r\nSubject: 50% off everything\r\n{UNSUB}")),
            (Promotions, format!("From: Shop <news@shop.example>\r\nList-Id: <1.list-id.mcsv.net>\r\nSubject: New arrivals\r\n{UNSUB}")),
            (Promotions, format!("From: newsletter@facebook.com.shop.example\r\nSubject: Trip to the Pagoda\r\n{UNSUB}")),
            (Promotions, "From: a@b.example\r\nPrecedence: bulk\r\nSubject: Sale\r\n".into()),
            (Updates, format!("From: Shop <news@shop.example>\r\nSubject: Your order 1234 has shipped\r\n{UNSUB}")),
            (Updates, format!("From: Shop <news@shop.example>\r\nSubject: Ihre Rechnung Nr. 5\r\n{UNSUB}")),
            (Updates, "From: Bank <no-reply@bank.example>\r\nSubject: New statement\r\n".into()),
            (Updates, "From: Bank <mail-noreply+123@bank.example>\r\nSubject: Hello\r\n".into()),
            (Updates, format!("From: Ann <notifications@github.com>\r\nList-Id: repo <repo.owner.github.com>\r\nList-Post: <mailto:reply@reply.github.com>\r\n{UNSUB}")),
            (Forums, format!("From: Ann <ann@example.org>\r\nList-Id: <dev.lists.example>\r\nList-Post: <mailto:dev@lists.example>\r\nPrecedence: list\r\nSubject: [dev] payment API\r\n{UNSUB}")),
            (Forums, "From: Ann <ann@example.org>\r\nList-Id: <chess.example>\r\nSubject: Next game\r\n".into()),
        ];
        for (want, raw) in cases {
            assert_eq!(
                classify(&parse_headers(format!("{raw}\r\n").as_bytes())),
                want,
                "{raw}"
            );
        }
    }

    #[test]
    fn lists_are_in_the_form_they_are_compared_in() {
        for list in [SOCIAL, TOOLS, ROBOTS, DESKS, TRANSACTIONS] {
            for w in list {
                assert_eq!(w.to_lowercase(), *w);
                assert!(!w.starts_with(['.', ' ']) && !w.ends_with(['.', ' ']));
            }
        }
        assert!(
            ROBOTS
                .iter()
                .chain(DESKS)
                .all(|r| r.chars().all(char::is_alphanumeric))
        );
    }
}
