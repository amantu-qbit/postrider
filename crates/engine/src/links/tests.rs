use super::*;
use crate::accounts::testing::{Nobody, reopen_on};
use crate::host::Host as Desktop;
use crate::testing::Bench;
use crate::testing::server::{FakeServer, Style};
use async_trait::async_trait;
use pr_types::ErrorKind;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const ME: &str = "me@home.example";

fn verdict(url: &str, text: &str) -> Verdict {
    judge(&address(url).unwrap(), text, &[ME.to_owned()], None)
}

/// The kind of a warning, as the list of cases calls it.
fn kind(verdict: &Verdict) -> &'static str {
    let Some(warning) = &verdict.warning else {
        return "ok";
    };
    let kinds = [
        ("The link shows ", "shows"),
        ("What stands before the @ in this address ", "user"),
        ("The name of this site is made to look like ", "like"),
        ("The name of this site mixes ", "mixed"),
        ("The name of this site looks like Latin ", "foreign"),
        ("The address begins with ", "front"),
        ("This address is only a number", "number"),
    ];
    kinds
        .iter()
        .find(|(start, _)| warning.starts_with(start))
        .unwrap_or_else(|| panic!("{warning}"))
        .1
}

/// `\u{200b}` is that character.
fn unescape(text: &str) -> String {
    let mut parts = text.split("\\u{");
    let mut out = parts.next().unwrap().to_owned();
    for part in parts {
        let (code, rest) = part.split_once('}').unwrap();
        out.push(char::from_u32(u32::from_str_radix(code, 16).unwrap()).unwrap());
        out.push_str(rest);
    }
    out
}

