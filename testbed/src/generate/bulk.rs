//! Mail that programs send: newsletters, receipts, notifications, invitations and junk.

use super::clients::trace;
use super::files::{self, File, NameStyle};
use super::mime::{Part, Transfer, escape, header, mailbox, unstructured};
use super::people::Person;
use super::rng::Rng;
use super::template::Story;
use super::words;
use crate::time::{self, Civil};
use std::fmt::Write as _;

/// Whoever or whatever sends the message.
pub(super) struct Sender {
    pub name: String,
    pub address: String,
}

impl Sender {
    fn new(name: impl Into<String>, address: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            address: address.into(),
        }
    }
    fn domain(&self) -> &str {
        self.address.rsplit('@').next().unwrap_or("example.org")
    }
}

/// Everything around the text of an automated message.
pub(super) fn envelope(
    sender: &Sender,
    to: &Person,
    subject: &str,
    id: &str,
    date: i64,
    extra: &[(&str, String)],
    rng: &mut Rng,
) -> Vec<u8> {
    let mut head = Vec::with_capacity(4096);
    header(
        &mut head,
        "Return-Path",
        &format!("<bounce-{}@{}>", rng.digits(8), sender.domain()),
    );
    trace(&mut head, rng, sender.domain(), &to.address, date);
    header(
        &mut head,
        "DKIM-Signature",
        &format!(
            "v=1; a=rsa-sha256; c=relaxed/relaxed; d={}; s=s1; t={date};\r\n\th=from:to:subject:date:message-id:mime-version;\r\n\tbh={}=;\r\n\tb={}\r\n\t {}=",
            sender.domain(),
            rng.token(43),
            rng.token(70),
            rng.token(66)
        ),
    );
    header(&mut head, "Date", &time::rfc5322(date, 0));
    header(&mut head, "From", &mailbox(&sender.name, &sender.address));
    header(&mut head, "To", &to.mailbox());
    header(&mut head, "Message-ID", &format!("<{id}>"));
    header(&mut head, "Subject", &unstructured(subject));
    header(&mut head, "MIME-Version", "1.0");
    for (name, value) in extra {
        header(&mut head, name, value);
    }
    head
}

fn both(plain: &str, html: &str, rng: &mut Rng) -> Part {
    let transfer = if rng.chance(0.75) {
        Transfer::QuotedPrintable
    } else {
        Transfer::Base64
    };
    Part::multipart(
        "alternative",
        &format!("--==_mimepart_{}", rng.hex(28)),
        &[
            Part::text("plain", plain, "UTF-8", transfer),
            Part::text("html", html, "UTF-8", transfer),
        ],
    )
}

/// `Tuesday, 1 December`
fn day(date: i64) -> String {
    let c = Civil::new(date, 0);
    format!("{} {} {}", c.weekday_name(), c.day, c.month_name())
}

// Newsletters

struct Paper {
    name: &'static str,
    host: &'static str,
    subjects: &'static str,
    articles: &'static [(&'static str, &'static str)],
}

