//! Recognising quoted history in text, and showing plain text as HTML.

use super::flowed::split_quote;
use super::linkify::linkify;

/// Deeper quotes are shown at this depth.
const MAX_DEPTH: usize = 25;

/// The look that Google gives quotes, inline because it has to survive being sent on.
pub(crate) const QUOTE_STYLE: &str =
    "margin:0 0 0 0.8ex;border-left:1px solid #ccc;padding-left:1ex";

/// The verb of "On ... wrote:" in the languages mail clients speak.
const WROTE: &[&str] = &[
    "wrote",
    "schrieb",
    "a écrit",
    "escribió",
    "ha scritto",
    "escreveu",
    "schreef",
    "skrev",
    "napisał",
    "написал",
    "пишет",
    "пише",
    "írta",
    "kirjoitti",
    "yazdı",
    "a scris",
    "napisao",
    "napsal",
    "napísal",
    "έγραψε",
    "写道",
    "寫道",
    "書きました",
    "のメール",
    "작성",
    "כתב",
    "كتب",
    "đã viết",
    "เขียน",
    "menulis",
    "ha escrit",
    "rašė",
    "rakstīja",
    "kirjutas",
    "je pisal",
];

/// The first word of "On ... wrote:", in languages where a date follows it.
const BEGINNINGS: &[&str] = &[
    "On", "Am", "Le", "El", "Il", "Em", "Op", "Den", "På", "Pe", "Dne", "Dnia", "Dňa", "W dniu",
    "Vào",
];

const FORWARDED: &[&str] = &[
    "forwarded message",
    "weitergeleitete nachricht",
    "message transféré",
    "message réexpédié",
    "mensaje reenviado",
    "messaggio inoltrato",
    "mensagem encaminhada",
    "doorgestuurd bericht",
    "videresendt",
    "vidarebefordrat",
    "przekazana wiadomość",
    "wiadomość przekazana",
    "пересланное сообщение",
    "пересылаемое сообщение",
    "转发的邮件",
    "转发邮件",
    "轉寄郵件",
    "転送されたメッセージ",
    "전달된 메시지",
    "weitergeleiteten nachricht",
];

const ORIGINAL: &[&str] = &[
    "original message",
    "original appointment",
    "ursprüngliche nachricht",
    "originalnachricht",
    "message d'origine",
    "message d’origine",
    "mensaje original",
    "messaggio originale",
    "mensagem original",
    "oorspronkelijk bericht",
    "ursprungligt meddelande",
    "oprindelig meddelelse",
    "opprinnelig melding",
    "wiadomość oryginalna",
    "исходное сообщение",
    "原始邮件",
    "原始郵件",
    "元のメッセージ",
    "원본 메시지",
    "reply message",
];

/// Labels of the header lines that clients copy above the original message: sender, date,
/// recipient, subject.
const LABELS: [&[&str]; 4] = [
    &[
        "from",
        "von",
        "de",
        "da",
        "van",
        "från",
        "fra",
        "od",
        "от",
        "发件人",
        "寄件者",
        "差出人",
        "보낸 사람",
        "lähettäjä",
        "kimden",
        "feladó",
        "από",
    ],
    &[
        "sent",
        "date",
        "gesendet",
        "datum",
        "envoyé",
        "enviado",
        "enviado el",
        "enviada em",
        "fecha",
        "inviato",
        "data",
        "verzonden",
        "skickat",
        "sendt",
        "wysłano",
        "отправлено",
        "дата",
        "发送时间",
        "日期",
        "寄件日期",
        "送信日時",
        "日時",
        "보낸 날짜",
        "날짜",
        "lähetetty",
        "gönderilen",
        "tarih",
        "küldve",
        "dátum",
        "dato",
    ],
    &[
        "to",
        "an",
        "à",
        "para",
        "a",
        "aan",
        "till",
        "til",
        "do",
        "кому",
        "收件人",
        "宛先",
        "받는 사람",
        "vastaanottaja",
        "kime",
        "címzett",
        "προς",
    ],
    &[
        "subject",
        "betreff",
        "objet",
        "asunto",
        "oggetto",
        "assunto",
        "onderwerp",
        "ämne",
        "emne",
        "temat",
        "тема",
        "主题",
        "主旨",
        "件名",
        "제목",
        "aihe",
        "konu",
        "tárgy",
        "θέμα",
    ],
];