#[test]
fn links_are_judged_as_listed() {
    let mut count = BTreeMap::new();
    let mut wrong = Vec::new();
    for line in include_str!("cases.txt")
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let mut parts = line.splitn(3, '|').map(str::trim);
        let (expected, url, text) = (
            parts.next().unwrap(),
            unescape(parts.next().unwrap()),
            unescape(parts.next().unwrap()),
        );
        *count.entry(expected).or_insert(0) += 1;
        assert!(address(&url).is_ok(), "{url}");
        let verdict = verdict(&url, &text);
        if kind(&verdict) != expected.trim_end_matches('!') {
            wrong.push(format!("{line}\n    {:?}", verdict.warning));
        }
    }
    println!("{} links: {count:?}", count.values().sum::<usize>());
    assert!(
        wrong.is_empty(),
        "{} are judged differently:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// Whatever is around it, an address is found, and the same one as in the link is never a reason.
#[test]
fn punctuation_does_not_matter() {
    let around = [
        "{}",
        " {} ",
        "({})",
        "[{}]",
        "<{}>",
        "\"{}\"",
        "'{}'",
        "\u{201c}{}\u{201d}",
        "\u{201e}{}\u{201c}",
        "\u{bb}{}\u{ab}",
        "{}.",
        "{},",
        "{}!",
        "{}?",
        "{}:",
        "{};",
        "{}\u{2026}",
        "*{}*",
        "_{}_",
        "~{}~",
        "`{}`",
        "|{}|",
        "- {}",
        "\u{2022}{}",
        "\u{2192} {}",
        "{} \u{2192}",
        "{}\u{2192}",
        "{} >",
        "{} \u{bb}",
        "{}\u{a0}\u{bb}",
        "\u{1f449}{}\u{1f448}",
        "\n{}\n",
        "\t{}\t",
        "www:{}",
        "URL:{}",
        "{}|{}",
        "{}/{}",
        "{},{}",
        "{}\u{200b}",
        "\u{200b}{}",
        "\u{202a}{}\u{202c}",
        "{}\u{ad}",
        "{}\u{2122}",
        "Visit {} now",
        "Visit:{}",
        "\u{3010}{}\u{3011}",
        "\u{300c}{}\u{300d}",
        "\u{ff08}{}\u{ff09}",
    ];
    let names = [
        "example.com",
        "Example.COM",
        "www.example.com",
        "https://example.com",
        "http://www.example.com/a",
        "example.com/a?b=c",
    ];
    for frame in around {
        for name in names {
            let text = frame.replace("{}", name);
            assert_eq!(
                kind(&verdict("https://example.com/", &text)),
                "ok",
                "{text:?}"
            );
            assert_eq!(
                kind(&verdict("https://evil.example/", &text)),
                "shows",
                "{text:?}"
            );
        }
    }
}

/// In messages without markup, the text of a link is the link.
#[test]
fn a_confirmed_sender_may_show_their_own_address() {
    let through = |named: &[&str], url: &str, text: &str| {
        let sender = Confirmed {
            domain: "example.com".into(),
            named: named.iter().map(|n| (*n).to_owned()).collect(),
        };
        let own = [ME.to_owned()];
        kind(&judge(&address(url).unwrap(), text, &own, Some(&sender)))
    };
    let from = |url: &str, text: &str| through(&["u1234567.wl.sendgrid.net"], url, text);
    let counted = "https://u1234567.ct.sendgrid.net/ls/click?upn=u001.AbCdEf";
    for text in [
        "example.com",
        "https://www.example.com/events",
        "Shop.Example.com",
    ] {
        assert_eq!(kind(&verdict(counted, text)), "shows");
        assert_eq!(from(counted, text), "ok", "{text}");
    }
    // The header names the service by another of its names.
    let counted_elsewhere = "https://r20.rs6.net/tn.jsp?f=001Ab";
    assert_eq!(
        through(
            &["shop.example", "visitor.constantcontact.com"],
            counted_elsewhere,
            "example.com"
        ),
        "ok"
    );
    // A stranger can write a comment that the sender passes on, but not into the header.
    for (named, url) in [
        (&[][..], counted),
        (&["example.com"], counted),
        (&["mail1.mcsv.net"], counted),
        (&["u1234567.wl.sendgrid.net"], "https://evil.example/login"),
        (&["u1234567.wl.sendgrid.net"], "https://bit.ly/3xYz"),
        // Not even where the header names it, unless it is one of the services that are known.
        (&["evil.example"], "https://evil.example/login"),
        (&["bit.ly"], "https://bit.ly/3xYz"),
    ] {
        assert_eq!(
            through(named, url, "example.com"),
            "shows",
            "{named:?} {url}"
        );
    }
    // Nobody else's, not even next to their own.
    for text in ["paypal.com", "example.com or paypal.com", "example.org"] {
        assert_eq!(from(counted, text), "shows", "{text}");
    }
}

#[test]
fn a_link_that_shows_itself_shows_nothing_else() {
    for line in include_str!("cases.txt")
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let typed = unescape(line.split('|').nth(1).unwrap().trim());
        let url = address(&typed).unwrap();
        for text in [
            typed.clone(),
            url.to_string(),
            format!("<{url}>"),
            format!("{url}."),
            format!("See {typed} for more"),
        ] {
            let verdict = verdict(&typed, &text);
            assert!(
                !["shows"].contains(&kind(&verdict)) || !url.username().is_empty(),
                "{text}: {:?}",
                verdict.warning
            );
        }
    }
}

