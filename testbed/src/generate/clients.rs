//! How mail programs lay out a message, and above all how they quote.

use super::mime::{Part, Transfer, escape, header, unstructured, wrap};
use super::people::{Client, Person};
use super::rng::Rng;
use crate::time::{self, Civil};
use std::fmt::Write as _;

/// Something to be sent.
pub(super) struct Letter<'a> {
    pub from: &'a Person,
    pub to: &'a [&'a Person],
    pub cc: &'a [&'a Person],
    /// The mailbox it arrived in. `None` for the copy that the sender keeps.
    pub delivered_to: Option<&'a str>,
    pub subject: String,
    /// Unix seconds.
    pub date: i64,
    /// Greeting and paragraphs, separated by empty lines. No signature.
    pub text: String,
    /// The message this one answers.
    pub parent: Option<&'a Sent>,
    /// The answer is a forwarded message to somebody new.
    pub forward: bool,
    pub files: Vec<Part>,
    /// Images shown in the HTML text: content id and part.
    pub images: Vec<(String, Part)>,
    /// More header fields, e.g. of a mailing list.
    pub extra: Vec<(&'static str, String)>,
    /// Added below everything else by a mailing list.
    pub footer: Option<String>,
}

/// What an answer needs to know about the message it answers.
#[derive(Debug, Clone)]
pub(super) struct Sent {
    pub id: String,
    pub references: Vec<String>,
    pub from: Person,
    pub to: String,
    pub cc: String,
    pub subject: String,
    pub date: i64,
    /// Including quotes. Lines are not wrapped.
    pub text: String,
    pub html: String,
}

impl Sent {
    /// A quote may not grow for ever: people cut the end off when it gets long.
    fn quotable(&self) -> bool {
        self.text.len() < 6000
    }
}

pub(super) struct Written {
    pub raw: Vec<u8>,
    pub sent: Sent,
}

/// `Tuesday, December 1, 2026 9:30 AM`
fn long_date(date: i64, zone: i32) -> String {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let c = Civil::new(date, zone);
    let day = match c.weekday_name() {
        "Mon" => "Monday",
        "Tue" => "Tuesday",
        "Wed" => "Wednesday",
        "Thu" => "Thursday",
        "Fri" => "Friday",
        "Sat" => "Saturday",
        _ => "Sunday",
    };
    format!(
        "{day}, {} {}, {} {}",
        MONTHS[c.month as usize - 1],
        c.day,
        c.year,
        twelve(&c)
    )
}

fn twelve(c: &Civil) -> String {
    let hour = match c.hour % 12 {
        0 => 12,
        h => h,
    };
    format!(
        "{hour}:{:02} {}",
        c.minute,
        if c.hour < 12 { "AM" } else { "PM" }
    )
}

/// The line above a quote.
fn attribution(client: Client, sent: &Sent, zone: i32) -> String {
    let c = Civil::new(sent.date, zone);
    let (name, address) = (sent.from.called(), &sent.from.address);
    match client {
        Client::Web | Client::Phone => format!(
            "On {}, {} {}, {} at {} {name} <{address}> wrote:",
            c.weekday_name(),
            c.month_name(),
            c.day,
            c.year,
            twelve(&c)
        ),
        Client::Laptop => {
            format!(
                "On {} {} {}, at {:02}:{:02}, {name} <{address}> wrote:",
                c.day,
                c.month_name(),
                c.year,
                c.hour,
                c.minute
            )
        }
        Client::Bird => {
            format!(
                "On {:02}/{:02}/{} {:02}:{:02}, {name} wrote:",
                c.day, c.month, c.year, c.hour, c.minute
            )
        }
        Client::Terminal | Client::Office => {
            format!("On {}, {name} wrote:", time::rfc5322(sent.date, zone))
        }
    }
}

fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 11 / 10);
    for line in text.trim_end().split('\n') {
        out.push_str(if line.is_empty() || line.starts_with('>') {
            ">"
        } else {
            "> "
        });
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Paragraphs, lists and code as HTML. `line` and `list` open the respective elements.
fn to_html(text: &str, open: &str, close: &str) -> String {
    let mut out = String::with_capacity(text.len() * 5 / 4);
    for paragraph in text.trim_end().split("\n\n") {
        let lines: Vec<&str> = paragraph.split('\n').collect();
        if lines.iter().all(|l| l.starts_with("- ")) {
            out.push_str("<ul>");
            for line in lines {
                let _ = write!(out, "<li>{}</li>", escape(&line[2..]));
            }
            out.push_str("</ul>");
        } else if lines.iter().all(|l| l.starts_with("    ")) {
            let _ = write!(out, "<pre>{}</pre>", escape(paragraph));
        } else {
            let lines: Vec<String> = lines.into_iter().map(escape).collect();
            let _ = write!(out, "{open}{}{close}", lines.join("<br>\n"));
        }
        out.push('\n');
    }
    out
}

/// Two parts are answered between the lines: the quoted text with the answer after its first
/// paragraph, and the rest left out.
fn between_the_lines(answer: &str, sent: &Sent) -> String {
    let paragraphs: Vec<&str> = sent
        .text
        .split("\n\n")
        .filter(|p| !p.starts_with('>') && !p.is_empty())
        .collect();
    let mut answers = answer.split("\n\n");
    let mut out = String::new();
    for (i, paragraph) in paragraphs.iter().enumerate() {
        out.push_str(&quote(&wrap(paragraph, 70).join("\n")));
        // The greeting is not worth an answer.
        if i > 0 || paragraphs.len() == 1 {
            if let Some(answer) = answers.next() {
                let _ = write!(out, "\n{answer}\n\n");
                continue;
            }
            break;
        }
        out.push_str(">\n");
    }
    for answer in answers {
        let _ = write!(out, "\n{answer}\n");
    }
    out
}

pub(super) fn message_id(from: &Person, rng: &mut Rng, date: i64) -> String {
    let domain = from.domain();
    match from.client {
        Client::Web => format!("CA{}@mail.{domain}", rng.token(46)),
        Client::Office => {
            let host = format!(
                "{}PR{:02}MB{}",
                rng.pick(&["AM", "DB", "BN", "LO"]),
                rng.between(1, 20),
                rng.digits(4)
            );
            let hex = rng.hex(20).to_uppercase();
            format!("{host}{hex}@{host}.prod.{domain}")
        }
        Client::Laptop => {
            let part = |rng: &mut Rng, n| rng.hex(n).to_uppercase();
            let r = rng;
            format!(
                "{}-{}-4{}-A{}-{}@{domain}",
                part(r, 8),
                part(r, 4),
                part(r, 3),
                part(r, 3),
                part(r, 12)
            )
        }
        Client::Bird => {
            format!(
                "{}-{}-4{}-9{}-{}@{domain}",
                rng.hex(8),
                rng.hex(4),
                rng.hex(3),
                rng.hex(3),
                rng.hex(12)
            )
        }
        Client::Phone => format!(
            "{}.{}@{domain}",
            rng.token(20).to_lowercase(),
            rng.digits(13)
        ),
        Client::Terminal => {
            let c = Civil::new(date, 0);
            format!(
                "{}{:02}{:02}{:02}{:02}{:02}.{}@{domain}",
                c.year,
                c.month,
                c.day,
                c.hour,
                c.minute,
                c.second,
                rng.token(14).to_lowercase()
            )
        }
    }
}

fn boundary(client: Client, rng: &mut Rng) -> String {
    match client {
        Client::Web => format!("0000000000{}", rng.hex(18)),
        Client::Office => format!("_000_{}_", rng.token(50)),
        Client::Laptop => format!("Apple-Mail=_{}", rng.hex(32).to_uppercase()),
        Client::Bird => format!("------------{}", rng.token(24)),
        Client::Phone => format!(
            "----sinikael-?=_{}-{}.{}",
            rng.between(1, 9),
            rng.digits(14),
            rng.digits(16)
        ),
        Client::Terminal => rng.token(16),
    }
}

/// The subject of an answer. Programs disagree about the prefix, and some repeat it.
fn answer_subject(client: Client, subject: &str, forward: bool) -> String {
    let bare = |prefixes: &[&str]| {
        let mut rest = subject;
        while let Some(prefix) = prefixes.iter().find(|p| {
            rest.get(..p.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(p))
        }) {
            rest = rest[prefix.len()..].trim_start();
        }
        rest.to_owned()
    };
    match (client, forward) {
        (Client::Office, true) => format!("FW: {}", bare(&["re:", "fw:", "fwd:"])),
        (Client::Office, false) => format!("RE: {}", bare(&["re:", "fw:"])),
        (_, true) => format!("Fwd: {}", bare(&["re:", "fwd:"])),
        // Knows only its own prefix and adds it in front of others.
        (Client::Phone, false) => format!("Re: {}", bare(&["re:"])),
        (_, false) => format!("Re: {}", bare(&["re:", "aw:", "sv:"])),
    }
}

fn list(people: &[&Person]) -> String {
    people
        .iter()
        .map(|p| p.mailbox())
        .collect::<Vec<_>>()
        .join(", ")
}

fn readable(people: &[&Person]) -> String {
    people
        .iter()
        .map(|p| p.called())
        .collect::<Vec<_>>()
        .join("; ")
}

/// Header fields that servers add on the way. `to` is where it was delivered.
pub(super) fn trace(out: &mut Vec<u8>, rng: &mut Rng, from_domain: &str, to: &str, date: i64) {
    let mx = to.rsplit('@').next().unwrap_or("example.org");
    let arrived = time::rfc5322(date + rng.between(1, 4), 0);
    let ip = format!("198.51.100.{}", rng.between(2, 250));
    let name = format!("out{}.{from_domain}", rng.between(1, 9));
    header(
        out,
        "Received",
        &format!(
            "from {name} ({name} [{ip}])\r\n\tby mx.{mx} (Postfix) with ESMTPS id {}\r\n\tfor <{to}>; {arrived}",
            rng.hex(10).to_uppercase()
        ),
    );
    header(
        out,
        "Received",
        &format!(
            "from [10.{}.{}.{}] by {name} with ESMTPSA id {}; {}",
            rng.below(255),
            rng.below(255),
            rng.below(255),
            rng.token(12).to_lowercase(),
            time::rfc5322(date, 0)
        ),
    );
    header(
        out,
        "Authentication-Results",
        &format!(
            "mx.{mx};\r\n\tdkim=pass header.d={from_domain} header.s=s1;\r\n\tspf=pass smtp.mailfrom={from_domain};\r\n\tdmarc=pass header.from={from_domain}"
        ),
    );
}

/// Writes the message like the program of its author would.
pub(super) fn write(letter: &Letter<'_>, rng: &mut Rng) -> Written {
    let Letter { from, date, .. } = *letter;
    let client = from.client;
    let id = message_id(from, rng, date);
    let subject = match letter.parent {
        Some(parent) => answer_subject(client, &parent.subject, letter.forward),
        None => letter.subject.clone(),
    };

    // Text
    let mut own = letter.text.trim_end().to_owned();
    let terse = client == Client::Phone && letter.parent.is_some();
    if !from.goodbye.is_empty() && !terse {
        let _ = write!(own, "\n\n{}", from.goodbye);
        let _ = write!(own, "\n{}", from.first);
    } else if !terse {
        let _ = write!(own, "\n\n{}", from.first);
    }
    let signature = from.signature.join("\n");
    let own_html = own.clone();
    match client {
        _ if letter.footer.is_some() && client != Client::Terminal => {}
        Client::Bird | Client::Terminal if !signature.is_empty() => {
            let _ = write!(own, "\n\n-- \n{signature}");
        }
        Client::Phone => own.push_str("\n\nSent from my phone"),
        _ if !signature.is_empty() => {
            let _ = write!(own, "\n{signature}");
        }
        _ => {}
    }

    let quoted = letter.parent.filter(|p| p.quotable() || letter.forward);
    let text = match quoted {
        None => own.clone(),
        Some(parent) if letter.forward => format!(
            "{own}\n\n---------- Forwarded message ----------\nFrom: {} <{}>\nDate: {}\nSubject: {}\nTo: {}\n\n{}",
            parent.from.called(),
            parent.from.address,
            long_date(parent.date, from.zone),
            parent.subject,
            parent.to,
            parent.text
        ),
        Some(parent) => match client {
            Client::Office => {
                let cc = if parent.cc.is_empty() {
                    String::new()
                } else {
                    format!("Cc: {}\n", parent.cc)
                };
                format!(
                    "{own}\n\nFrom: {} <{}>\nSent: {}\nTo: {}\n{cc}Subject: {}\n\n{}",
                    parent.from.called(),
                    parent.from.address,
                    long_date(parent.date, from.zone),
                    parent.to,
                    parent.subject,
                    parent.text
                )
            }
            Client::Bird => {
                format!(
                    "{}\n{}\n{own}",
                    attribution(client, parent, from.zone),
                    quote(&parent.text)
                )
            }
            Client::Terminal => {
                format!(
                    "{}\n{}",
                    attribution(client, parent, from.zone),
                    between_the_lines(&own, parent)
                )
            }
            _ => format!(
                "{own}\n\n{}\n\n{}",
                attribution(client, parent, from.zone),
                quote(&parent.text)
            ),
        },
    };

    // HTML
    let mut images = String::new();
    for (cid, _) in &letter.images {
        let _ = writeln!(
            images,
            "<div><img src=\"cid:{cid}\" alt=\"image.png\" width=\"480\"></div>"
        );
    }
    let sig_html = escape(&signature).replace('\n', "<br>\n");
    let html = match client {
        Client::Terminal => String::new(),
        Client::Web => {
            let mut html = format!(
                "<div dir=\"ltr\">{}{images}",
                to_html(&own_html, "<div>", "</div><div><br></div>")
            );
            if !signature.is_empty() {
                let _ = write!(
                    html,
                    "<div><br></div><span class=\"gmail_signature_prefix\">-- </span><br><div dir=\"ltr\" class=\"gmail_signature\" data-smartmail=\"gmail_signature\"><div dir=\"ltr\">{sig_html}</div></div>"
                );
            }
            html.push_str("</div>");
            if let Some(parent) = quoted {
                let _ = write!(
                    html,
                    "<br><div class=\"gmail_quote gmail_quote_container\"><div dir=\"ltr\" class=\"gmail_attr\">{}<br></div><blockquote class=\"gmail_quote\" style=\"margin:0px 0px 0px 0.8ex;border-left:1px solid rgb(204,204,204);padding-left:1ex\">{}</blockquote></div>",
                    escape(&attribution(client, parent, from.zone)),
                    parent.html
                );
            }
            html
        }
        Client::Phone => {
            let mut html = format!(
                "<div dir=\"auto\">{}{images}<div dir=\"auto\"><br></div><div dir=\"auto\">Sent from my phone</div></div>",
                to_html(&own_html, "<div dir=\"auto\">", "</div>")
            );
            if let Some(parent) = quoted {
                let _ = write!(
                    html,
                    "<br><div class=\"gmail_quote\"><div dir=\"ltr\">{}</div><blockquote style=\"margin:0 0 0 .8ex;border-left:1px #ccc solid;padding-left:1ex\">{}</blockquote></div>",
                    escape(&attribution(client, parent, from.zone)),
                    parent.html
                );
            }
            html
        }
        Client::Laptop => {
            let mut html = format!(
                "{}{images}<div>{sig_html}</div>",
                to_html(&own_html, "<div>", "</div><div><br></div>")
            );
            if let Some(parent) = quoted {
                let _ = write!(
                    html,
                    "<div><br><blockquote type=\"cite\"><div>{}</div><br class=\"Apple-interchange-newline\"><div>{}</div></blockquote></div>",
                    escape(&attribution(client, parent, from.zone)),
                    parent.html
                );
            }
            html
        }
        Client::Bird => {
            let own = format!(
                "{}{images}{}",
                to_html(&own_html, "<p>", "</p>"),
                if signature.is_empty() {
                    String::new()
                } else {
                    format!("<div class=\"moz-signature\">-- <br>{sig_html}</div>")
                }
            );
            match quoted {
                Some(parent) => format!(
                    "<div class=\"moz-cite-prefix\">{}<br></div>\n<blockquote type=\"cite\" cite=\"mid:{}\">{}</blockquote>\n{own}",
                    escape(&attribution(client, parent, from.zone)),
                    parent.id,
                    parent.html
                ),
                None => own,
            }
        }
        Client::Office => {
            let mut html = format!(
                "<div class=\"WordSection1\">\n{}{images}",
                to_html(
                    &own_html,
                    "<p class=\"MsoNormal\"><span style=\"font-size:11.0pt;mso-fareast-language:EN-US\">",
                    "<o:p></o:p></span></p>\n<p class=\"MsoNormal\"><o:p>&nbsp;</o:p></p>"
                )
            );
            if !signature.is_empty() {
                let _ = write!(
                    html,
                    "<p class=\"MsoNormal\"><span style=\"font-size:9.0pt;color:#7F7F7F\">{sig_html}<o:p></o:p></span></p>"
                );
            }
            if let Some(parent) = quoted {
                let cc = if parent.cc.is_empty() {
                    String::new()
                } else {
                    format!("<b>Cc:</b> {}<br>\n", escape(&parent.cc))
                };
                let _ = write!(
                    html,
                    "<div><div style=\"border:none;border-top:solid #E1E1E1 1.0pt;padding:3.0pt 0cm 0cm 0cm\"><p class=\"MsoNormal\"><b><span lang=\"EN-US\">From:</span></b><span lang=\"EN-US\"> {} &lt;{}&gt;<br>\n<b>Sent:</b> {}<br>\n<b>To:</b> {}<br>\n{cc}<b>Subject:</b> {}<o:p></o:p></span></p></div></div>\n<p class=\"MsoNormal\"><o:p>&nbsp;</o:p></p>\n{}",
                    escape(parent.from.called()),
                    parent.from.address,
                    long_date(parent.date, from.zone),
                    escape(&parent.to),
                    escape(&parent.subject),
                    parent.html
                );
            }
            html.push_str("</div>");
            html
        }
    };

    // MIME structure
    let mut shown = match client {
        Client::Bird if letter.images.is_empty() => {
            // Trailing blanks tell the reader which lines belong together.
            let lines: Vec<String> = text
                .split('\n')
                .flat_map(|line| {
                    let mut lines = wrap(line, 71);
                    let last = lines.len() - 1;
                    lines[..last].iter_mut().for_each(|l| l.push(' '));
                    lines
                })
                .collect();
            Part::text_with(
                "text/plain; charset=UTF-8; format=flowed",
                &lines.join("\n"),
                "utf-8",
                Transfer::Plain,
            )
        }
        Client::Terminal => {
            let charset = if text.is_ascii() { "us-ascii" } else { "utf-8" };
            Part::text(
                "plain",
                &wrap(&text, 72).join("\n"),
                charset,
                Transfer::Plain,
            )
        }
        _ => {
            let page = match client {
                Client::Office => format!("{OFFICE_HEAD}{html}\n</body>\n</html>\n"),
                Client::Laptop => format!(
                    "<html><head><meta http-equiv=\"Content-Type\" content=\"text/html; charset=utf-8\"></head><body style=\"word-wrap: break-word; -webkit-nbsp-mode: space; line-break: after-white-space;\">{html}</body></html>"
                ),
                Client::Bird => format!(
                    "<!DOCTYPE html>\n<html>\n<head>\n<meta http-equiv=\"Content-Type\" content=\"text/html; charset=UTF-8\">\n</head>\n<body text=\"#000000\" bgcolor=\"#FFFFFF\">\n{html}\n</body>\n</html>\n"
                ),
                _ => format!("{html}\n"),
            };
            // Old office software prefers Latin-1 as long as it can.
            let latin = |t: &str| {
                t.chars()
                    .all(|c| (c as u32) < 0x80 || (0xa0..0x100).contains(&(c as u32)))
            };
            let (charset, transfer) = match client {
                Client::Office if latin(&page) && latin(&text) => {
                    ("iso-8859-1", Transfer::QuotedPrintable)
                }
                Client::Office | Client::Phone => ("utf-8", Transfer::Base64),
                Client::Laptop if text.is_ascii() => ("us-ascii", Transfer::QuotedPrintable),
                Client::Web => ("\"UTF-8\"", Transfer::QuotedPrintable),
                _ => ("utf-8", Transfer::QuotedPrintable),
            };
            let plain = match client {
                Client::Web => wrap(&text, 78).join("\n"),
                _ => text.clone(),
            };
            let bare = charset.trim_matches('"');
            let part = |subtype: &str, text: &str| {
                Part::text_with(
                    &format!("text/{subtype}; charset={charset}"),
                    text,
                    bare,
                    transfer,
                )
            };
            let mut rich = part("html", &page);
            let related = client != Client::Laptop;
            if !letter.images.is_empty() && !related {
                let mut parts = vec![rich];
                parts.extend(letter.images.iter().map(|(_, p)| p.clone()));
                rich = Part::multipart("related", &boundary(client, rng), &parts);
            }
            let both = Part::multipart(
                "alternative",
                &boundary(client, rng),
                &[part("plain", &plain), rich],
            );
            if !letter.images.is_empty() && related {
                let mut parts = vec![both];
                parts.extend(letter.images.iter().map(|(_, p)| p.clone()));
                Part::multipart("related", &boundary(client, rng), &parts)
            } else {
                both
            }
        }
    };
    if !letter.files.is_empty() || letter.footer.is_some() && client != Client::Terminal {
        let mut parts = vec![shown];
        parts.extend(letter.files.iter().cloned());
        if let Some(footer) = &letter.footer {
            // Mailing lists cannot add text to HTML, so they add a part.
            parts.push(
                Part::text("plain", footer, "\"us-ascii\"", Transfer::Plain)
                    .with("Content-Disposition", "inline"),
            );
        }
        shown = Part::multipart("mixed", &boundary(client, rng), &parts);
    } else if let Some(footer) = &letter.footer {
        shown
            .body
            .extend_from_slice(footer.replace('\n', "\r\n").as_bytes());
    }

    // Header
    let mut references = Vec::new();
    let mut head = Vec::with_capacity(2048);
    if let Some(address) = letter.delivered_to {
        trace(&mut head, rng, from.domain(), address, date);
    }
    for (name, value) in &letter.extra {
        header(&mut head, name, value);
    }
    if client != Client::Laptop {
        header(&mut head, "MIME-Version", "1.0");
    }
    if let Some(parent) = letter.parent {
        references = parent.references.clone();
        references.push(parent.id.clone());
        if references.len() > 20 {
            // The first one identifies the conversation and has to stay.
            references.drain(1..references.len() - 19);
        }
        let ids: Vec<String> = references.iter().map(|id| format!("<{id}>")).collect();
        header(&mut head, "References", &ids.join(" "));
        header(&mut head, "In-Reply-To", &format!("<{}>", parent.id));
    }
    header(&mut head, "From", &from.mailbox());
    header(&mut head, "Date", &time::rfc5322(date, from.zone));
    match client {
        Client::Web => {
            let clock = date.rem_euclid(100_000_000);
            header(
                &mut head,
                "X-Gm-Features",
                &format!("{}{clock}", rng.token(30)),
            );
        }
        Client::Office => {
            header(&mut head, "Thread-Topic", &unstructured(&letter.subject));
            header(&mut head, "Thread-Index", &format!("Ad{}==", rng.token(28)));
            header(&mut head, "Accept-Language", "en-GB, en-US");
            header(&mut head, "Content-Language", "en-GB");
            header(
                &mut head,
                "X-MS-Has-Attach",
                if letter.files.is_empty() { "" } else { "yes" },
            );
        }
        Client::Laptop => {
            header(
                &mut head,
                "Mime-Version",
                "1.0 (Mac OS X Mail 16.0 \\(3776.700.51\\))",
            );
            header(&mut head, "X-Mailer", "Apple Mail (2.3776.700.51)");
        }
        Client::Bird => header(&mut head, "User-Agent", "Mozilla Thunderbird"),
        Client::Terminal => header(&mut head, "User-Agent", "Mutt/2.2.12"),
        Client::Phone => {}
    }
    header(&mut head, "Message-ID", &format!("<{id}>"));
    header(&mut head, "Subject", &unstructured(&subject));
    header(&mut head, "To", &list(letter.to));
    if !letter.cc.is_empty() {
        header(&mut head, "Cc", &list(letter.cc));
    }

    let sent = Sent {
        id,
        references,
        from: from.clone(),
        to: readable(letter.to),
        cc: readable(letter.cc),
        subject,
        date,
        // Answers do not bring the pictures along.
        html: match (html.is_empty(), images.is_empty()) {
            (true, _) => format!("<pre>{}</pre>", escape(&text)),
            (false, true) => html,
            (false, false) => html.replace(&images, ""),
        },
        text,
    };
    Written {
        raw: shown.finish(head),
        sent,
    }
}

const OFFICE_HEAD: &str = r##"<html xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:w="urn:schemas-microsoft-com:office:word" xmlns:m="http://schemas.microsoft.com/office/2004/12/omml" xmlns="http://www.w3.org/TR/REC-html40">
<head>
<meta name="Generator" content="Microsoft Word 15 (filtered medium)">
<!--[if !mso]><style>v\:* {behavior:url(#default#VML);}
o\:* {behavior:url(#default#VML);}
w\:* {behavior:url(#default#VML);}
.shape {behavior:url(#default#VML);}
</style><![endif]--><style><!--
/* Font Definitions */
@font-face
	{font-family:"Cambria Math";
	panose-1:2 4 5 3 5 4 6 3 2 4;}
@font-face
	{font-family:Calibri;
	panose-1:2 15 5 2 2 2 4 3 2 4;}
/* Style Definitions */
p.MsoNormal, li.MsoNormal, div.MsoNormal
	{margin:0cm;
	font-size:11.0pt;
	font-family:"Calibri",sans-serif;}
a:link, span.MsoHyperlink
	{mso-style-priority:99;
	color:#0563C1;
	text-decoration:underline;}
.MsoChpDefault
	{mso-style-type:export-only;
	font-size:10.0pt;}
@page WordSection1
	{size:612.0pt 792.0pt;
	margin:72.0pt 72.0pt 72.0pt 72.0pt;}
div.WordSection1
	{page:WordSection1;}
--></style><!--[if gte mso 9]><xml>
<o:shapedefaults v:ext="edit" spidmax="1026" />
</xml><![endif]-->
</head>
<body lang="EN-GB" link="#0563C1" vlink="#954F72" style="word-wrap:break-word">
"##;