const PAPERS: &[Paper] = &[
    Paper {
        name: "The Slow Kitchen",
        host: "slow-kitchen.example",
        subjects: "{Five dinners for busy evenings|Soup season is here|What to do with a glut of courgettes|Bread for beginners|[food], and other good ideas for [day]}",
        articles: &[
            (
                "{One pan, five dinners|A week of one-pan dinners}",
                "You need a heavy pan, a lid, and twenty minutes. {We cooked every recipe three times, and the third time with children in the room.|None of these recipes asks you to stir for longer than a minute.}",
            ),
            (
                "How to keep herbs fresh for two weeks",
                "Treat them like flowers: trim the stems, put them in a glass of water and give them a loose hat made from a bag. Basil is the exception and sulks in the fridge.",
            ),
            (
                "{The case for cooking beans from scratch|Beans, properly}",
                "A tin is convenient. A pot of beans that has been simmering all afternoon is something else, and the liquid makes the best soup you will eat this [season].",
            ),
            (
                "Reader question: why does my bread not rise?",
                "Usually it is too cold, and you are too impatient. Put the bowl into the oven with only the light on, and go for a walk. If it still does not move, your yeast has passed away.",
            ),
            (
                "In season now",
                "Leeks, beetroot, pears and the first blood oranges. {Our pear cake needs no butter and is better on the second day.|Roast the beetroot whole and in its skin, then rub the skin off under running water.}",
            ),
            (
                "A visit to [company]",
                "They have been making [thing]s since 1951, and they are not planning to grow. We talked with [someone] about patience, prices, and the smell of a workshop in the morning.",
            ),
        ],
    },
    Paper {
        name: "Byte & Bark",
        host: "byteandbark.example",
        subjects: "{Issue [100-480]: small tools, big ideas|Issue [100-480]: what we learned from an outage|The database that fits in your pocket|Tabs, spaces and other wars}",
        articles: &[
            (
                "{[library] [1-4].0 is out|A first look at [library] [2-5]}",
                "The new version drops support for old compilers and is up to [2-6] times faster in return. The upgrade guide is short, and the maintainers promise that it will be the last breaking change for a while.",
            ),
            (
                "What an outage of nine hours taught us",
                "A certificate expired, the alert went to a mailbox nobody reads, and the person who knew the password was on a boat. An honest report, with a list of things that are different now.",
            ),
            (
                "{You may not need a queue|Boring technology, revisited}",
                "One table, one index and a worker that asks politely every second will carry you further than you think. The author has numbers: [200-900] jobs per second on a machine that costs less than lunch.",
            ),
            (
                "Reading other people's code",
                "Start with the tests. Then find the one file that everybody changes. {The rest is decoration.|After an hour you will know more than the documentation tells you.}",
            ),
            (
                "Tool of the week: [library]",
                "It does one thing, does it well, and fits into a single file. We replaced three scripts with it and nobody has noticed, which is the best review we can give.",
            ),
            (
                "Jobs",
                "[company] in [city] looks for somebody who likes old systems and is kind to new colleagues. [company2] wants to get rid of its last fax machine and needs help.",
            ),
        ],
    },
    Paper {
        name: "Rail & Trail",
        host: "railandtrail.example",
        subjects: "{A long weekend in [city]|Night trains are back|Ten walks that start at a station|[city] in [month]? Yes!}",
        articles: &[
            (
                "{A long weekend in [city]|[city] without a plan}",
                "Arrive in the evening, drop your bags, and walk down to the water. {The best cafe has no sign, look for the blue bicycle.|Tomorrow you can still go to the museum. Today you should get lost.}",
            ),
            (
                "Night trains are back",
                "Three new connections start in [month], among them [city] to [city2]. We tried the cheapest seat and the best bed, and slept equally badly in both. We would do it again tomorrow.",
            ),
            (
                "Walk of the month",
                "Fourteen kilometres, two villages, one ferry. It begins at the station and ends at a bakery, which is how all walks should be built. Good shoes help between November and March.",
            ),
            (
                "What to pack, and what not to",
                "Nobody has ever regretted leaving the third pair of shoes at home. A scarf is a blanket, a pillow and a curtain. And take a pen, for the forms and for the postcards.",
            ),
            (
                "Cheap tickets until [weekday]",
                "[company] sells seats for the whole of [month] from [amount], first come, first served. Reservations are included, bicycles are not.",
            ),
        ],
    },
    Paper {
        name: "Harbour Street Books",
        host: "harbourstreetbooks.example",
        subjects: "{New on our shelves|What we are reading in [month]|An evening with [someone]|Signed copies of [book]}",
        articles: &[
            (
                "[book]",
                "A small town, a letter that arrives forty years late, and a narrator you should not trust. {We read it in one night.|[someone] cried on the bus and recommends doing the same.}",
            ),
            (
                "An evening with [someone] [weekday2]",
                "Reading, conversation and something to drink. Doors open at [evening], seats are few, and the cat will sit on one of them. Please write to us if you would like to come.",
            ),
            (
                "For children who say they do not like reading",
                "Start with [book2]. It has short chapters, terrible jokes and a dog that can drive. It has worked on every child we know.",
            ),
            (
                "{Used books: a new box arrived|From the back room}",
                "Somebody has moved into a smaller flat, and we were allowed to look through the shelves. Travel guides from the sixties, cookbooks with notes in the margins, and a dictionary as heavy as a cat.",
            ),
        ],
    },
    Paper {
        name: "Your City This Week",
        host: "cityweek.example",
        subjects: "{This week in [city]|Your weekend, sorted|Markets, music and a new bridge|Free things to do on [day]}",
        articles: &[
            (
                "The new bridge opens on [day]",
                "After six years of building, two of them planned, you can finally walk from [street] to [street2] without getting your feet wet. There will be speeches. Come after [time], then there will be music instead.",
            ),
            (
                "{Market hall stays open until ten|Night market on [street]}",
                "Every [weekday] in [season], with [food], records, plants and somebody who repairs bicycles while you wait.",
            ),
            (
                "Library: no more fines",
                "Bring back whatever you still have at home, nobody will ask questions. The record so far is a book that was borrowed 31 years ago. It has been read, they say.",
            ),
            (
                "Roadworks on [street]",
                "The buses take a detour through [street2] until the end of [month]. On foot you are faster, and you will pass the bakery.",
            ),
            (
                "Swimming pool: longer hours",
                "From [month] on the pool opens at six in the morning. The water is 26 degrees warm, the changing rooms are not.",
            ),
            (
                "Lost and found",
                "One accordion, two left shoes, and a wedding cake (a photograph is available). Please collect them on [weekday] between 9 and 12.",
            ),
        ],
    },
    Paper {
        name: "Field Notes in Science",
        host: "field-notes.example",
        subjects: "{Why birds do not get lost|The year in small discoveries|What your cat knows about you|How deep is the snow?}",
        articles: &[
            (
                "Why birds do not get lost",
                "They carry at least three compasses and trust the one that disagrees with the others the least. A team in [city] moved a group of young birds by [200-900] kilometres to find out which one that is.",
            ),
            (
                "{Counting trees from space|A map of every tree}",
                "Satellites see the crowns, people know the rest. Volunteers have walked through [30-90] forests to teach a program the difference between a beech and a very ambitious bush.",
            ),
            (
                "The mathematics of queues",
                "The other queue really is faster, most of the time: with three to choose from, two of them are the other one. Supermarkets have known this for decades and put chocolate there.",
            ),
            (
                "What your cat knows about you",
                "More than you would like. It recognises your voice, your steps and the sound of the fridge, and it has decided to show you only the last of the three.",
            ),
            (
                "Numbers",
                "[3-9] million: the number of insects that fly over your head on a warm afternoon. 11: the number of them you notice.",
            ),
        ],
    },
];

const COLORS: &[&str] = &[
    "#1f6f54", "#b3422f", "#224e8f", "#7a3e8e", "#c77700", "#2b2b2b", "#0b7285", "#9c1c4b",
];