#[test]
fn warnings_say_where_a_link_leads() {
    let warning = |url: &str, text: &str| verdict(url, text).warning.unwrap();
    let all = [
        (
            warning("https://www.evil.example/a", "www.paypal.com"),
            "The link shows paypal.com, but leads to evil.example.",
        ),
        (
            warning("https://www.paypa1.com/", "https://www.paypal.com/signin"),
            "The link shows paypal.com, but leads to paypa1.com. That name is made to look like paypal.",
        ),
        (
            warning("https://bit.ly/abc", "www.paypal.com"),
            "The link shows paypal.com, but leads to bit.ly. It passes visitors on, and where they end up cannot be seen \
             from here.",
        ),
        (
            warning("https://www.paypal.com@evil.example/", "www.paypal.com"),
            "The link shows paypal.com, but leads to evil.example. What stands before the @ is only a user name.",
        ),
        (
            warning("https://www.paypal.com@evil.example:8080/", ""),
            "What stands before the @ in this address is only a user name. The link leads to evil.example on the unusual \
             port 8080.",
        ),
        (
            warning("https://login.p\u{430}ypal.com/", ""),
            "The name of this site is made to look like paypal. It is a different one: xn--pypal-4ve.com.",
        ),
        (
            warning("https://www.paypal.com.evil.example/", ""),
            "The address begins with paypal.com, but the link leads to evil.example.",
        ),
        (
            warning("http://3405803783:81/", ""),
            "This address is only a number, while web sites usually have a name. The link leads to 203.0.113.7 on the \
             unusual port 81.",
        ),
        (
            warning("https://evil.example/", "https://m\u{fc}ller.de"),
            "The link shows xn--mller-kva.de, but leads to evil.example.",
        ),
    ];
    for (warning, expected) in all {
        assert_eq!(warning, expected);
    }
    // The button of the dialog has the complete name.
    assert_eq!(
        verdict("https://login.p\u{430}ypal.com/", "").host,
        "login.xn--pypal-4ve.com"
    );
    assert_eq!(
        verdict(
            "https://eur01.safelinks.protection.outlook.com/?url=https%3A%2F%2Fevil.example",
            "a.com"
        )
        .host,
        "evil.example"
    );
}

#[test]
fn a_row_of_true_addresses_does_not_hide_a_false_one() {
    let link = "https://example.net/login";
    let same = "https://example.net/ ".repeat(100);
    let related: String = (0..100)
        .map(|n| format!("https://shop{n}.example.net/ "))
        .collect();
    for row in [same, related] {
        assert_eq!(kind(&verdict(link, &row)), "ok");
        let text = format!("{row} https://paypal.com/");
        assert_eq!(kind(&verdict(link, &text)), "shows", "{text}");
    }
}

#[test]
fn the_longest_names_fit_into_a_warning() {
    let long = "x".repeat(63);
    let url = format!("https://{long}.{long}.{long}.example.com/");
    let text = format!("https://{}.example", vec![long.as_str(); 40].join("."));
    let Verdict { warning, .. } = verdict(&url, &text);
    let warning = warning.unwrap();
    assert!(
        warning.len() < 400 && warning.contains("example.com"),
        "{warning}"
    );
}

// ── Opening ──

#[test]
fn only_web_pages_can_be_opened() {
    for bad in [
        "",
        " ",
        "example.com",
        "www.example.com",
        "//example.com/",
        "/path",
        "#part",
        "?a=b",
        "https:",
        "https://",
        "http:///",
        "https://?a",
        "https://exa mple.com/",
        "https://exa<mple.com/",
        "https://[::1/",
        "https://example.com:99999/",
        "https://xn--a.example/",
        "https://.../",
        "javascript:alert(1)",
        "JavaScript://example.com/%0aalert(1)",
        " javascript:alert(1)",
        "java\nscript:alert(1)",
        "data:text/html,<script>alert(1)</script>",
        "vbscript:x",
        "file:///etc/passwd",
        "file://example.com/share",
        "ftp://example.com/",
        "mailto:ann@example.org",
        "tel:+491234",
        "blob:https://example.com/1",
        "about:blank",
        "chrome://settings",
        "ms-msdt:/id",
        "search-ms:query=x",
        "ssh://example.com",
        "pr-link:1/2",
        "view-source:https://example.com/",
        "C:\\Windows\\calc.exe",
        "\\\\example.com\\share",
        "-https://example.com/",
        "\0https://example.com\0evil/",
    ] {
        let e = address(bad).map(|u| u.to_string()).expect_err(bad);
        assert_eq!(e.kind, ErrorKind::Invalid, "{bad:?}");
    }
}

