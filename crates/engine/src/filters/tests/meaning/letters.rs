//! Mail that is hard to compare.

/// Words that a mail server and an index may cut in different places or fold in different ways.
pub const ODD: &[&str] = &[
    "don't",
    "dont",
    "don",
    "e-mail",
    "email",
    "mail",
    "foo_bar",
    "foo",
    "bar",
    "foobar",
    "abc123",
    "abc",
    "123",
    "école",
    "ecole",
    "ÉCOLE",
    "naïve",
    "naive",
    "c++",
    "10.000,50",
    "10",
    "50",
    "привет",
    "ПРИВЕТ",
    "αθήνα",
    "ΑΘΗΝΑ",
    "αθηνα",
    "你好",
    "好",
    "日本語",
    "カタカナ",
    "한국어",
    "ภาษาไทย",
    "straße",
    "strasse",
    "STRASSE",
    "Rechnung",
    "rechnung",
    "Rech",
    "nung",
    "müller",
    "mueller",
    "muller",
    "MÜLLER",
    "smørrebrød",
    "smorrebrod",
    "łódź",
    "lodz",
    "İstanbul",
    "istanbul",
    "a@b.example",
    "b.example",
    "www.example.org",
    "x²",
    "ﬁne",
    "fine",
    "ｆｕｌｌ",
    "full",
    "100%",
    "R&D",
    "at&t",
    "o'brien",
    "obrien",
    "re",
    "aw",
    "und",
    "the",
];

fn letter(n: usize, head: &str, body: &str) -> Vec<u8> {
    let has = |name: &str| head.lines().any(|l| l.starts_with(name));
    let mut out = String::new();
    if !has("From:") && !has("Sender:") {
        out.push_str("From: Odd <odd@x.example>\n");
    }
    if !has("To:") {
        out.push_str("To: me@y.example\n");
    }
    out.push_str(&format!(
        "Message-ID: <odd{n}@x.example>\nMIME-Version: 1.0\n{head}"
    ));
    if !has("Content-Type:") {
        out.push_str("Content-Type: text/plain; charset=utf-8\nContent-Transfer-Encoding: 8bit\n");
    }
    out.push_str(&format!("\n{body}\n"));
    out.replace('\n', "\r\n").into_bytes()
}

