use super::*;
use crate::testing::Bench;
use crate::testing::server::{FakeServer, Style};
use pr_types::api::ContactKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tempfile::TempDir;

async fn bench() -> Bench {
    Bench::idle(FakeServer::new(Style::Folders)).await
}
fn new(name: &str, email: &str) -> Contact {
    Contact {
        id: ContactId(0),
        name: name.into(),
        email: email.into(),
        frequency: 0,
        last_contact: None,
        saved: true,
        allow_images: false,
        blocked: false,
        category: None,
    }
}
fn page(text: &str, kind: ContactKind, offset: u32, limit: u32) -> ContactListReq {
    ContactListReq {
        text: text.into(),
        kind,
        offset,
        limit,
    }
}
/// Names and addresses, in the order of the page.
async fn all(b: &Bench, kind: ContactKind) -> Vec<(String, String)> {
    let page = list(&b.session, page("", kind, 0, 100_000)).await.unwrap();
    assert_eq!(page.total as usize, page.items.len());
    page.items.into_iter().map(|c| (c.name, c.email)).collect()
}
fn pairs(of: &[(&str, &str)]) -> Vec<(String, String)> {
    of.iter()
        .map(|(name, email)| ((*name).to_owned(), (*email).to_owned()))
        .collect()
}
/// How often the contacts have changed since this was asked the last time.
async fn told(b: &mut Bench) -> usize {
    let mut n = 0;
    while let Ok(Some(e)) = tokio::time::timeout(Duration::from_millis(20), b.events.next()).await {
        n += usize::from(matches!(e, AppEvent::ContactsChanged));
    }
    n
}

/// A folder that the user has chosen.
fn chosen(b: &Bench) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    b.session.paths.allow(dir.path().to_owned());
    dir
}
fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}
async fn bring(b: &Bench, dir: &TempDir, content: impl AsRef<[u8]>) -> Result<(u32, u32)> {
    let path = dir.path().join("people");
    std::fs::write(&path, content).unwrap();
    let done = import(&b.session, ImportReq { path: text(&path) }).await?;
    Ok((done.imported, done.skipped))
}
fn utf16(text: &str) -> Vec<u8> {
    std::iter::once(0xFEFF)
        .chain(text.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect()
}

#[tokio::test]
async fn whoever_is_saved_can_be_found_and_changed() {
    let mut b = bench().await;
    told(&mut b).await;
    let ann = save(&b.session, new("  Ann\r\n Lee ", " Ann@Example.com "))
        .await
        .unwrap();
    assert_eq!(
        (ann.name.as_str(), ann.email.as_str(), ann.saved),
        ("Ann Lee", "ann@example.com", true)
    );
    save(&b.session, new("Ünal", "o'neil+x@mail.müller.example"))
        .await
        .unwrap();
    assert_eq!(told(&mut b).await, 2);
    let changed = save(
        &b.session,
        Contact {
            name: "Anna".into(),
            ..ann.clone()
        },
    )
    .await
    .unwrap();
    assert_eq!((changed.id, changed.name.as_str()), (ann.id, "Anna"));
    let ask = |text: &str, limit| ContactQuery {
        text: text.into(),
        limit,
    };
    assert_eq!(
        suggest(&b.session, ask("ann", 8)).await.unwrap(),
        std::slice::from_ref(&changed)
    );
    assert_eq!(suggest(&b.session, ask("", 1)).await.unwrap().len(), 1);
    // Somebody has pasted a letter into the field.
    let letter = "ann lee ".repeat(100_000);
    assert_eq!(suggest(&b.session, ask(&letter, 8)).await.unwrap(), []);
    assert_eq!(
        list(&b.session, page(&letter, ContactKind::All, 0, 10))
            .await
            .unwrap()
            .total,
        0
    );
    let second = list(&b.session, page("", ContactKind::All, 1, 1))
        .await
        .unwrap();
    assert_eq!((second.items[0].name.as_str(), second.total), ("Ünal", 2));

    let e = save(&b.session, new("Ann", "ANN@example.com"))
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Conflict);
    let long = format!("{}@example.com", "x".repeat(250));
    for bad in [
        "",
        "ann",
        "@example.com",
        "ann@",
        "ann@@example.com",
        "a b@example.com",
        "ann@example..com",
        "ann@.example",
        "a@b.",
        "<ann@example.com>",
        "ann@example.com, bob@example.com",
        "\"ann\"@example.com",
        "a\0b@example.com",
        &long,
    ] {
        let e = save(&b.session, new("Ann", bad)).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Invalid, "{bad:?}");
    }
    assert_eq!(
        told(&mut b).await,
        1,
        "of all these only one has changed anything"
    );
    delete(&b.session, ContactRef { contact_id: ann.id })
        .await
        .unwrap();
    delete(&b.session, ContactRef { contact_id: ann.id })
        .await
        .unwrap();
    assert_eq!(
        all(&b, ContactKind::All).await,
        pairs(&[("Ünal", "o'neil+x@mail.müller.example")])
    );
}