#[test]
fn a_browser_gets_a_clean_address() {
    for (typed, clean) in [
        ("https://example.com", "https://example.com/"),
        (" https://example.com/a \r\n", "https://example.com/a"),
        ("HTTPS://EXAMPLE.COM/Path", "https://example.com/Path"),
        ("https:\\\\example.com\\a", "https://example.com/a"),
        ("https:/example.com", "https://example.com/"),
        ("ht\ntps://exam\tple.com/a\r\nb", "https://example.com/ab"),
        (
            "https://example.com/a b\"<c>`{d}\u{0}\u{7f}",
            "https://example.com/a%20b%22%3Cc%3E%60%7Bd%7D%00%7F",
        ),
        (
            "https://example.com/?q=a b\"'<>\u{e4}#x y\"\u{202e}",
            "https://example.com/?q=a%20b%22%27%3C%3E%C3%A4#x%20y%22%E2%80%AE",
        ),
        (
            "https://b\u{fc}cher.example/\u{fc}",
            "https://xn--bcher-kva.example/%C3%BC",
        ),
        ("https://example\u{3002}com/", "https://example.com/"),
        ("https://exa\u{ad}mple.com/", "https://example.com/"),
        ("https://example.com:443/", "https://example.com/"),
        ("http://example.com:80/", "http://example.com/"),
        ("http://0x7f.1/", "http://127.0.0.1/"),
        (
            "https://us er:pa ss@example.com/",
            "https://us%20er:pa%20ss@example.com/",
        ),
        (
            "https://example.com/%0d%0aSet-Cookie:x",
            "https://example.com/%0d%0aSet-Cookie:x",
        ),
    ] {
        assert_eq!(address(typed).unwrap().as_str(), clean, "{typed:?}");
    }
}

#[test]
fn addresses_are_limited_in_length() {
    let of = |n: usize| format!("https://example.com/{}", "a".repeat(n - 20));
    assert_eq!(
        address(&of(MAX_ADDRESS)).unwrap().as_str().len(),
        MAX_ADDRESS
    );
    // Three bytes each when they are written properly.
    let blanks = format!("https://example.com/{}x", " ".repeat(MAX_ADDRESS / 3));
    for long in [of(MAX_ADDRESS + 1), of(MAX_RAW + 1), of(50 << 20), blanks] {
        assert!(address(&long).unwrap_err().message.contains("too long"));
    }
}

/// A desktop that writes down what it is asked for.
#[derive(Default)]
struct Recorder {
    opened: Mutex<Vec<String>>,
    broken: Mutex<bool>,
}

#[async_trait]
impl Desktop for Recorder {
    async fn read_key(&self) -> Result<Option<Zeroizing<Vec<u8>>>> {
        Err(Error::unsupported("no keychain"))
    }
    async fn write_key(&self, _: &[u8]) -> Result<()> {
        Err(Error::unsupported("no keychain"))
    }
    async fn delete_key(&self) -> Result<()> {
        Ok(())
    }
    async fn open_url(&self, url: &str) -> Result<()> {
        if *self.broken.lock().unwrap() {
            return Err(Error::internal("There is no browser"));
        }
        self.opened.lock().unwrap().push(url.to_owned());
        Ok(())
    }
    async fn open_file(&self, _: &Path) -> Result<()> {
        Ok(())
    }
}

fn run(f: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(f);
}

fn click(url: &str, text: &str, confirmed: bool) -> OpenUrlReq {
    OpenUrlReq {
        url: url.into(),
        text: Some(text.into()),
        message_id: None,
        confirmed,
    }
}