/// One issue of a newsletter. The sender depends on `which` alone, like the numbers of a series.
pub(super) fn newsletter(
    seed: u64,
    which: usize,
    owner: &Person,
    date: i64,
    rng: &mut Rng,
) -> Vec<u8> {
    let paper = &PAPERS[which % PAPERS.len()];
    let edition = which / PAPERS.len();
    let mut style = Rng::new(seed, &[0x6e65_7773, which as u64]);
    let color = *style.pick(COLORS);
    let wide = style.chance(0.4);
    let font = *style.pick(&[
        "Georgia,'Times New Roman',serif",
        "Helvetica,Arial,sans-serif",
        "'Trebuchet MS',Verdana,sans-serif",
    ]);
    // More than six subscriptions: the same papers for other cities.
    let name = if edition == 0 {
        paper.name.to_owned()
    } else {
        format!(
            "{} {}",
            paper.name,
            words::list("city").map_or("", |l| l[edition % l.len()])
        )
    };
    let host = if edition == 0 {
        paper.host.to_owned()
    } else {
        format!("e{edition}.{}", paper.host)
    };
    let story = Story::new(rng);
    let subject = {
        let text = story.tell(paper.subjects, rng);
        match rng.below(12) {
            0 => format!("📬 {text}"),
            1 => format!("{text} – {}", owner.first),
            2 => format!("{text} ✨"),
            _ => text,
        }
    };
    let reader = Rng::for_word(seed, &owner.address).hex(12);
    let campaign = rng.hex(10);
    let click = |rng: &mut Rng| {
        format!(
            "https://click.{host}/f/a/{}~~/{}~/{}?u={reader}&id={campaign}&e={}",
            rng.token(22),
            rng.token(28),
            rng.token(96),
            rng.hex(10)
        )
    };

    let mut plain = format!("{name}\n{}\n\n", day(date));
    let mut html = String::with_capacity(48_000);
    let preheader = story.tell(paper.articles[rng.below(paper.articles.len())].1, rng);
    let _ = write!(
        html,
        r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd">
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office">
<head>
<meta http-equiv="Content-Type" content="text/html; charset=UTF-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="x-apple-disable-message-reformatting">
<title>{title}</title>
<!--[if gte mso 15]><xml><o:OfficeDocumentSettings><o:AllowPNG/><o:PixelsPerInch>96</o:PixelsPerInch></o:OfficeDocumentSettings></xml><![endif]-->
<style type="text/css">
p{{margin:10px 0;padding:0;}} table{{border-collapse:collapse;}} h1,h2,h3{{display:block;margin:0;padding:0;}}
img,a img{{border:0;height:auto;outline:none;text-decoration:none;}} body,#bodyTable,#bodyCell{{height:100%;margin:0;padding:0;width:100%;}}
#outlook a{{padding:0;}} img{{-ms-interpolation-mode:bicubic;}} table{{mso-table-lspace:0pt;mso-table-rspace:0pt;}} .ReadMsgBody{{width:100%;}} .ExternalClass{{width:100%;}}
p,a,li,td,blockquote{{mso-line-height-rule:exactly;}} a[href^=tel],a[href^=sms]{{color:inherit;cursor:default;text-decoration:none;}}
.button:hover{{opacity:.85 !important;}}
@media only screen and (max-width:480px){{ .column{{width:100% !important;display:block !important;}} .hide{{display:none !important;}} h1{{font-size:24px !important;}} }}
@media (prefers-color-scheme:dark){{ .wrap{{background-color:#1b1b1b !important;}} .text{{color:#eeeeee !important;}} }}
</style>
</head>
<body leftmargin="0" marginwidth="0" topmargin="0" marginheight="0" offset="0" style="height:100%;margin:0;padding:0;width:100%;background-color:#f2f2ee;">
<div style="display:none;font-size:1px;color:#f2f2ee;line-height:1px;max-height:0px;max-width:0px;opacity:0;overflow:hidden;">{pre}{pad}</div>
<center><table align="center" border="0" cellpadding="0" cellspacing="0" height="100%" width="100%" id="bodyTable" style="background-color:#f2f2ee;"><tr><td align="center" valign="top" id="bodyCell" style="padding:20px 0;">
<!--[if (gte mso 9)|(IE)]><table align="center" border="0" cellspacing="0" cellpadding="0" width="600"><tr><td align="center" valign="top" width="600"><![endif]-->
<table border="0" cellpadding="0" cellspacing="0" width="100%" class="wrap" style="max-width:600px;background-color:#ffffff;">
<tr><td align="right" style="padding:9px 18px;font-family:{font};font-size:11px;color:#8a8a8a;"><a href="{online}" target="_blank" style="color:#8a8a8a;">View this email in your browser</a></td></tr>
<tr><td align="center" style="padding:24px 18px;background-color:{color};"><a href="{home}" target="_blank"><img align="center" alt="{name_html}" src="https://images.{host}/logo/{campaign}.png" width="220" style="max-width:440px;padding-bottom:0;display:inline;vertical-align:bottom;color:#ffffff;font-family:{font};font-size:26px;"></a></td></tr>
"#,
        title = escape(&subject),
        pre = escape(&preheader),
        pad = "&#847;&zwnj;&nbsp;".repeat(40),
        online = escape(&click(rng)),
        home = escape(&click(rng)),
        name_html = escape(&name),
    );

    let count = rng.between(3, if wide { 12 } else { 8 }) as usize;
    let first = rng.below(paper.articles.len());
    for i in 0..count {
        // Another round through the articles tells other stories.
        let story = Story::new(rng);
        let (headline, text) = paper.articles[(first + i) % paper.articles.len()];
        let (headline, text) = (story.tell(headline, rng), story.tell(text, rng));
        let link = click(rng);
        let _ = write!(
            plain,
            "{headline}\n{}\n\n{text}\n\nRead more: {link}\n\n\n",
            "-".repeat(headline.chars().count())
        );
        let (link, headline, text) = (escape(&link), escape(&headline), escape(&text));
        if i == 0 {
            let _ = write!(
                html,
                r#"<tr><td valign="top" style="padding:0;"><a href="{link}" target="_blank"><img alt="" src="https://images.{host}/{campaign}/hero-{id}.jpg" width="600" style="max-width:1200px;width:100%;display:block;"></a></td></tr>
<tr><td valign="top" class="text" style="padding:24px 18px 9px 18px;color:#202020;font-family:{font};font-size:16px;line-height:150%;text-align:left;"><h1 style="color:#202020;font-family:{font};font-size:28px;font-style:normal;font-weight:bold;line-height:125%;letter-spacing:normal;text-align:left;">{headline}</h1><p style="margin:14px 0;">Dear {first_name},</p><p style="margin:14px 0;">{text}</p></td></tr>
<tr><td align="left" style="padding:0 18px 28px 18px;"><table border="0" cellpadding="0" cellspacing="0" style="border-collapse:separate !important;border-radius:4px;background-color:{color};"><tr><td align="center" valign="middle" style="font-family:{font};font-size:16px;padding:14px;"><a class="button" href="{link}" target="_blank" style="font-weight:bold;letter-spacing:normal;line-height:100%;text-align:center;text-decoration:none;color:#ffffff;display:block;">Read the story</a></td></tr></table></td></tr>
"#,
                id = rng.hex(8),
                first_name = escape(&owner.first),
            );
        } else {
            let (left, right) = if i % 2 == 0 {
                ("left", "right")
            } else {
                ("right", "left")
            };
            let _ = write!(
                html,
                r#"<tr><td valign="top" style="padding:9px 18px;"><table border="0" cellpadding="0" cellspacing="0" width="100%" style="min-width:100%;border-top:1px solid #e4e4e0;"><tr><td style="padding-top:18px;">
<!--[if mso]><table align="{left}" border="0" cellspacing="0" cellpadding="0" width="100%" style="width:100%;"><tr><td valign="top" width="180" style="width:180px;"><![endif]-->
<table align="{left}" border="0" cellpadding="0" cellspacing="0" width="180" class="column" style="max-width:180px;"><tr><td valign="top" style="padding-bottom:12px;"><a href="{link}" target="_blank" title=""><img alt="" src="https://images.{host}/{campaign}/{id}.jpg" width="164" style="max-width:328px;padding-bottom:0;display:block;vertical-align:bottom;"></a></td></tr></table>
<!--[if mso]></td><td valign="top" width="384" style="width:384px;"><![endif]-->
<table align="{right}" border="0" cellpadding="0" cellspacing="0" width="384" class="column" style="max-width:384px;"><tr><td valign="top" class="text" style="padding:0 0 12px 0;word-break:break-word;color:#404040;font-family:{font};font-size:15px;line-height:150%;text-align:left;"><h3 style="color:{color};font-family:{font};font-size:19px;font-style:normal;font-weight:bold;line-height:125%;text-align:left;">{headline}</h3><p style="margin:8px 0;">{text} <a href="{link}" target="_blank" style="color:{color};font-weight:normal;text-decoration:underline;">Read more&nbsp;&raquo;</a></p></td></tr></table>
<!--[if mso]></td></tr></table><![endif]-->
</td></tr></table></td></tr>
"#,
                id = rng.hex(8),
            );
        }
    }
    let address = story.tell("[2-99] [street], [city]", rng);
    let unsubscribe = format!("https://{host}/unsubscribe?u={reader}&id={campaign}");
    let _ = write!(
        plain,
        "You are receiving this because you signed up at {host}.\n{name}, {address}\n\nUnsubscribe: {unsubscribe}\n"
    );
    let _ = write!(
        html,
        r#"<tr><td align="center" style="padding:28px 18px;background-color:#fafaf7;border-top:2px solid #eaeaea;font-family:{font};font-size:12px;line-height:150%;color:#656565;"><em>You are receiving this because you signed up at {host}.</em><br><br><strong>Our mailing address is:</strong><br>{name}, {address}<br><br><a href="{unsub}" target="_blank" style="color:#656565;">Unsubscribe</a> &nbsp;|&nbsp; <a href="{prefs}" target="_blank" style="color:#656565;">Update your preferences</a></td></tr>
</table>
<!--[if (gte mso 9)|(IE)]></td></tr></table><![endif]-->
</td></tr></table></center>
<img src="https://open.{host}/track/open.php?u={reader}&amp;id={campaign}&amp;e={pixel}" height="1" width="1" alt="" style="display:none">
</body>
</html>
"#,
        name = escape(&name),
        unsub = escape(&unsubscribe),
        prefs = escape(&click(rng)),
        pixel = rng.hex(10),
    );
    let sender = Sender::new(name.clone(), format!("hello@{host}"));
    let id = format!("{campaign}.{}@mail.{host}", rng.hex(20));
    let mut head = envelope(
        &sender,
        owner,
        &subject,
        &id,
        date,
        &[
            (
                "List-ID",
                format!(
                    "{name} <{}.list-id.{host}>",
                    Rng::for_word(seed, &host).hex(16)
                ),
            ),
            (
                "List-Unsubscribe",
                format!(
                    "<{unsubscribe}>, <mailto:unsubscribe-{reader}@{host}?subject=unsubscribe>"
                ),
            ),
            (
                "List-Unsubscribe-Post",
                "List-Unsubscribe=One-Click".to_owned(),
            ),
            ("Precedence", "bulk".to_owned()),
            ("X-Campaign-ID", campaign.clone()),
            ("Feedback-ID", format!("{campaign}:{reader}:mc:{host}")),
        ],
        rng,
    );
    if rng.chance(0.2) {
        header(&mut head, "Reply-To", &format!("no-reply@{host}"));
    }
    both(&plain, &html, rng).finish(head)
}

// Receipts

pub(super) fn receipt(owner: &Person, date: i64, rng: &mut Rng, limit: usize) -> Vec<u8> {
    let mut shop = Rng::new(rng.next() % 40, &[0x7368_6f70]);
    let company = words::company(&mut shop);
    let domain = words::domain(&company);
    let color = *shop.pick(COLORS);
    let order = format!("{}-{}", rng.digits(3), rng.digits(7));
    let story = Story::new(rng);
    let products = words::list("product").unwrap_or(&["Kettle"]);
    let mut total = 0.0;
    let (mut lines, mut rows, mut offers) = (String::new(), String::new(), String::new());
    for i in 0..rng.between(1, 6) {
        let product = *rng.pick(products);
        let (quantity, price) = (
            rng.between(1, 3),
            (rng.skewed(35.0, 0.8) * 100.0).round() / 100.0,
        );
        total += price * quantity as f64;
        let _ = writeln!(lines, "{quantity} x {product:<34} {price:>9.2}");
        let _ = writeln!(
            rows,
            "<tr><td style=\"padding:8px;border-bottom:1px solid #e5e5e5;\"><img src=\"https://cdn.{domain}/p/{}.jpg\" width=\"64\" height=\"64\" alt=\"\"></td><td style=\"padding:8px;border-bottom:1px solid #e5e5e5;font-family:Arial,sans-serif;font-size:14px;\">{}<br><span style=\"color:#777;\">Quantity: {quantity}</span></td><td align=\"right\" style=\"padding:8px;border-bottom:1px solid #e5e5e5;font-family:Arial,sans-serif;font-size:14px;\">{price:.2}</td></tr>",
            rng.digits(9),
            escape(product)
        );
        let _ = write!(
            offers,
            "{}{{\"@type\":\"Offer\",\"itemOffered\":{{\"@type\":\"Product\",\"name\":{:?}}},\"price\":\"{price:.2}\",\"priceCurrency\":\"EUR\",\"eligibleQuantity\":{{\"@type\":\"QuantitativeValue\",\"value\":{quantity}}}}}",
            if i == 0 { "" } else { "," },
            product
        );
    }
    let address = story.tell("[2-99] [street]\n[city]", rng);
    let track = format!("https://{domain}/orders/{order}?t={}", rng.token(32));
    let subject = match rng.below(4) {
        0 => format!("Your order {order} at {company}"),
        1 => format!("Thank you for your order (#{order})"),
        2 => format!("Receipt for your purchase at {company}"),
        _ => format!("Order confirmation {order}"),
    };
    let plain = format!(
        "Hello {},\n\nthank you for your order. We will write to you again when it is on its way.\n\nOrder {order}, {}\n\n{lines}\n{:<38} {total:>9.2}\n\nDelivery to:\n{}\n{address}\n\nSee your order: {track}\n\n{company}\n",
        owner.first,
        day(date),
        "Total (EUR)",
        owner.called(),
    );
    let html = format!(
        r#"<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<title>{subject}</title>
<script type="application/ld+json">
{{"@context":"http://schema.org","@type":"Order","merchant":{{"@type":"Organization","name":{company:?}}},"orderNumber":"{order}","orderStatus":"http://schema.org/OrderProcessing","priceCurrency":"EUR","price":"{total:.2}","acceptedOffer":[{offers}],"url":"{track}","potentialAction":{{"@type":"ViewAction","url":"{track}"}}}}
</script>
</head>
<body style="margin:0;background:#f6f6f6;">
<table width="100%" cellpadding="0" cellspacing="0" role="presentation"><tr><td align="center">
<table width="600" cellpadding="0" cellspacing="0" role="presentation" style="background:#ffffff;">
<tr><td colspan="3" style="background:{color};padding:20px;font-family:Arial,sans-serif;font-size:22px;color:#ffffff;">{company}</td></tr>
<tr><td colspan="3" style="padding:20px;font-family:Arial,sans-serif;font-size:14px;">Hello {first},<br><br>thank you for your order. We will write to you again when it is on its way.<br><br><b>Order {order}</b>, {when}</td></tr>
{rows}<tr><td colspan="2" align="right" style="padding:12px 8px;font-family:Arial,sans-serif;font-size:15px;"><b>Total</b></td><td align="right" style="padding:12px 8px;font-family:Arial,sans-serif;font-size:15px;"><b>&euro;{total:.2}</b></td></tr>
<tr><td colspan="3" style="padding:20px;font-family:Arial,sans-serif;font-size:13px;color:#555;">Delivery to:<br>{owner_name}<br>{address_html}</td></tr>
<tr><td colspan="3" align="center" style="padding:20px;"><a href="{track}" style="background:{color};color:#ffffff;padding:12px 24px;text-decoration:none;font-family:Arial,sans-serif;font-size:15px;border-radius:3px;">View your order</a></td></tr>
</table></td></tr></table>
<img src="https://{domain}/o/{pixel}.gif" width="1" height="1" alt="">
</body>
</html>
"#,
        first = escape(&owner.first),
        when = day(date),
        owner_name = escape(owner.called()),
        address_html = address.replace('\n', "<br>"),
        pixel = rng.hex(24),
    );
    let mut body = both(&plain, &html, rng);
    if rng.chance(0.4) {
        let file = files::make("invoice", &story, rng, date, limit);
        body = Part::multipart(
            "mixed",
            &format!("----=_Part_{}_{}.{date}", rng.digits(6), rng.digits(9)),
            &[body, file.part(NameStyle::Standard, "attachment")],
        );
    }
    let sender = Sender::new(company, format!("orders@{domain}"));
    let id = format!("{}.{}@{domain}", rng.digits(10), rng.digits(6));
    let head = envelope(
        &sender,
        owner,
        &subject,
        &id,
        date,
        &[("Auto-Submitted", "auto-generated".into())],
        rng,
    );
    body.finish(head)
}

// Notifications

/// How many messages a notification of this kind consists of: some come in a row.
pub(super) fn notifications_in_a_row(kind: usize, rng: &mut Rng) -> usize {
    match kind {
        // Comments on an issue, and the way of a parcel.
        0 => rng.between(1, 9) as usize,
        1 => 3,
        _ => 1,
    }
}

/// Number `turn` of a series of notifications. All parts of the series share `series`.
pub(super) fn notification(
    kind: usize,
    series: u64,
    turn: usize,
    owner: &Person,
    date: i64,
    rng: &mut Rng,
) -> Vec<u8> {
    let mut fixed = Rng::new(series, &[0x6e6f_7465]);
    let story = Story::new(&mut fixed);
    let mut extra: Vec<(&str, String)> = vec![("Auto-Submitted", "auto-generated".into())];
    match kind {
        0 => {
            let (organisation, library) =
                (story.get("project").to_lowercase(), story.get("library"));
            let number = fixed.between(12, 4800);
            let change = fixed.chance(0.6);
            let title = story.tell(
                "{Crash in [module] with empty input|Make [module] faster|Update the documentation of [module]|Add tests for [module]|Remove the old [part] code|Bump [library] from [1-4].[0-9] to [5-8].0|Fix a race in [module]|Support [part] on Windows}",
                &mut fixed,
            );
            let comment = story.tell(
                "{Thanks for the report! I can reproduce it.|Looks good to me, one small remark inline.|Could you add a test for this?|Rebased and squashed.|This also happens on the main branch.|I think we should wait for the next release with this one.|Closing this, it is fixed by the change that was merged yesterday.|Nice! How much faster is it?}{| {I will look at it on [weekday].|What do you think, @[someone]?}}",
                rng,
            );
            let who = Person::contact(series, turn % 4);
            let path = format!(
                "{organisation}/{library}/{}/{number}",
                if change { "pull" } else { "issues" }
            );
            let root = format!("{path}@git.example");
            let id = if turn == 0 {
                root.clone()
            } else {
                format!(
                    "{organisation}/{library}/{number}/c{}@git.example",
                    rng.digits(10)
                )
            };
            if turn > 0 {
                // Refers to the start only, like the large code hosting sites do.
                extra.push(("In-Reply-To", format!("<{root}>")));
                extra.push(("References", format!("<{root}>")));
            }
            let link = format!("https://git.example/{path}");
            extra.extend([
                ("List-ID", format!("{organisation}/{library} <{library}.{organisation}.git.example>")),
                ("List-Archive", format!("<https://git.example/{organisation}/{library}>")),
                ("List-Post", format!("<mailto:reply+{}@reply.git.example>", rng.token(40))),
                ("List-Unsubscribe", format!("<mailto:unsub+{0}@reply.git.example>, <https://git.example/unsubscribe/{0}>", rng.token(40))),
                ("X-Git-Reason", (*rng.pick(&["subscribed", "mention", "author", "review_requested"])).to_owned()),
                ("Precedence", "list".into()),
            ]);
            let subject = format!(
                "{}[{organisation}/{library}] {title} ({}#{number})",
                if turn == 0 { "" } else { "Re: " },
                if change { "PR " } else { "Issue " }
            );
            let plain = format!(
                "{comment}\n\n-- \nReply to this email directly or view it on Git Example:\n{link}\nYou are receiving this because you are subscribed to this thread.\n\nMessage ID: <{id}>\n"
            );
            let html = format!(
                "<p></p>\n<p dir=\"auto\">{}</p>\n<p style=\"font-size:small;-webkit-text-size-adjust:none;color:#666;\">&mdash;<br />Reply to this email directly, <a href=\"{link}\">view it on Git Example</a>, or <a href=\"https://git.example/unsubscribe/{}\">unsubscribe</a>.<br />You are receiving this because you are subscribed to this thread.<img src=\"https://git.example/notifications/beacon/{}.gif\" height=\"1\" width=\"1\" alt=\"\" /></p>\n",
                escape(&comment),
                rng.token(40),
                rng.token(60)
            );
            let sender = Sender::new(who.called(), "notifications@git.example");
            let head = envelope(&sender, owner, &subject, &id, date, &extra, rng);
            both(&plain, &html, rng).finish(head)
        }
        1 => {
            let carrier = story.get("carrier");
            let domain = words::domain(&carrier);
            let parcel = fixed.digits(12);
            let (subject, text) = match turn {
                0 => (format!("Your parcel {parcel} has been handed over to us"), "The sender has told us about a parcel for you. We expect it within two to three working days.".to_owned()),
                1 => (format!("Your parcel {parcel} arrives today"), format!("The driver is on the way and will be with you between {}:00 and {}:00. If nobody is at home, we leave the parcel with a neighbour.", rng.between(9, 12), rng.between(13, 17))),
                _ => (format!("Delivered: your parcel {parcel}"), story.tell("Your parcel was {handed over personally|left with [someone], your neighbour|put into your mailbox} at [time].", rng)),
            };
            let link = format!("https://{domain}/track/{parcel}");
            let plain = format!(
                "Hello {},\n\n{text}\n\nFollow your parcel: {link}\n\nThis message was sent automatically. Please do not answer it.\n{carrier}\n",
                owner.first
            );
            simple(
                &Sender::new(carrier, format!("no-reply@{domain}")),
                owner,
                &subject,
                &plain,
                date,
                &extra,
                rng,
            )
        }
        2 => {
            let company = story.get("company");
            let domain = words::domain(&company);
            let code = rng.digits(6);
            let plain = format!(
                "{code} is your code to sign in to {company}.\n\nIt is valid for ten minutes. If you did not try to sign in, you can ignore this message. Never give the code to anybody, not even to us.\n"
            );
            simple(
                &Sender::new(company, format!("security@{domain}")),
                owner,
                &format!("{code} is your sign-in code"),
                &plain,
                date,
                &extra,
                rng,
            )
        }
        3 => {
            let project = story.get("project").to_lowercase();
            let branch = *rng.pick(&["main", "release", "develop"]);
            let failed = rng.chance(0.7);
            let job = rng.between(1000, 99_999);
            let subject = format!(
                "[{project}] {} #{job} on {branch}",
                if failed {
                    "Build failed:"
                } else {
                    "Back to normal:"
                }
            );
            let mut plain = format!(
                "Pipeline #{job} on {branch} {}.\n\n",
                if failed {
                    "has failed"
                } else {
                    "has passed again"
                }
            );
            if failed {
                let _ = write!(plain, "The last lines of the job \"test\":\n\n");
                for i in 0..rng.between(5, 60) {
                    let _ = writeln!(
                        plain,
                        "    test {}::case_{i} ... {}",
                        story.get("library").replace('-', "_"),
                        if i == 3 { "FAILED" } else { "ok" }
                    );
                }
                plain.push_str("    test result: FAILED. 1 failed; finished in 4.12s\n\n");
            }
            let _ = writeln!(plain, "https://ci.example/{project}/pipelines/{job}");
            extra.push(("X-Pipeline-Id", job.to_string()));
            let sender = Sender::new("CI Example", "ci@ci.example");
            let id = format!("{}@ci.example", rng.hex(32));
            let head = envelope(&sender, owner, &subject, &id, date, &extra, rng);
            Part::text("plain", &plain, "UTF-8", Transfer::Plain).finish(head)
        }
        4 => {
            let bank = format!(
                "{} Bank",
                story.get("company").split(' ').next().unwrap_or("Alder")
            );
            let domain = words::domain(&bank);
            let month = Civil::new(date, 0);
            let plain = format!(
                "Dear {},\n\nyour statement for {} {} is ready. For your security we do not send it by email. Please sign in to our website or app to read it.\n\nWe will never ask for your password or a PIN in an email.\n\nKind regards,\n{bank}\n",
                owner.called(),
                month.month_name(),
                month.year
            );
            simple(
                &Sender::new(&bank, format!("service@{domain}")),
                owner,
                "Your account statement is ready",
                &plain,
                date,
                &extra,
                rng,
            )
        }
        5 => {
            let who = Person::contact(series, 3);
            let text = story.tell("{Does anybody know a good [cuisine] restaurant in [city]?|My [thing] is for sale, [amount], pick it up in [city].|Who else is going to [city] in [month]?|I finished [book] last night. I need to talk to somebody about the ending.}", rng);
            let plain = format!(
                "{} mentioned you in a post:\n\n  \"{text}\"\n\nAnswer: https://social.example/p/{}\n\nYou can choose what we write to you about in your settings.\n",
                who.called(),
                rng.digits(12)
            );
            simple(
                &Sender::new("Social Example", "notify@social.example"),
                owner,
                &format!("{} mentioned you", who.called()),
                &plain,
                date,
                &extra,
                rng,
            )
        }
        6 => {
            let text = story.tell("{Dentist|Call with [someone]|Pick up [kid]|[sport] at [place]|[project] weekly|Water the plants}", rng);
            let at = story.get("time");
            let plain = format!(
                "{text}\nWhen: {}, {at}\nCalendar: {}\n\nYou are receiving this because you asked for a reminder.\n",
                day(date + 1800),
                owner.address
            );
            simple(
                &Sender::new("Calendar Example", "reminder@calendar.example"),
                owner,
                &format!("Reminder: {text} @ {}", day(date + 1800)),
                &plain,
                date,
                &extra,
                rng,
            )
        }
        _ => {
            let company = story.get("company");
            let domain = words::domain(&company);
            let subject = story.tell("{Your password was changed|New sign-in from [city]|Your subscription renews on [weekday]|We have updated our terms|Your storage is nearly full|Your ticket #[1000-9999] has been answered}", rng);
            let text = story.tell("{Someone signed in to your account from [city] with a browser we have not seen before. If this was you, there is nothing to do.|You do not have to do anything. If you have questions, simply answer this message.|The next payment of [amount] is due on [weekday]. You can cancel at any time in your settings.|From [month] on, a few things change. We have written a summary that takes two minutes to read.}", rng);
            let plain = format!(
                "Hello {},\n\n{text}\n\nhttps://{domain}/account?ref={}\n\nYour team at {company}\n",
                owner.first,
                rng.token(16)
            );
            simple(
                &Sender::new(company, format!("support@{domain}")),
                owner,
                &subject,
                &plain,
                date,
                &extra,
                rng,
            )
        }
    }
}

/// Text that is also sent as rather plain HTML.
fn simple(
    sender: &Sender,
    owner: &Person,
    subject: &str,
    plain: &str,
    date: i64,
    extra: &[(&str, String)],
    rng: &mut Rng,
) -> Vec<u8> {
    let id = format!("{}@{}", rng.hex(32), sender.domain());
    let paragraphs: Vec<String> = plain
        .trim_end()
        .split("\n\n")
        .map(|p| {
            let p = escape(p).replace('\n', "<br>");
            match p.find("https://") {
                Some(at) => {
                    let end = p[at..].find([' ', '<']).map_or(p.len(), |n| at + n);
                    format!(
                        "<p>{}<a href=\"{link}\">{link}</a>{}</p>",
                        &p[..at],
                        &p[end..],
                        link = &p[at..end]
                    )
                }
                None => format!("<p>{p}</p>"),
            }
        })
        .collect();
    let html = format!(
        "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"><title>{}</title></head>\n<body style=\"font-family:Arial,Helvetica,sans-serif;font-size:14px;color:#333333;\">\n<div style=\"max-width:560px;margin:0 auto;padding:24px;\">\n<img src=\"https://{}/static/logo.png\" alt=\"{}\" width=\"140\">\n{}\n</div>\n</body></html>\n",
        escape(subject),
        sender.domain(),
        escape(&sender.name),
        paragraphs.join("\n")
    );
    let head = envelope(sender, owner, subject, &id, date, extra, rng);
    if rng.chance(0.25) {
        // Senders who do not care about people with text-only programs.
        return Part::text("html", &html, "UTF-8", Transfer::QuotedPrintable).finish(head);
    }
    both(plain, &html, rng).finish(head)
}

// Invitations

/// What a message about a meeting says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Invitation {
    Request,
    /// The same meeting at another time.
    Update,
    Cancel,
    /// Somebody answers the owner's invitation.
    Reply,
}

/// `first` is the date of the first message about this meeting.
pub(super) fn invitation(
    what: Invitation,
    series: u64,
    owner: &Person,
    first: i64,
    date: i64,
    rng: &mut Rng,
) -> Vec<u8> {
    let mut fixed = Rng::new(series, &[0x6963_616c]);
    let story = Story::new(&mut fixed);
    let other = Person::contact(series, 0);
    let title = story.tell("{[project] weekly|Lunch with [someone]|[part]: planning|Interview on [weekday]|Workshop in [city]|Quarterly review|Coffee?}", &mut fixed);
    let uid = format!("{}@calendar.example", fixed.token(26).to_lowercase());
    // On a full half hour, some days after the first message.
    let start = (fixed.next() % 7 + 2) as i64 * 86_400
        + (first / 86_400) * 86_400
        + fixed.between(16, 34) * 1800;
    let start = if what == Invitation::Request {
        start
    } else {
        start + 7200
    };
    let end = start + fixed.between(1, 4) * 1800;
    let stamp = |t: i64| {
        let c = Civil::new(t, 0);
        format!(
            "{}{:02}{:02}T{:02}{:02}{:02}Z",
            c.year, c.month, c.day, c.hour, c.minute, c.second
        )
    };
    let (method, status, sequence, prefix) = match what {
        Invitation::Request => ("REQUEST", "CONFIRMED", 0, "Invitation: "),
        Invitation::Update => ("REQUEST", "CONFIRMED", 1, "Updated invitation: "),
        Invitation::Cancel => ("CANCEL", "CANCELLED", 2, "Canceled: "),
        Invitation::Reply => ("REPLY", "CONFIRMED", 0, "Accepted: "),
    };
    let (organizer, attendee) = if what == Invitation::Reply {
        (owner, &other)
    } else {
        (&other, owner)
    };
    let answer = if what == Invitation::Reply {
        "ACCEPTED"
    } else {
        "NEEDS-ACTION"
    };
    let place = story.get("room");
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_owned(),
        "PRODID:-//Example Inc//Example Calendar 70.9054//EN".into(),
        "VERSION:2.0".into(),
        "CALSCALE:GREGORIAN".into(),
        format!("METHOD:{method}"),
        "BEGIN:VEVENT".into(),
        format!("DTSTART:{}", stamp(start)),
        format!("DTEND:{}", stamp(end)),
        format!("DTSTAMP:{}", stamp(date)),
        format!("ORGANIZER;CN={:?}:mailto:{}", organizer.called(), organizer.address),
        format!("UID:{uid}"),
        format!("ATTENDEE;CUTYPE=INDIVIDUAL;ROLE=REQ-PARTICIPANT;PARTSTAT={answer};RSVP=TRUE;CN={:?};X-NUM-GUESTS=0:mailto:{}", attendee.called(), attendee.address),
        format!("CREATED:{}", stamp(date - 60)),
        format!("DESCRIPTION:{}", story.tell("{Agenda:\\\\n1. [part]\\\\n2. [part2]\\\\n3. Any other business|Bring your questions\\\\, please.|}", &mut fixed)),
        format!("LAST-MODIFIED:{}", stamp(date)),
        format!("LOCATION:{place}"),
        format!("SEQUENCE:{sequence}"),
        format!("STATUS:{status}"),
        format!("SUMMARY:{}", title.replace(',', "\\,")),
        "TRANSP:OPAQUE".into(),
    ];
    if what == Invitation::Request && title.contains("weekly") {
        lines.push("RRULE:FREQ=WEEKLY;COUNT=12".into());
    }
    lines.extend(["END:VEVENT".into(), "END:VCALENDAR".into()]);
    let mut calendar = String::new();
    for line in lines {
        // Lines are folded after 75 octets, wherever that is.
        let mut rest = line.as_str();
        let mut width = 75;
        while rest.len() > width {
            let cut = (0..=width)
                .rev()
                .find(|&i| rest.is_char_boundary(i))
                .unwrap_or(0);
            let _ = write!(calendar, "{}\r\n ", &rest[..cut]);
            rest = &rest[cut..];
            width = 74;
        }
        let _ = write!(calendar, "{rest}\r\n");
    }

    let from = if what == Invitation::Reply {
        &other
    } else {
        organizer
    };
    let c = Civil::new(start, owner.zone);
    let when = format!(
        "{} {} {} {} {:02}:{:02}",
        c.weekday_name(),
        c.day,
        c.month_name(),
        c.year,
        c.hour,
        c.minute
    );
    let subject = format!("{prefix}{title} @ {when}");
    let intro = match what {
        Invitation::Request => format!("{} has invited you to this event.", from.called()),
        Invitation::Update => "This event has been moved to another time.".into(),
        Invitation::Cancel => "This event has been canceled and removed from your calendar.".into(),
        Invitation::Reply => format!("{} has accepted this invitation.", from.called()),
    };
    let plain = format!(
        "{intro}\n\n{title}\n{when}\n{place}\n\nOrganizer: {}\n\nInvitation from Calendar Example: https://calendar.example/\n",
        organizer.address
    );
    let html = format!(
        "<html><body><table style=\"border:1px solid #dadce0;border-radius:8px;padding:16px;font-family:Roboto,Arial,sans-serif;\"><tr><td><p>{}</p><h2 style=\"font-size:20px;font-weight:400;\">{}</h2><p><b>When</b><br>{when}</p><p><b>Where</b><br>{}</p><p><a href=\"https://calendar.example/r/{uid}?answer=yes\">Yes</a> &nbsp; <a href=\"https://calendar.example/r/{uid}?answer=maybe\">Maybe</a> &nbsp; <a href=\"https://calendar.example/r/{uid}?answer=no\">No</a></p></td></tr></table></body></html>\n",
        escape(&intro),
        escape(&title),
        escape(&place)
    );
    let calendar = calendar.into_bytes();
    let alternative = Part::multipart(
        "alternative",
        &format!("000000000000{}", rng.hex(16)),
        &[
            Part::text("plain", &plain, "UTF-8", Transfer::QuotedPrintable),
            Part::text("html", &html, "UTF-8", Transfer::QuotedPrintable),
            Part::new(
                &format!("text/calendar; charset=\"UTF-8\"; method={method}"),
                &calendar,
                Transfer::Plain,
            ),
        ],
    );
    let file = File {
        name: "invite.ics".into(),
        media_type: "application/ics",
        data: calendar,
    };
    let body = Part::multipart(
        "mixed",
        &format!("000000000001{}", rng.hex(16)),
        &[alternative, file.part(NameStyle::Standard, "attachment")],
    );
    let sender = Sender::new(from.called(), from.address.clone());
    let head = envelope(
        &sender,
        owner,
        &subject,
        &format!("calendar-{}@calendar.example", rng.hex(32)),
        date,
        &[],
        rng,
    );
    body.finish(head)
}

// Junk

pub(super) fn junk(owner: &Person, date: i64, rng: &mut Rng) -> Vec<u8> {
    let story = Story::new(rng);
    let (name, subject, text) = *rng.pick(&[
        ("{Account Service|Mail Administrator|IT Helpdesk}", "{Your mailbox is full!|ACTION REQUIRED: verify your account|Your messages are on hold ([3-19])}", "Dear user,\n\nyour mailbox has exceeded its limit and [3-19] incoming messages are on hold. Confirm your account within 24 hours to receive them:\n\n[link]\n\nIf you do nothing, your mailbox will be closed.\n\nThe team"),
        ("{[someone] [company]|Claims Department|Lottery Office}", "{CONGRATULATIONS!!! You have won|Your payment of [amount] is waiting|Dear beneficiary}", "Greetings,\n\nyour address was selected in our yearly draw and has won the sum of [amount]. To claim it, reply with your full name, your telephone number and the name of your bank. Keep this confidential until the transfer is done.\n\nYours faithfully,\n[someone]"),
        ("{[someone]|[someone] from marketing}", "{Quick question about your website|Re: our call last week|Following up|Rank #1 in search}", "Hi,\n\nI was looking at your website and noticed that you are missing out on a lot of visitors. We help companies like [company] to get [3-9] times more orders within 30 days, guaranteed.\n\nDo you have 15 minutes on [weekday]?\n\n[link]\n\nBest,\n[someone]"),
        ("{Super Deals|Watches Online|Herbal Shop}", "{Up to 9O% 0FF, today only|L@st chance!!|You will not believe this}", "TODAY ONLY!!! Everything must go. Watches, bags and miracle pills at prices you have never seen.\n\n[link]\n\nqzxv {lorem|ipsum|dolor} {harbour|yellow|tractor} {seven|quiet|onion}"),
        ("{Parcel Service|Delivery Office}", "{Your parcel could not be delivered|Customs fee for parcel [100000-999999]}", "Dear customer,\n\nyour parcel [100000-999999] is waiting at our depot. Please pay the customs fee of 1.99 to have it delivered:\n\n[link]\n\nAfter 48 hours it will be returned to the sender."),
    ]);
    let host = format!(
        "{}.{}.example",
        rng.hex(7),
        rng.pick(&["cheap", "win", "secure-login", "track", "promo"])
    );
    let mut story = story;
    story.set("link", format!("http://{host}/{}", rng.token(14)));
    let (name, subject, text) = (
        story.tell(name, rng),
        story.tell(subject, rng),
        story.tell(text, rng),
    );
    let sender = Sender::new(name, format!("{}@{host}", rng.token(9).to_lowercase()));
    let id = format!("{}@{host}", rng.hex(24));
    let html = format!(
        "<html><body bgcolor=\"#ffffcc\"><center><font size=\"5\" color=\"red\"><b>{}</b></font></center><br>{}<br><font size=\"1\" color=\"#ffffcc\">{}</font><img src=\"http://{host}/{}.gif\" width=\"1\" height=\"1\"></body></html>",
        escape(&subject),
        escape(&text).replace('\n', "<br>\n"),
        (0..30)
            .map(|_| (*rng.pick(words::LAST)).to_lowercase())
            .collect::<Vec<_>>()
            .join(" "),
        rng.hex(16)
    );
    let mut head = Vec::new();
    trace(&mut head, rng, &host, &owner.address, date);
    header(&mut head, "X-Spam-Flag", "YES");
    header(
        &mut head,
        "X-Spam-Score",
        &format!("{}.{}", rng.between(6, 28), rng.digits(1)),
    );
    header(&mut head, "From", &mailbox(&sender.name, &sender.address));
    header(
        &mut head,
        "To",
        if rng.chance(0.3) {
            "undisclosed-recipients:;"
        } else {
            &owner.address
        },
    );
    header(&mut head, "Subject", &unstructured(&subject));
    header(&mut head, "Date", &time::rfc5322(date, 0));
    header(&mut head, "Message-ID", &format!("<{id}>"));
    header(&mut head, "MIME-Version", "1.0");
    if rng.chance(0.5) {
        return Part::text("html", &html, "UTF-8", Transfer::Base64).finish(head);
    }
    Part::text("plain", &text, "UTF-8", Transfer::Plain).finish(head)
}