#[tokio::test]
async fn whoever_adds_somebody_does_not_take_back_what_was_decided_about_them() {
    let b = bench().await;
    let store = &b.session.store;
    store.block_sender("ann@example.com", true).await.unwrap();
    store.allow_images("bob@example.com", true).await.unwrap();
    store.block_sender("@bad.example", true).await.unwrap();
    store.allow_images("@bad.example", true).await.unwrap();
    // As the menu of a message does it, which knows only the address.
    let ann = save(&b.session, new("Ann", "Ann@example.com"))
        .await
        .unwrap();
    assert!(ann.blocked && !ann.allow_images);
    let bob = save(&b.session, new("Bob", "bob@example.com"))
        .await
        .unwrap();
    assert!(!bob.blocked && bob.allow_images);
    // What holds for a whole domain is not a decision about each of its addresses.
    let eve = save(&b.session, new("Eve", "eve@bad.example"))
        .await
        .unwrap();
    assert!(!eve.blocked && !eve.allow_images);
    let is_blocked =
        async |email: &str| store.senders(vec![email.into()]).await.unwrap()[0].blocked;
    assert!(is_blocked("eve@bad.example").await);
    store.block_sender("@bad.example", false).await.unwrap();
    assert!(!is_blocked("eve@bad.example").await);

    // The user decides, too, while saving.
    let news = Contact {
        category: Some(Category::Updates),
        ..new("News", "news@example.com")
    };
    let news = save(&b.session, news).await.unwrap();
    delete(
        &b.session,
        ContactRef {
            contact_id: news.id,
        },
    )
    .await
    .unwrap();
    let again = save(&b.session, new("News", "news@example.com"))
        .await
        .unwrap();
    assert_eq!(again.category, Some(Category::Updates));
    let other = Contact {
        category: Some(Category::Promotions),
        blocked: true,
        ..again
    };
    let other = save(&b.session, other).await.unwrap();
    assert_eq!(
        (other.category, other.blocked),
        (Some(Category::Promotions), true)
    );
    let none = save(
        &b.session,
        Contact {
            category: None,
            blocked: false,
            ..other
        },
    )
    .await
    .unwrap();
    assert_eq!(
        (none.category, none.blocked),
        (None, false),
        "with the id it is a change like any other"
    );
}

#[tokio::test]
async fn deleting_can_be_undone() {
    let b = bench().await;
    let ann = Contact {
        allow_images: true,
        category: Some(Category::Social),
        ..new("Ann", "ann@example.com")
    };
    for who in [new("Bob", "bob@example.com"), ann] {
        let old = save(&b.session, who).await.unwrap();
        delete(&b.session, ContactRef { contact_id: old.id })
            .await
            .unwrap();
        let back = save(&b.session, old.clone()).await.unwrap();
        assert_eq!(Contact { id: old.id, ..back }, old);
        // The user has written to them before thinking better of it.
        delete(
            &b.session,
            ContactRef {
                contact_id: back.id,
            },
        )
        .await
        .unwrap();
        let address = Address {
            name: None,
            email: old.email.clone(),
        };
        b.session.store.wrote_to(vec![address], 1000).await.unwrap();
        let back = save(&b.session, old.clone()).await.unwrap();
        assert_eq!(
            (back.name.as_str(), back.frequency, back.last_contact),
            (old.name.as_str(), 1, Some(1000))
        );
        assert_eq!(
            (back.allow_images, back.category),
            (old.allow_images, old.category)
        );
    }
    assert_eq!(
        all(&b, ContactKind::Saved).await,
        pairs(&[("Ann", "ann@example.com"), ("Bob", "bob@example.com")])
    );
}