/// "On Tue, 1 Jul 2003, Ann <ann@example.org> wrote:". Requires a date or an address, so that
/// "He once wrote:" above a poem is not taken for one.
pub(crate) fn is_attribution(text: &str) -> bool {
    let text = text.trim();
    let Some(body) = text.strip_suffix([':', '：']) else {
        return false;
    };
    if body.len() > 600 || body.lines().count() > 4 {
        return false;
    }
    let digits = body.bytes().filter(u8::is_ascii_digit).count();
    let address = body.contains('@');
    if (digits < 2 && !address) || has_sentence(body) {
        return false;
    }
    let is_one = has_verb(body) || (address && digits >= 6);
    is_one && attribution_start(text).is_none()
}

fn has_verb(text: &str) -> bool {
    let lower = text.to_lowercase();
    WROTE.iter().any(|w| lower.contains(w))
}

/// Whether a date follows "On", the day of the week first or not.
fn has_date(rest: &str) -> bool {
    let is_word = |c: &char| c.is_alphabetic() || c.is_whitespace() || matches!(c, ',' | '.');
    rest.starts_with(char::is_whitespace)
        && rest
            .chars()
            .take(25)
            .find(|c| !is_word(c))
            .is_some_and(|c| c.is_ascii_digit())
}

/// Where "On 1 Jul 2003, Ann wrote:" starts in a line that has something else in front of it: that
/// is what the sender wrote. `None` if it starts at the beginning, or if it cannot be told.
pub(crate) fn attribution_start(text: &str) -> Option<usize> {
    let starts = BEGINNINGS.iter().flat_map(|word| {
        let found = text.match_indices(word);
        found.filter(|(i, word)| text.get(i + word.len()..).is_some_and(has_date))
    });
    let last = starts.map(|(i, _)| i).max()?;
    // "--On 1 Jul" is no more than a decoration.
    text.get(..last)
        .is_some_and(|before| before.contains(char::is_alphanumeric))
        .then_some(last)
}

/// "On Tuesday, July 1, 2003 at 10:52 AM"
fn starts_with_date(line: &str) -> bool {
    let line = line.trim_start_matches(|c: char| !c.is_alphanumeric());
    BEGINNINGS
        .iter()
        .any(|word| line.strip_prefix(word).is_some_and(has_date))
}

/// Whether a line can be the first of an attribution that goes on in the next one. Any number or
/// address is not enough, or it would take in what the sender wrote right above it.
fn is_beginning(line: &str) -> bool {
    let has_year = |text: &str| {
        text.as_bytes().windows(4).any(|w| {
            let is_century = w.starts_with(b"19") || w.starts_with(b"20");
            is_century && w.iter().all(u8::is_ascii_digit)
        })
    };
    // "Ann <a@x.org>", and then the date.
    let after_name = line.split_once('<').and_then(|(_, rest)| {
        let (address, rest) = rest.split_once('>')?;
        address.contains('@').then_some(rest)
    });
    let starts_with_digit = line.trim_start().starts_with(|c: char| c.is_ascii_digit());
    let has_date = starts_with_digit && has_year(line) || after_name.is_some_and(has_year);
    line.len() <= 200 && (starts_with_date(line) || has_date && attribution_start(line).is_none())
}

/// Whether a sentence ends inside: then it is something the sender wrote, with the attribution on
/// the same line. Abbreviated months and titles are shorter.
fn has_sentence(text: &str) -> bool {
    text.contains(['!', '?'])
        || text.match_indices(". ").any(|(i, _)| {
            let word = text
                .get(..i)
                .unwrap_or_default()
                .rsplit(' ')
                .next()
                .unwrap_or_default();
            word.chars().count() >= 6 && word.chars().all(char::is_alphabetic)
        })
}