#[test]
fn a_deceptive_link_is_opened_when_the_user_insists() {
    run(async {
        let desktop = Arc::new(Recorder::default());
        let opened = || std::mem::take(&mut *desktop.opened.lock().unwrap());
        let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
        reopen_on(&mut b, desktop.clone(), Nobody, 1).await;
        let s = &b.session;

        let res = open_url(s, click("https://EXAMPLE.com/a b", "Read more", false))
            .await
            .unwrap();
        assert_eq!(
            res,
            OpenUrlRes {
                opened: true,
                warning: None,
                host: "example.com".into()
            }
        );
        assert_eq!(opened(), ["https://example.com/a%20b"]);
        // One of the interface itself.
        open_url(
            s,
            OpenUrlReq {
                url: "https://example.com/".into(),
                text: None,
                message_id: None,
                confirmed: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(opened().len(), 1);

        let res = open_url(s, click("https://evil.example/a", "www.paypal.com", false))
            .await
            .unwrap();
        assert!(
            !res.opened
                && res.host == "evil.example"
                && res.warning.unwrap().contains("paypal.com")
        );
        assert!(opened().is_empty());
        let res = open_url(s, click("https://evil.example/a", "www.paypal.com", true))
            .await
            .unwrap();
        assert_eq!(
            res,
            OpenUrlRes {
                opened: true,
                warning: None,
                host: "evil.example".into()
            }
        );
        assert_eq!(opened(), ["https://evil.example/a"]);

        for confirmed in [false, true] {
            let e = open_url(s, click("javascript:alert(1)", "Read more", confirmed))
                .await
                .unwrap_err();
            assert_eq!(e.kind, ErrorKind::Invalid);
        }
        assert!(opened().is_empty());
        *desktop.broken.lock().unwrap() = true;
        let e = open_url(s, click("https://example.com/", "Read more", false))
            .await
            .unwrap_err();
        assert_eq!(e.message, "There is no browser");
    });
}

#[test]
fn addresses_of_the_user_are_those_of_accounts_and_identities() {
    run(async {
        let b = Bench::new(FakeServer::new(Style::Folders)).await;
        let s = &b.session;
        let mut other = s.store.account(b.id).await.unwrap().identities.remove(0);
        (other.id, other.email) = (pr_types::IdentityId(0), "Ann@Work.example.net".into());
        s.store.save_identity(other).await.unwrap();
        let profile = "https://example.us5.list-manage.com/profile?u=1";
        for (text, opened) in [
            ("ME@example.com", true),
            ("ann@work.example.net", true),
            ("bob@work.example.net", false),
        ] {
            assert_eq!(
                open_url(s, click(profile, text, false))
                    .await
                    .unwrap()
                    .opened,
                opened,
                "{text}"
            );
        }
        // The data can be damaged. The link still works, with a question too many.
        s.store.close().await.unwrap();
        assert!(
            !open_url(s, click(profile, "me@example.com", false))
                .await
                .unwrap()
                .opened
        );
        assert!(
            open_url(s, click(profile, "Read more", false))
                .await
                .unwrap()
                .opened
        );
    });
}

// ── Whoever wants to keep us busy ──

#[test]
fn the_strangest_links_take_no_time() {
    let much = |part: &str| part.repeat((1 << 20) / part.len());
    let many = |part: &str| part.repeat(8000 / part.len());
    let texts = [
        much("a."),
        much("a.com "),
        much("www."),
        much("www.a.com"),
        much("https://"),
        much("https://a.com@"),
        much("@"),
        much("a@"),
        much("a@b.com,"),
        much("\u{202e}moc.a "),
        much("\u{300}"),
        much("e\u{301}\u{323}"),
        much("\u{fdfa}"),
        much("xn--a."),
        much("xn--bcher-kva.de "),
        much("p\u{430}ypal.com,"),
        much("-"),
        much("\0"),
        much(" ."),
        much("[::1]"),
        much("\u{1f468}\u{200d}\u{1f469}"),
        much("http:[a.com]"),
        format!("https://{}", much("a")),
        format!("{}.com", much("a")),
    ];
    let nested = (0..12).fold(String::from("https://evil.example/"), |url, _| {
        let inner: String = url::form_urlencoded::byte_serialize(url.as_bytes()).collect();
        format!("https://a.safelinks.protection.outlook.com/?url={inner}")
    });
    let hosts = [
        many("a."),
        many("a-"),
        many("paypa1-"),
        many("paypal.com."),
        many("xn--pypal-4ve."),
        many("1."),
    ];
    let mut urls: Vec<String> = hosts
        .iter()
        .map(|h| format!("https://{h}example.com/"))
        .collect();
    urls.push(format!("https://{}@example.com/", many("a:")));
    urls.push(format!("https://urldefense.com/v3/__{}", many("https://")));
    urls.push(format!("https://protect.checkpoint.com/v2/{}", many("___")));
    urls.push(format!("https://www.google.com/url?{}", many("q=&")));
    urls.push(nested.get(..8000).unwrap_or(&nested).to_owned());
    urls.push("https://example.com/".into());
    // Some of these are not even addresses.
    let urls: Vec<Url> = urls.iter().filter_map(|url| address(url).ok()).collect();
    assert!(urls.len() > 8);
    let (long, usual) = (&urls[0], urls.last().unwrap());
    let all = urls
        .iter()
        .map(|url| (url, "www.paypal.com"))
        .chain(texts.iter().flat_map(|t| [(long, &**t), (usual, &**t)]));
    let mut slowest = (Duration::ZERO, String::new());
    for (url, text) in all {
        let start = Instant::now();
        judge(url, text, &[ME.to_owned()], None);
        let took = start.elapsed();
        if took > slowest.0 {
            slowest = (
                took,
                format!(
                    "{:.40} and {:?}",
                    url.as_str(),
                    text.chars().take(12).collect::<String>()
                ),
            );
        }
    }
    println!("the slowest took {slowest:?}");
    // Without optimisation, and on a computer that has other things to do.
    assert!(slowest.0 < Duration::from_secs(5), "{slowest:?}");
}

/// Texts put together from what is difficult about them. It must not panic, whatever comes out.
#[test]
fn nothing_that_can_be_written_is_a_problem() {
    const PARTS: &[&str] = &[
        "a",
        "b",
        "example",
        "paypal",
        ".com",
        ".",
        "..",
        "...",
        "/",
        "//",
        "://",
        "https",
        "http:",
        "https://",
        "www.",
        "@",
        ":",
        ":80",
        ":x",
        "-",
        "_",
        " ",
        "\n",
        "\t",
        "?",
        "#",
        "%",
        "%2f",
        "%00",
        "[",
        "]",
        "[::1]",
        "(",
        ")",
        "<",
        ">",
        "\"",
        "\\",
        "\0",
        "0",
        "1.2.3.4",
        "\u{200b}",
        "\u{202e}",
        "\u{2066}",
        "\u{ad}",
        "\u{300}",
        "\u{e4}",
        "\u{430}",
        "\u{3002}",
        "\u{2026}",
        "\u{1f600}",
        "\u{fdfa}",
        "\u{130}",
        "\u{df}",
        "xn--",
        "xn--pypal-4ve",
        ".co.uk",
        "github.io",
        "co.uk",
        "\u{4e2d}",
        "\u{627}",
        "\u{5d0}",
        "\u{e0001}",
        "=",
        "&",
        "+",
        "safelinks.protection.outlook.com/?url=",
        "urldefense.com/v3/__",
        "__;",
        "secure-web.cisco.com/",
    ];
    // The same ones every time.
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state % n as u64).unwrap()
    };
    let (mut links, mut warnings) = (0, 0);
    for _ in 0..10_000 {
        let mut some = |n: usize| {
            (0..next(n) + 1)
                .map(|_| PARTS[next(PARTS.len())])
                .collect::<String>()
        };
        let (url, text) = (format!("https://{}", some(8)), some(12));
        addresses(
            &text,
            Hints {
                target: "github.com",
                own: &[ME.to_owned()],
            },
        );
        if let Ok(url) = address(&url) {
            links += 1;
            let verdict = judge(&url, &text, &[ME.to_owned()], None);
            assert!(verdict.host.is_ascii() && !verdict.host.is_empty(), "{url}");
            if let Some(warning) = verdict.warning {
                warnings += 1;
                assert!(
                    !warning.contains(char::is_control) && warning.len() < 500,
                    "{warning}"
                );
            }
        }
    }
    println!("{links} links, {warnings} warnings");
    assert!(links > 1000 && warnings > 300);
}