#[tokio::test]
async fn tables_of_every_program_are_understood() {
    let google = "First Name,Middle Name,Last Name,Phonetic First Name,Phonetic Middle Name,Phonetic Last Name,Name Prefix,\
        Name Suffix,Nickname,File As,Organization Name,Organization Title,Organization Department,Birthday,Notes,Photo,Labels,\
        E-mail 1 - Label,E-mail 1 - Value,E-mail 2 - Label,E-mail 2 - Value,Phone 1 - Label,Phone 1 - Value\r\n\
        Jürgen,,Müller,,,,Dr.,,Jogi,,ACME,Boss,,1970-01-01,\"Likes \"\"quotes\"\",\r\nand lines\",,* myContacts,* Work,\
        jm@example.com ::: j.mueller@example.org,Home,JM@example.com,Mobile,+49 170 1234567\r\n\
        ,,,,,,,,,,\"Shop, Inc.\",,,,,,* myContacts,,shop@example.com,,,,\r\n\
        Nobody,,,,,,,,,,,,,,,,* myContacts,,,,,Mobile,+49 1\r\n";
    let old_google = "Name,Given Name,Additional Name,Family Name,Yomi Name,Nickname,Notes,Group Membership,E-mail 1 - Type,\
        E-mail 1 - Value,Phone 1 - Type,Phone 1 - Value\n\
        山田太郎,太郎,,山田,やまだ,,,* My Contacts,* Home,taro@example.jp,,\n";
    let outlook = "\"Title\",\"First Name\",\"Middle Name\",\"Last Name\",\"Suffix\",\"Company\",\"E-mail Address\",\"E-mail Type\",\
        \"E-mail Display Name\",\"E-mail 2 Address\",\"E-mail 2 Type\",\"E-mail 2 Display Name\",\"Notes\"\r\n\
        \"Mr.\",\"Zoë\",\"B.\",\"Quinn\",\"\",\"\",\"zoe@example.com\",\"SMTP\",\"Zoë Quinn (zoe@example.com)\",\"\",\"\",\"\",\"\r\n\r\n\"\r\n\
        \"\",\"In\",\"\",\"House\",\"\",\"\",\"/o=ExchangeLabs/ou=Group/cn=Recipients/cn=in\",\"EX\",\"In House\",\"\",\"\",\"\",\"\"\r\n";
    let german = "Anrede;Vorname;Weitere Vornamen;Nachname;Firma;E-Mail-Adresse;E-Mail-Typ;E-Mail: Angezeigter Name\r\n\
        Frau;Käthe;;Groß;;kaethe@example.de;SMTP;Käthe Groß (kaethe@example.de)\r\n";
    let polish = "Tytuł;Imię;Nazwisko;Adres;Notatki\r\n;Łucja;Żak;lucja@example.pl;pisała o adam@example.pl\r\n;Jan;;;\r\n;;;;\r\n";
    let thunderbird = "First Name,Last Name,Display Name,Nickname,Primary Email,Secondary Email,Screen Name\n\
        Ola,Nordmann,Ola N.,,ola@example.no,ola2@example.no,\n,,,Kompis,kompis@example.no,,\n";
    let spreadsheet = "Name\tEmail\r\nНина Петрова\tnina@example.ru\r\n";
    let by_hand = "Vorname;Name;Email\n\"Max\" ;Muster;Max <max@example.ch>\n";
    let latin: Vec<u8> = german
        .chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap())
        .collect();

    type Case<'a> = (Vec<u8>, (u32, u32), &'a [(&'a str, &'a str)]);
    let cases: [Case<'_>; 10] = [
        (
            google.into(),
            (3, 1),
            &[
                ("Jürgen Müller", "jm@example.com"),
                ("Jürgen Müller", "j.mueller@example.org"),
                ("Shop, Inc.", "shop@example.com"),
            ],
        ),
        (
            old_google.into(),
            (1, 0),
            &[("山田太郎", "taro@example.jp")],
        ),
        (
            outlook.into(),
            (1, 1),
            &[("Zoë B. Quinn", "zoe@example.com")],
        ),
        (
            utf16(&outlook.replace(',', "\t")),
            (1, 1),
            &[("Zoë B. Quinn", "zoe@example.com")],
        ),
        (
            german.into(),
            (1, 0),
            &[("Käthe Groß", "kaethe@example.de")],
        ),
        (latin, (1, 0), &[("Käthe Groß", "kaethe@example.de")]),
        (polish.into(), (1, 1), &[("", "lucja@example.pl")]),
        (
            thunderbird.into(),
            (3, 0),
            &[
                ("Kompis", "kompis@example.no"),
                ("Ola N.", "ola@example.no"),
                ("Ola N.", "ola2@example.no"),
            ],
        ),
        (
            utf16(spreadsheet),
            (1, 0),
            &[("Нина Петрова", "nina@example.ru")],
        ),
        (
            [b"\xef\xbb\xbf\n", by_hand.as_bytes()].concat(),
            (1, 0),
            &[("Max Muster", "max@example.ch")],
        ),
    ];
    let b = bench().await;
    let dir = chosen(&b);
    for (n, (file, counts, people)) in cases.into_iter().enumerate() {
        assert_eq!(bring(&b, &dir, &file).await.unwrap(), counts, "table {n}");
        assert_eq!(
            all(&b, ContactKind::Saved).await,
            pairs(people),
            "table {n}"
        );
        for c in list(&b.session, page("", ContactKind::All, 0, 100))
            .await
            .unwrap()
            .items
        {
            delete(&b.session, ContactRef { contact_id: c.id })
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn cards_of_every_version_are_understood() {
    let cards = "BEGIN:VCARD\r\nVERSION:2.1\r\nN;CHARSET=ISO-8859-1;ENCODING=QUOTED-PRINTABLE:M=FCller;J=FCrgen;;;\r\n\
        EMAIL;INTERNET:Jm@Example.com\r\nEND:VCARD\r\n\
        BEGIN:VCARD\r\nVERSION:3.0\r\nN:Lee;Ann;;;\r\nFN:Ann Lee\r\nEMAIL;TYPE=INTERNET:ann@example.com\r\n\
        item1.EMAIL;TYPE=INTERNET;TYPE=pref:ann@example.org\r\nEND:VCARD\r\n\
        BEGIN:VCARD\r\nVERSION:4.0\r\nFN:Only a phone\r\nTEL:+1\r\nEND:VCARD\r\n\
        BEGIN:VCARD\r\nVERSION:4.0\r\nFN:Broken\r\nEMAIL:broken@\r\nEND:VCARD\r\n";
    let mut b = bench().await;
    let dir = chosen(&b);
    // Somebody whom the user knows already keeps the name.
    save(&b.session, new("Annie", "ann@example.org"))
        .await
        .unwrap();
    told(&mut b).await;
    assert_eq!(bring(&b, &dir, cards).await.unwrap(), (2, 3));
    assert_eq!(told(&mut b).await, 1);
    let expected = pairs(&[
        ("Ann Lee", "ann@example.com"),
        ("Annie", "ann@example.org"),
        ("Jürgen Müller", "jm@example.com"),
    ]);
    assert_eq!(all(&b, ContactKind::Saved).await, expected);
    assert_eq!(
        bring(&b, &dir, utf16(cards)).await.unwrap(),
        (0, 5),
        "once more"
    );
    assert_eq!(all(&b, ContactKind::Saved).await, expected);
}

#[tokio::test]
async fn what_is_no_address_book_changes_nothing() {
    let b = bench().await;
    let dir = chosen(&b);
    let many = |n: usize| {
        (0..n)
            .map(|i| format!("P{i},p{i}@example.com\n"))
            .collect::<String>()
    };
    let letter = "Received: from a.example by b.example; x\r\nMessage-ID: <1@a.example>\r\nFrom: Ann <ann@example.com>\r\n\r\nHello, you\r\n";
    let files: [(&str, Vec<u8>); 13] = [
        ("empty", b"".to_vec()),
        ("only a heading", b"Name,Email\n".to_vec()),
        ("blank lines", b"\n\n \n,,,\n".to_vec()),
        (
            "without a heading",
            b"Ann,ann@example.com\nBob,bob@example.com\n".to_vec(),
        ),
        (
            "only phones",
            b"BEGIN:VCARD\nFN:Ann\nTEL:1\nEND:VCARD\n".to_vec(),
        ),
        (
            "cut off",
            b"Name,Email\nAnn,ann@example.com\n\"Bob,bob@example.com\n".to_vec(),
        ),
        ("a letter", letter.into()),
        (
            "a picture",
            (0..1 << 20)
                .map(|i: u32| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
                .collect(),
        ),
        (
            "too many",
            format!("Name,Email\n{}", many(MOST_PEOPLE + 1)).into(),
        ),
        (
            "too many cards",
            "BEGIN:VCARD\nEMAIL:a@b.example\nEND:VCARD\n"
                .repeat(MOST_PEOPLE + 1)
                .into(),
        ),
        ("separators", vec![b','; 2 << 20]),
        ("quotes", vec![b'"'; (2 << 20) - 1]),
        (
            "too large",
            [
                &b"Name,Email\nAnn,ann@example.com\n"[..],
                &vec![b'\n'; 20 << 20],
            ]
            .concat(),
        ),
    ];
    for (what, file) in files {
        let start = Instant::now();
        let e = bring(&b, &dir, &file).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Invalid, "{what}: {e:?}");
        // Even on a busy computer: whoever compares each line with all others needs hours.
        assert!(
            start.elapsed() < Duration::from_secs(300),
            "{what} took {:?}",
            start.elapsed()
        );
        assert_eq!(all(&b, ContactKind::All).await, [], "{what}");
    }

    // As many as are allowed, a name that is far too long, and a cell with thousands of addresses.
    let long = "n".repeat(10 << 20);
    let addresses = (0..200_000)
        .map(|i| format!("x{i}@example.com"))
        .collect::<Vec<_>>()
        .join(";");
    let file = format!(
        "Name,Email\n{long},\"{addresses}\"\n{}",
        many(MOST_PEOPLE - 100)
    );
    assert_eq!(
        bring(&b, &dir, file).await.unwrap(),
        (MOST_PEOPLE as u32, 0)
    );
    let first = list(&b.session, page("nnn", ContactKind::All, 0, 1))
        .await
        .unwrap();
    assert_eq!(first.total, 100);
    assert!(first.items[0].name.len() <= 200);
}

#[tokio::test]
async fn what_was_exported_can_be_imported() {
    let b = bench().await;
    let people = [
        ("", "nobody@example.com"),
        (
            "=HYPERLINK(\"http://evil.example\",\"x\")",
            "evil@example.com",
        ),
        ("Anna Lena von \"Quote\", Dr.", "a.l@example.com"),
        ("Back\\slash; and, more", "back@example.com"),
        ("Müller", "m@example.com"),
        ("山田太郎", "taro@example.jp"),
        ("😀 Smile", "smile+tag@example.com"),
    ];
    let mut old = Vec::new();
    for (name, email) in people {
        old.push(save(&b.session, new(name, email)).await.unwrap());
    }
    b.session
        .store
        .block_sender("evil@example.com", true)
        .await
        .unwrap();
    b.session
        .store
        .wrote_to(
            vec![Address {
                name: Some("Collected".into()),
                email: "c@example.com".into(),
            }],
            1,
        )
        .await
        .unwrap();
    let dir = chosen(&b);
    let into = async |name: &str, kind| {
        let path = dir.path().join(name);
        export(
            &b.session,
            ExportContactsReq {
                kind,
                path: text(&path),
            },
        )
        .await
        .map(|()| path)
    };
    let expected = all(&b, ContactKind::Saved).await;
    assert_eq!(expected.len(), people.len());
    let (cards, table) = (
        into("people.vcf", ContactKind::Saved).await.unwrap(),
        into("people.CSV", ContactKind::Saved).await.unwrap(),
    );
    for c in &old {
        delete(&b.session, ContactRef { contact_id: c.id })
            .await
            .unwrap();
    }
    for path in [&cards, &table] {
        let done = import(&b.session, ImportReq { path: text(path) })
            .await
            .unwrap();
        assert_eq!((done.imported, done.skipped), (people.len() as u32, 0));
        let mut there = all(&b, ContactKind::Saved).await;
        for (name, _) in &mut there {
            // In a table it must not be a formula.
            if name.starts_with("'=") {
                name.remove(0);
            }
        }
        there.sort();
        let mut expected = expected.clone();
        expected.sort();
        assert_eq!(there, expected, "{path:?}");
        for c in list(&b.session, page("", ContactKind::Saved, 0, 100))
            .await
            .unwrap()
            .items
        {
            delete(&b.session, ContactRef { contact_id: c.id })
                .await
                .unwrap();
        }
    }
    assert_eq!(
        all(&b, ContactKind::All).await,
        pairs(&[("Collected", "c@example.com")])
    );

    // The kinds, and a file that is replaced.
    let read = |path: &PathBuf| std::fs::read_to_string(path).unwrap();
    into("people.vcf", ContactKind::All).await.unwrap();
    assert!(read(&cards).contains("c@example.com") && !read(&cards).contains("m@example.com"));
    assert_eq!(
        into("saved.csv", ContactKind::Saved)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::NotFound
    );
    let evil = save(&b.session, new("Evil", "evil@example.com"))
        .await
        .unwrap();
    assert!(evil.blocked);
    let blocked = into("blocked.csv", ContactKind::Blocked).await.unwrap();
    assert_eq!(
        read(&blocked),
        "\u{feff}First Name,Last Name,E-mail Address\r\nEvil,,evil@example.com\r\n"
    );
}

/// How Excel and others see it.
#[tokio::test]
async fn a_table_can_be_read_by_other_programs() {
    let b = bench().await;
    for (name, email) in [
        ("Ann \"A.\" Lee", "ann@example.com"),
        ("a;b, c", "b@example.com"),
        ("@SUM(1)", "c@example.com"),
    ] {
        save(&b.session, new(name, email)).await.unwrap();
    }
    let dir = chosen(&b);
    let path = dir.path().join("people.csv");
    export(
        &b.session,
        ExportContactsReq {
            kind: ContactKind::All,
            path: text(&path),
        },
    )
    .await
    .unwrap();
    let script = "import csv, sys\nfor row in csv.reader(open(sys.argv[1], encoding='utf-8-sig', newline='')): print('|'.join(row))";
    let out = std::process::Command::new("python3")
        .args(["-I", "-X", "utf8", "-c", script])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut lines: Vec<_> = std::str::from_utf8(&out.stdout).unwrap().lines().collect();
    assert_eq!(lines.remove(0), "First Name|Last Name|E-mail Address");
    lines.sort_unstable();
    assert_eq!(
        lines,
        [
            "'@SUM(1)||c@example.com",
            "Ann \"A.\"|Lee|ann@example.com",
            "a;b,|c|b@example.com"
        ]
    );
}

#[tokio::test]
async fn only_files_that_the_user_has_chosen() {
    let b = bench().await;
    save(&b.session, new("Ann", "ann@example.com"))
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("people.vcf");
    let out = async |path: &Path| {
        export(
            &b.session,
            ExportContactsReq {
                kind: ContactKind::All,
                path: text(path),
            },
        )
        .await
    };
    let back = async |path: &Path| import(&b.session, ImportReq { path: text(path) }).await;
    assert_eq!(out(&path).await.unwrap_err().kind, ErrorKind::Permission);
    std::fs::write(&path, "BEGIN:VCARD\nEMAIL:x@example.com\nEND:VCARD\n").unwrap();
    assert_eq!(back(&path).await.unwrap_err().kind, ErrorKind::Permission);
    b.session.paths.allow(dir.path().to_owned());
    assert_eq!(back(&path).await.unwrap().imported, 1);

    assert_eq!(back(dir.path()).await.unwrap_err().kind, ErrorKind::Invalid);
    assert_eq!(
        back(&dir.path().join("nothing.vcf"))
            .await
            .unwrap_err()
            .kind,
        ErrorKind::NotFound
    );
    for bad in [dir.path().join("nowhere/people.vcf"), dir.path().to_owned()] {
        let e = out(&bad).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Storage);
        assert!(!e.message.contains("nowhere"), "{e:?}");
    }
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        1,
        "nothing is left behind"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_import_goes_on_without_whoever_asked() {
    let b = bench().await;
    let dir = chosen(&b);
    let table = |of: std::ops::Range<u32>| {
        let rows: String = of.map(|i| format!("P{i},p{i}@example.com\n")).collect();
        format!("Name,Email\n{rows}")
    };
    let paths = [dir.path().join("a.csv"), dir.path().join("b.csv")];
    std::fs::write(&paths[0], table(0..4000)).unwrap();
    std::fs::write(&paths[1], table(2000..6000)).unwrap();
    // Two at once, and nobody waits for the second one any more once it has begun.
    let run = |path: &PathBuf| {
        let (s, path) = (b.session.clone(), text(path));
        tokio::spawn(async move { import(&s, ImportReq { path }).await })
    };
    let (first, second) = (run(&paths[0]), run(&paths[1]));
    let session = b.session.clone();
    let count = async |of: &str| {
        list(&session, page(of, ContactKind::Saved, 0, 0))
            .await
            .unwrap()
            .total
    };
    b.until("the second one has begun", async || {
        count("p4000@example.com").await == 1
    })
    .await;
    second.abort();
    let first = first.await.unwrap().unwrap();
    assert_eq!(first.imported + first.skipped, 4000);
    b.until("everybody is there", async || count("").await == 6000)
        .await;
}