/// "---------- Forwarded message ---------", "Begin forwarded message:"
pub(crate) fn is_forward_marker(line: &str) -> bool {
    let line = line.trim();
    if line.len() > 120 || !(line.starts_with("--") || line.ends_with(':')) {
        return false;
    }
    let lower = line.to_lowercase();
    FORWARDED.iter().any(|m| lower.contains(m))
}

/// "Fwd: ...", in the languages mail clients speak.
pub(crate) fn is_forward_subject(subject: &str) -> bool {
    let Some((prefix, _)) = subject.trim_start().split_once([':', '：']) else {
        return false;
    };
    let prefix = prefix.trim().to_lowercase();
    matches!(
        prefix.as_str(),
        "fwd"
            | "fw"
            | "wg"
            | "tr"
            | "rv"
            | "enc"
            | "i"
            | "vs"
            | "vb"
            | "doorst"
            | "vl"
            | "pd"
            | "ilt"
            | "továbbítás"
            | "fs"
            | "转发"
            | "轉寄"
            | "转寄"
            | "전달"
    )
}

/// "-----Original Message-----"
pub(crate) fn is_original_marker(line: &str) -> bool {
    let line = line.trim();
    if line.len() > 100 || !line.starts_with("--") {
        return false;
    }
    let lower = line.to_lowercase();
    ORIGINAL.iter().any(|m| lower.contains(m))
}

/// Which of [`LABELS`] a line starts with.
fn label(line: &str) -> Option<usize> {
    let line = line.trim().trim_start_matches('*');
    let (name, _) = line.split_once([':', '：'])?;
    if name.len() > 40 {
        return None;
    }
    let name = name.trim().trim_end_matches('*').trim().to_lowercase();
    LABELS
        .iter()
        .position(|names| names.contains(&name.as_str()))
}

/// Number of lines taken by a copied header (`From:`, `Sent:`, `To:`, `Subject:`) that starts at
/// the first line. Needs a sender, a date and one of the others, since "To: do" alone proves
/// nothing.
pub(crate) fn header_block<'a>(lines: impl Iterator<Item = &'a str>) -> Option<usize> {
    let mut seen = [false; 4];
    let mut end = 0;
    for (i, line) in lines.take(14).enumerate() {
        match label(line) {
            Some(kind) => {
                if i == 0 && kind != 0 {
                    return None;
                }
                if let Some(s) = seen.get_mut(kind) {
                    *s = true;
                }
                end = i + 1;
            }
            None if i == 0 => return None,
            None if line.trim().is_empty() => break,
            // Cc, attachments, or the rest of a long line.
            None => {}
        }
    }
    let [from, date, to, subject] = seen;
    (from && date && (to || subject)).then_some(end)
}

/// Where the copy of an earlier message starts in unquoted text, as Outlook writes it: the line
/// and the number of lines before the actual text.
pub(crate) fn find_history(lines: &[&str]) -> Option<(usize, usize)> {
    for (i, line) in lines.iter().enumerate() {
        let rest = lines.get(i + 1..).unwrap_or_default();
        let rule = line.len() >= 10 && line.bytes().all(|b| b == b'_' || b == b'-');
        if is_original_marker(line) || rule {
            let blank = rest.iter().take_while(|l| l.trim().is_empty()).count();
            let block = header_block(rest.iter().skip(blank).copied());
            if let Some(n) = block {
                return Some((i, 1 + blank + n));
            }
            if !rule {
                return Some((i, 1));
            }
        }
        let after_gap = i > 0 && lines.get(i - 1).is_some_and(|l| l.trim().is_empty());
        if after_gap && let Some(n) = header_block(lines.iter().skip(i).copied()) {
            // Under "Forwarded message" the copy is the point of the message.
            let above = lines.get(i.saturating_sub(3)..i).unwrap_or_default();
            if !above.iter().any(|l| is_forward_marker(l)) {
                return Some((i, n));
            }
        }
    }
    None
}