pub fn difficult() -> Vec<Vec<u8>> {
    let mut all = Vec::new();
    for (n, some) in ODD.chunks(3).enumerate() {
        // In a subject as it is, in one that is encoded and cut into pieces, and in a text.
        let words = some.join(" ");
        let encoded: String = words.bytes().map(|b| format!("={b:02X}")).collect();
        let (first, second) = encoded.split_at(encoded.len() / 6 * 3);
        let split = words.is_char_boundary(encoded.len() / 6);
        let subject = match (n % 3, split) {
            (0, _) => format!("Subject: {words}\n"),
            (1, true) => format!("Subject: =?utf-8?Q?{first}?=\n =?utf-8?Q?{second}?=\n"),
            (_, _) => format!("Subject: Re: =?utf-8?Q?{encoded}?= tail\n"),
        };
        all.push((subject, String::from("Nothing")));
        all.push((
            format!("Subject: Text {n}\n"),
            format!("Before {words}, after."),
        ));
        let html = format!(
            "<p>Before <b>{}</b>\u{a0}after</p>",
            some.join("</b> <i>x</i> <b>")
        );
        let kind = "Content-Type: text/html; charset=utf-8\nContent-Transfer-Encoding: 8bit\n";
        all.push((format!("Subject: Html {n}\n{kind}"), html));
    }
    let html = "Content-Type: text/html; charset=utf-8\nContent-Transfer-Encoding: 8bit\n";
    let quoted = "Content-Type: text/html; charset=iso-8859-1\nContent-Transfer-Encoding: quoted-printable\n";
    let both = "Content-Type: multipart/alternative; boundary=b\n";
    let mixed = "Content-Type: multipart/mixed; boundary=b\n";
    let some = [
        // Marks inside of words, and words that touch each other only in the source.
        (
            html,
            "<p>Rech<b>nung</b> and <span>foo</span>bar</p><p>one</p><p>two</p><td>left</td><td>right</td>",
        ),
        (
            html,
            "<style>.invisible{color:red}</style><script>var hidden=1</script><p title='tooltip'>visible</p>",
        ),
        (
            html,
            "<p>&uuml;ber m&#252;ller caf&eacute; a&nbsp;b &amp; c&shy;d R&amp;D</p><img alt='picture' src='x'>",
        ),
        (
            html,
            "<a href='https://track.example/click?word=needle'>Click here</a> <!-- comment -->",
        ),
        (
            quoted,
            "<p>Gr=FC=DFe aus M=FCnchen, die Rech=\nnung ist f=E4llig</p>",
        ),
        (
            both,
            "--b\nContent-Type: text/plain\n\nplainword common\n--b\nContent-Type: text/html\n\n<p>htmlword common</p>\n--b--",
        ),
        // Files.
        (
            mixed,
            "--b\nContent-Type: text/plain\n\ntext\n--b\nContent-Type: application/pdf; name=\"Invoice 2024.pdf\"\nContent-Disposition: attachment; filename=\"Invoice 2024.pdf\"\nContent-Transfer-Encoding: base64\n\nJVBERi0=\n--b--",
        ),
        (
            mixed,
            "--b\nContent-Type: text/plain\n\ntext\n--b\nContent-Type: application/octet-stream\nContent-Disposition: attachment; filename*=utf-8''B%C3%BCcher%20Liste.XLSX\nContent-Transfer-Encoding: base64\n\nAAAA\n--b--",
        ),
        (
            mixed,
            "--b\nContent-Type: text/plain\n\ntext\n--b\nContent-Type: text/csv; name=table.csv\nContent-Disposition: attachment; filename=table.csv\n\nneedle;in;table\n--b--",
        ),
        (
            mixed,
            "--b\nContent-Type: text/plain\n\ntext\n--b\nContent-Type: image/png; name=logo.png\nContent-ID: <logo>\nContent-Disposition: inline; filename=logo.png\nContent-Transfer-Encoding: base64\n\nAAAA\n--b--",
        ),
        (
            mixed,
            "--b\nContent-Type: text/plain\n\ntext\n--b\nContent-Type: application/zip; name=\"archive.zip.exe\"\nContent-Transfer-Encoding: base64\n\nAAAA\n--b--",
        ),
        (
            mixed,
            "--b\nContent-Type: text/plain\n\nouter\n--b\nContent-Type: message/rfc822\n\nFrom: Inner <inner@x.example>\nSubject: Innersubject\nContent-Type: text/plain\n\ninnertext\n--b--",
        ),
        (
            "Content-Type: application/pdf; name=whole.pdf\nContent-Disposition: attachment; filename=whole.pdf\nContent-Transfer-Encoding: base64\n",
            "JVBERi0=",
        ),
        (
            "Content-Type: multipart/signed; protocol=\"application/pgp-signature\"; boundary=b\n",
            "--b\nContent-Type: text/plain\n\nsignedword\n--b\nContent-Type: application/pgp-signature; name=signature.asc\nContent-Disposition: attachment; filename=signature.asc\n\nx\n--b--",
        ),
        (
            "Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=b\n",
            "--b\nContent-Type: application/pgp-encrypted\n\nVersion: 1\n--b\nContent-Type: application/octet-stream; name=encrypted.asc\nContent-Disposition: inline; filename=encrypted.asc\n\nsecretword\n--b--",
        ),
        // People.
        ("From: Anna <smith@example.org>\n", "x"),
        ("From: \"Smith, Anna\" <a.smith@mail.example.org>\n", "x"),
        ("From: anna@example.org (Anna Smith)\n", "x"),
        (
            "From: =?utf-8?B?SsO8cmdlbiBNw7xsbGVy?= <juergen@example.org>\n",
            "x",
        ),
        ("From: \"anna@example.org\" <evil@y.example>\n", "x"),
        (
            "From: Two <two@x.example>, Three <three@x.example>\nSender: Four <four@x.example>\n",
            "x",
        ),
        ("Sender: Only <only@x.example>\n", "x"),
        ("To: undisclosed-recipients:;\n", "x"),
        (
            "To: Team: ann@x.example, bob@x.example;, Carl <carl@y.example>\nCc: Ann Lee <ANN@X.EXAMPLE>\n",
            "x",
        ),
        (
            "To: \"Ann\" <ann@x.example>,\n \"Bob\"\n <bob@sub.x.example>\n",
            "x",
        ),
        // Lists, and headers more than once.
        ("List-Id: \"News of the Shop\" <news.shop.example>\n", "x"),
        ("List-Id: <foo-bar.lists.example.org>\n", "x"),
        (
            "List-Id: Shop <a.example>\nDelivered-To: ann@x.example\nX-Original-To: sales+eu@x.example\n",
            "x",
        ),
        ("Subject: first\nSubject: second\n", "x"),
        ("Subject:\n folded over\n\tseveral lines\n", "x"),
        ("Subject: \n", ""),
    ];
    let some = some
        .iter()
        .map(|(head, body)| ((*head).to_owned(), (*body).to_owned()));
    all.extend(some);
    all.iter()
        .enumerate()
        .map(|(n, (head, body))| letter(n, head, body))
        .collect()
}