/// How many of the last lines are an attribution. Clients wrap it, so it can be up to three.
pub(crate) fn attribution_lines(lines: &[&str]) -> usize {
    let used = lines.len()
        - lines
            .iter()
            .rev()
            .take_while(|l| l.trim().is_empty())
            .count();
    let blank = lines.len() - used;
    if blank > 2 {
        return 0;
    }
    for n in 1..=3usize.min(used) {
        let part = lines.get(used - n..used).unwrap_or_default();
        let first = part.first().copied().unwrap_or_default();
        if first.trim().is_empty() {
            return 0;
        }
        let can_start = n == 1 || is_beginning(first) || has_verb(first);
        if !can_start || !is_attribution(&part.join(" ")) {
            continue;
        }
        // "On Tuesday, July 1, 2003 at 10:52 AM" may be on a line of its own above.
        let above = used.checked_sub(n + 1).and_then(|i| lines.get(i));
        let starts_there = !starts_with_date(first)
            && above
                .is_some_and(|l| starts_with_date(l) || !is_beginning(first) && is_beginning(l));
        return n + usize::from(starts_there) + blank;
    }
    0
}

/// Shows plain text as HTML: escaped, with links, `>` quotes as nested block quotes, and copies
/// of earlier messages marked so that they can be collapsed. Line breaks and spacing are kept.
pub fn text_to_html(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let mut w = Writer {
        out: String::with_capacity(text.len() + text.len() / 8 + 64),
        depth: 0,
    };
    w.out.push_str("<div style=\"white-space:pre-wrap\">");
    match find_history(&lines) {
        Some((start, header)) => {
            let (own, history) = lines.split_at_checked(start).unwrap_or((&lines, &[]));
            let (header, original) = history.split_at_checked(header).unwrap_or((history, &[]));
            w.lines(own);
            w.keep_last(own);
            w.out
                .push_str("<div class=\"gmail_quote\"><div class=\"gmail_attr\">");
            w.text(header);
            w.out.push_str("</div>");
            w.lines(original);
            w.out.push_str("</div>");
        }
        None => w.lines(&lines),
    }
    w.out.push_str("</div>");
    w.out
}

struct Writer {
    out: String,
    depth: usize,
}

impl Writer {
    fn lines(&mut self, lines: &[&str]) {
        let mut rest = lines;
        while let Some(first) = rest.first() {
            let depth = split_quote(first).0;
            let len = rest
                .iter()
                .take_while(|l| split_quote(l).0 == depth)
                .count()
                .max(1);
            let (group, more) = rest.split_at_checked(len).unwrap_or((rest, &[]));
            rest = more;
            self.set_depth(depth.min(MAX_DEPTH));
            let group: Vec<&str> = group.iter().map(|l| content(l, depth)).collect();
            let deeper = rest.first().is_some_and(|l| split_quote(l).0 > depth);
            let n = if deeper { attribution_lines(&group) } else { 0 };
            let (body, attribution) = group
                .split_at_checked(group.len() - n)
                .unwrap_or((&group, &[]));
            self.text(body);
            if n > 0 || !rest.is_empty() {
                self.keep_last(body);
            }
            if n > 0 {
                self.out.push_str("<div class=\"gmail_attr\">");
                let shown = attribution
                    .iter()
                    .rev()
                    .skip_while(|l| l.trim().is_empty())
                    .count();
                self.text(attribution.get(..shown).unwrap_or_default());
                self.out.push_str("</div>");
            }
        }
        self.set_depth(0);
    }

    /// For lines in front of a block, where an empty one at the end would collapse.
    fn keep_last(&mut self, lines: &[&str]) {
        if lines.last().is_some_and(|l| l.is_empty()) {
            self.out.push('\n');
        }
    }

    fn set_depth(&mut self, depth: usize) {
        while self.depth > depth {
            self.out.push_str("</blockquote>");
            self.depth -= 1;
        }
        while self.depth < depth {
            self.out.push_str("<blockquote type=\"cite\" style=\"");
            self.out.push_str(QUOTE_STYLE);
            self.out.push_str("\">");
            self.depth += 1;
        }
    }

    fn text(&mut self, lines: &[&str]) {
        for (i, line) in lines.iter().enumerate() {
            if i > 0 {
                self.out.push('\n');
            }
            linkify(&mut self.out, line);
        }
    }
}

/// The line without its quote marks and the space after them.
fn content(line: &str, depth: usize) -> &str {
    let content = split_quote(line).1;
    if depth > 0 {
        content.strip_prefix(' ').unwrap_or(content)
    } else {
        content
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without the styling that is the same everywhere.
    fn html(text: &str) -> String {
        let quote = format!("<blockquote type=\"cite\" style=\"{QUOTE_STYLE}\">");
        let html = text_to_html(text)
            .replace(&quote, "<q>")
            .replace("</blockquote>", "</q>");
        html.strip_prefix("<div style=\"white-space:pre-wrap\">")
            .and_then(|h| h.strip_suffix("</div>"))
            .unwrap()
            .replace("<div class=\"gmail_attr\">", "<attr>")
            .to_owned()
    }

    #[test]
    fn text_is_escaped_and_keeps_its_layout() {
        assert_eq!(
            html("a  <b>\n\tx & y\n\nz"),
            "a  &lt;b&gt;\n\tx &amp; y\n\nz"
        );
        assert_eq!(html(""), "");
    }

    #[test]
    fn quotes_nest() {
        assert_eq!(html("a\n> b\n>> c\n> d\ne"), "a<q>b<q>c</q>d</q>e");
        assert_eq!(html("> > c\n>d"), "<q><q>c</q>d</q>");
        // The empty line stays visible in front of the block.
        assert_eq!(html("a\n\n> b\n\nc"), "a\n\n<q>b</q>\nc");
        let deep = html(&">".repeat(1000));
        assert_eq!(deep.matches("<q>").count(), MAX_DEPTH);
        assert_eq!(deep.matches("</q>").count(), MAX_DEPTH);
    }

    #[test]
    fn attribution_is_set_apart_from_what_the_sender_wrote() {
        assert_eq!(
            html("Yes.\n\nOn Tue, 1 Jul 2003 at 10:52, Ann <a@x.org> wrote:\n> Really?"),
            "Yes.\n\n<attr>On Tue, 1 Jul 2003 at 10:52, Ann &lt;<a href=\"mailto:a@x.org\">a@x.org</a>&gt; wrote:</div><q>Really?</q>"
        );
        // Wrapped, and followed by an empty line.
        let two =
            html("Ja.\n\nAm 1. Juli 2003 um 10:52 schrieb Ann Example\n<a@x.org>:\n\n> Echt?");
        assert!(two.starts_with("Ja.\n\n<attr>Am 1. Juli"), "{two}");
        for said in [
            "On Tuesday, July 1, 2003 at 10:52 AM\nAnn <a@x.org> wrote:",
            "On Tuesday, July 1, 2003 at\n10:52 AM Ann <a@x.org> wrote:",
            "On Tuesday, July 1,\n2003 at 10:52 AM Ann <a@x.org> wrote:",
            "On Tuesday, July 1, 2003 at 10:52 AM Ann\nExample <a@x.org>\nwrote:",
            "2003-07-01 10:52 GMT+02:00 Ann Example\n<a@x.org>:",
            "Ann Example schrieb am Dienstag, 1. Juli\n2003 um 10:52:",
            "Ann <a@x.org> \u{4e8e}2003\u{5e74}7\u{6708}1\u{65e5}\n10:52\u{5199}\u{9053}\u{ff1a}",
        ] {
            for own in ["Yes.\n\n", "Call me at 555-1234\n", "On my way\n"] {
                let html = html(&format!("{own}{said}\n> Really?"));
                let first = said.split(['<', '\n']).next().unwrap();
                // A block starts a new line without a line break.
                let own = own
                    .strip_suffix("4\n")
                    .map_or(own, |_| "Call me at 555-1234");
                let own = own.strip_suffix("way\n").map_or(own, |_| "On my way");
                assert!(html.starts_with(&format!("{own}<attr>{first}")), "{html}");
            }
        }
    }

    /// What stands right above it can look like a part of it.
    #[test]
    fn numbers_and_addresses_of_the_sender_are_theirs() {
        for own in [
            "Call me at 555-1234",
            "555-1234",
            "Room 2001",
            "1,999 euros",
            "Write to b@x.org, 24 hours a day",
            "I was born in 1978",
            "Write to Bob <b@x.org> on Tuesday",
        ] {
            for said in [
                "On Tue, 1 Jul 2003 at 10:52, Ann <a@x.org> wrote:",
                "On Tue, 1 Jul 2003 at 10:52, Ann\n<a@x.org> wrote:",
                "2003-07-01 10:52 GMT+02:00 Ann <a@x.org>:",
                "Ann <a@x.org> wrote:",
                "Ann wrote:",
            ] {
                let lines: Vec<&str> = own.lines().chain(said.lines()).collect();
                let all = said.lines().count();
                let n = attribution_lines(&lines);
                assert!(n == all || n == 0 && said == "Ann wrote:", "{lines:?}: {n}");
                let html = html(&format!("{own}\n{said}\n> Really?"));
                assert!(!html.contains(&format!("<attr>{own}")), "{html}");
            }
        }
    }

    #[test]
    fn what_stands_in_front_of_an_attribution() {
        let said = "On Tue, 1 Jul 2003, Ann <a@x.org> wrote:";
        for own in ["Yes ", "Yes. ", "On Monday 2 ", "Am 3. Mai: "] {
            let text = format!("{own}{said}");
            assert_eq!(attribution_start(&text), Some(own.len()), "{text}");
            assert!(!is_attribution(&text), "{text}");
        }
        for own in ["", "--", "* ", " \u{a0}"] {
            assert_eq!(attribution_start(&format!("{own}{said}")), None, "{own}");
        }
        for text in ["Ann wrote on Tuesday:", "On and on", "On", ""] {
            assert_eq!(attribution_start(text), None, "{text}");
        }
    }

    #[test]
    fn ordinary_sentences_are_not_attributions() {
        for text in [
            "Thanks. On 1 Jul 2003, Ann wrote:",
            "As he wrote:",
            "Please answer these 3 questions:",
            "Agenda for 2026-07-01:",
            "a@x.org",
        ] {
            assert!(!is_attribution(text), "{text}");
        }
        for text in [
            "On Tue, Jul 1, 2003 at 10:52 AM Ann <a@x.org> wrote:",
            "Le 1 juil. 2003 à 10:52, Ann a écrit :",
            "El mar, 1 jul 2003 a las 10:52, Ann (<a@x.org>) escribió:",
            "W dniu 01.07.2003 o 10:52, Ann pisze/napisał(a):",
            "2003年7月1日(火) 10:52 Ann <a@x.org>:",
            "1 июля 2003 г., 10:52, Ann <a@x.org> написал(а):",
        ] {
            assert!(is_attribution(text), "{text}");
        }
    }

    #[test]
    fn outlook_history_is_marked() {
        let text = "See below.\n\n-----Original Message-----\nFrom: Ann\nSent: Tuesday\nTo: Bob\nSubject: Hi\n\nHello Bob";
        let got = html(text);
        assert!(
            got.starts_with("See below.\n\n<div class=\"gmail_quote\"><attr>-----Original"),
            "{got}"
        );
        assert!(got.ends_with("Subject: Hi</div>\nHello Bob</div>"), "{got}");
        let text = "Danke!\n\n________________________________\nVon: Ann <a@x.org>\nGesendet: Dienstag, 1. Juli\nAn: Bob\nBetreff: Hallo\n\nText";
        assert!(html(text).contains("<div class=\"gmail_quote\">"));
        let text = "Ok\n\nFrom: Ann\nSent: Tuesday\nTo: Bob\nSubject: Hi\n\nHello";
        assert!(html(text).contains("<div class=\"gmail_quote\">"));
    }

    #[test]
    fn text_that_only_resembles_history_is_left_alone() {
        for text in [
            "To: do\nSubject: to change",
            "a table\n----------\nx",
            "---------- Forwarded message ---------\nFrom: Ann\nDate: Tue\nSubject: Hi\nTo: Bob\n\nHello",
            "Dear all,\nFrom: here to there\nDate: tomorrow",
        ] {
            assert!(!html(text).contains("gmail_quote"), "{text}");
        }
    }
}
