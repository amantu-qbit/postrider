//! Attaching files, and taking them away.

use super::*;
use crate::testing::Bench;
use crate::testing::server::{FakeServer, Style};
use crate::writing::Beginning;
use crate::writing::testing::{PNG, bytes, empty, idle, paste, raw, received, save, stored};
use pr_types::api::{AppEvent, Draft};
use pr_types::{ErrorKind, MessageSource};
use std::path::PathBuf;
use std::time::Duration;

/// A file that the user has chosen.
fn chosen(b: &Bench, dir: &tempfile::TempDir, name: &str, data: &[u8]) -> AttachSource {
    let path = dir.path().join(name);
    std::fs::write(&path, data).unwrap();
    allowed(b, path)
}

fn allowed(b: &Bench, path: PathBuf) -> AttachSource {
    b.session.paths.allow(path.clone());
    AttachSource::Path {
        path: path.to_str().unwrap().into(),
    }
}

fn data(name: &str, mime: &str, data: &[u8]) -> AttachSource {
    AttachSource::Bytes {
        name: name.into(),
        mime: mime.into(),
        base64: STANDARD.encode(data),
    }
}

async fn try_attach(
    b: &Bench,
    draft: &Draft,
    source: AttachSource,
    inline: bool,
) -> Result<DraftAttachment> {
    attach(
        &b.session,
        AttachReq {
            draft_id: draft.id,
            source,
            inline,
        },
    )
    .await
}

async fn content(b: &Bench, draft: &Draft, a: &DraftAttachment) -> Vec<u8> {
    let (found, file) = b.session.store.draft_file(draft.id, &a.id).await.unwrap();
    assert_eq!(
        DraftAttachment {
            preview_url: a.preview_url.clone(),
            ..found
        },
        *a
    );
    let source: Arc<dyn MessageSource> = Arc::new(file);
    bytes(&source).await.to_vec()
}

#[tokio::test]
async fn a_file_is_copied_and_the_original_may_go() {
    let (b, dir) = (idle().await, tempfile::tempdir().unwrap());
    let draft = empty(&b).await;
    let long: Vec<u8> = (0..700_000u32).map(|n| (n % 251) as u8).collect();
    let a = try_attach(&b, &draft, chosen(&b, &dir, "Räum plan.PDF", &long), false)
        .await
        .unwrap();
    std::fs::remove_file(dir.path().join("Räum plan.PDF")).unwrap();
    assert_eq!(
        (a.name.as_str(), a.mime.as_str(), a.size),
        ("Räum plan.PDF", "application/pdf", 700_000)
    );
    assert_eq!(
        (&a.content_id, &a.preview_url, a.was_encrypted),
        (&None, &None, false)
    );
    assert_eq!(content(&b, &draft, &a).await, long);

    let nothing = try_attach(&b, &draft, chosen(&b, &dir, "empty", b""), false)
        .await
        .unwrap();
    assert_eq!(
        (nothing.size, nothing.mime.as_str()),
        (0, "application/octet-stream")
    );
    let picture = try_attach(&b, &draft, chosen(&b, &dir, "scan.pdf", PNG), true)
        .await
        .unwrap();
    assert_eq!(picture.mime, "image/png", "it says so itself");
    assert_eq!(
        picture.preview_url.as_deref(),
        Some(format!("pr-resource://localhost/draft/{}/{}", draft.id, picture.id).as_str())
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn only_files_that_were_chosen_and_are_files() {
    let (b, dir) = (idle().await, tempfile::tempdir().unwrap());
    let draft = empty(&b).await;
    let secret = dir.path().join("secret");
    std::fs::write(&secret, "x").unwrap();
    let unknown = AttachSource::Path {
        path: secret.to_str().unwrap().into(),
    };
    let folder = dir.path().join("folder");
    std::fs::create_dir(&folder).unwrap();
    let pipe = dir.path().join("pipe");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    for (what, source, kind) in [
        ("not chosen", unknown, ErrorKind::Permission),
        ("a folder", allowed(&b, folder), ErrorKind::Invalid),
        (
            "a pipe, which would wait for ever",
            allowed(&b, pipe),
            ErrorKind::Invalid,
        ),
        (
            "a device, which has no end",
            allowed(&b, "/dev/zero".into()),
            ErrorKind::Invalid,
        ),
        (
            "gone",
            allowed(&b, dir.path().join("gone")),
            ErrorKind::Storage,
        ),
        (
            "longer than it says",
            allowed(&b, "/proc/self/status".into()),
            ErrorKind::Conflict,
        ),
    ] {
        let e = tokio::time::timeout(
            Duration::from_secs(10),
            try_attach(&b, &draft, source, false),
        )
        .await;
        let e = e
            .unwrap_or_else(|_| panic!("{what}: it hangs"))
            .unwrap_err();
        assert_eq!(e.kind, kind, "{what}: {}", e.message);
        assert!(
            !e.message.contains(dir.path().to_str().unwrap()) && e.detail.is_none(),
            "{what}: {}",
            e.message
        );
    }
    assert!(
        try_attach(
            &b,
            &draft,
            AttachSource::Path {
                path: "../x".into()
            },
            false
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn half_a_file_is_an_error() {
    let b = idle().await;
    for (says, has, is_whole) in [
        (5, "12345", true),
        (6, "12345", false),
        (4, "12345", false),
        (0, "", true),
    ] {
        let mut to = Incoming::new(&b.session, MOST).unwrap();
        let copied = copy_exactly(&mut has.as_bytes(), says, &mut to).await;
        assert_eq!(copied.is_ok(), is_whole, "{says} {has}");
    }
}

#[tokio::test]
async fn what_is_pasted_arrives_whole_or_not_at_all() {
    let b = idle().await;
    let draft = empty(&b).await;
    // Around the size of the pieces it is taken in.
    for length in [
        0,
        1,
        2,
        3,
        CHUNK / 4 * 3 - 1,
        CHUNK / 4 * 3,
        CHUNK / 4 * 3 + 1,
        700_001,
    ] {
        let bytes: Vec<u8> = (0..length).map(|n| (n % 253) as u8).collect();
        let a = try_attach(
            &b,
            &draft,
            data("x.bin", "application/x-thing", &bytes),
            false,
        )
        .await
        .unwrap();
        assert!(content(&b, &draft, &a).await == bytes, "{length}");
        assert_eq!(a.mime, "application/x-thing");
        detach(
            &b.session,
            DetachReq {
                draft_id: draft.id,
                attachment_id: a.id,
            },
        )
        .await
        .unwrap();
    }
    for bad in ["*", "abc", "ab==cd==", "YWJj\n", "====="] {
        let source = AttachSource::Bytes {
            name: "x".into(),
            mime: String::new(),
            base64: bad.into(),
        };
        assert_eq!(
            try_attach(&b, &draft, source, false)
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Invalid,
            "{bad:?}"
        );
    }
    assert_eq!(
        b.session
            .writing
            .begun(draft.id)
            .map_or(0, |b| b.files.len()),
        0
    );
}

#[tokio::test]
async fn names_and_types_can_be_anything() {
    let b = idle().await;
    let draft = empty(&b).await;
    for (name, mime, content, inline, want_name, want_mime) in [
        ("", "", &b"x"[..], false, "file", "application/octet-stream"),
        (
            "../../etc/passwd",
            "text/html\r\nBcc: x",
            b"root",
            false,
            "passwd",
            "application/octet-stream",
        ),
        (
            "photo.png",
            "image/png",
            b"<script>",
            true,
            "photo.png",
            "application/octet-stream",
        ),
        (
            "image.png",
            "image/png",
            PNG,
            true,
            "image.png",
            "image/png",
        ),
        (
            "a\u{202e}gnp.exe",
            "image/png",
            b"MZ",
            true,
            "agnp.exe",
            "application/octet-stream",
        ),
    ] {
        let a = try_attach(&b, &draft, data(name, mime, content), inline)
            .await
            .unwrap();
        assert_eq!(
            (a.name.as_str(), a.mime.as_str()),
            (want_name, want_mime),
            "{name}"
        );
        let is_picture = content == PNG;
        assert_eq!(
            (a.content_id.is_some(), a.preview_url.is_some()),
            (is_picture, is_picture),
            "{name}"
        );
    }
}

#[tokio::test]
async fn all_files_together_have_a_limit() {
    let (b, dir) = (idle().await, tempfile::tempdir().unwrap());
    let mut draft = empty(&b).await;
    // Says how large it is, and takes no space.
    let path = dir.path().join("film.mkv");
    std::fs::File::create(&path)
        .unwrap()
        .set_len(MOST + 1)
        .unwrap();
    let e = try_attach(&b, &draft, allowed(&b, path), false)
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Quota);

    // As if a large file had been attached.
    let large = DraftAttachment {
        size: MOST - 10,
        ..paste(&b, &draft, "large", b"").await
    };
    let begun = Beginning {
        files: vec![large],
        ..Beginning::default()
    };
    b.session.writing.begin(draft.id, begun);
    // Neither of them knows of the other while it is copied.
    let both = tokio::join!(
        try_attach(&b, &draft, data("a", "", b"123456"), false),
        try_attach(&b, &draft, data("b", "", b"123456"), false)
    );
    let kinds = [both.0, both.1].map(|r| r.err().map(|e| e.kind));
    assert!(
        kinds.contains(&None) && kinds.contains(&Some(ErrorKind::Quota)),
        "{kinds:?}"
    );
    assert!(
        try_attach(&b, &draft, data("c", "", b"1234"), false)
            .await
            .is_ok()
    );
    assert!(
        try_attach(&b, &draft, data("d", "", b"1"), false)
            .await
            .is_err()
    );
    // From here on the store knows.
    save(&b, &mut draft).await;
    assert!(
        try_attach(&b, &draft, data("d", "", b"1"), false)
            .await
            .is_ok()
    );
    assert_eq!(stored(&b, draft.id).await.attachments.len(), 4);
}

#[tokio::test]
async fn many_files_at_once() {
    let b = idle().await;
    let mut draft = empty(&b).await;
    let mut all = tokio::task::JoinSet::new();
    for n in 0..20u8 {
        let (s, draft_id) = (b.session.clone(), draft.id);
        let source = data(&format!("{n}.bin"), "", &vec![n; 100_000 + usize::from(n)]);
        all.spawn(async move {
            attach(
                &s,
                AttachReq {
                    draft_id,
                    source,
                    inline: false,
                },
            )
            .await
            .unwrap()
        });
    }
    all.join_all().await;
    save(&b, &mut draft).await;
    let files = stored(&b, draft.id).await.attachments;
    assert_eq!(files.len(), 20);
    for a in files {
        let n: u8 = a.name.strip_suffix(".bin").unwrap().parse().unwrap();
        assert!(content(&b, &draft, &a).await == vec![n; 100_000 + usize::from(n)]);
    }
}

#[tokio::test]
async fn a_request_that_was_dropped_attaches_nothing() {
    let (b, dir) = (idle().await, tempfile::tempdir().unwrap());
    let mut draft = empty(&b).await;
    let source = chosen(&b, &dir, "large", &vec![7; 30_000_000]);
    for wait in [0, 1, 5, 10] {
        let attaching = try_attach(&b, &draft, source.clone(), false);
        assert!(
            tokio::time::timeout(Duration::from_millis(wait), attaching)
                .await
                .is_err(),
            "it was too fast"
        );
    }
    save(&b, &mut draft).await;
    assert_eq!(stored(&b, draft.id).await.attachments, []);
}

#[tokio::test]
async fn parts_of_messages() {
    for style in [Style::Folders, Style::Labels] {
        let mut b = Bench::new(FakeServer::new(style)).await;
        let mail = raw(
            "From: ann@example.org\nTo: me@example.com\nSubject: Plans\nMessage-ID: <1@example.org>\nMIME-Version: 1.0\n\
             Content-Type: multipart/mixed; boundary=b",
            "--b\nContent-Type: text/plain\n\nHere\n--b\nContent-Type: application/x-plan; name=\"../plan.bin\"\n\
             Content-Disposition: attachment\nContent-Transfer-Encoding: base64\n\nAAECAwQF\n--b--\n",
        );
        let id = received(&mut b, mail, "Plans").await;
        let mut draft = empty(&b).await;
        let part = |part: &str| AttachSource::Part {
            message_id: id,
            part: part.into(),
        };
        let a = try_attach(&b, &draft, part("2"), false).await.unwrap();
        assert_eq!(
            (a.name.as_str(), a.mime.as_str(), a.was_encrypted),
            ("plan.bin", "application/x-plan", false)
        );
        assert_eq!(content(&b, &draft, &a).await, [0, 1, 2, 3, 4, 5]);
        let e = try_attach(&b, &draft, part("7"), false).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::NotFound, "{style:?}");
        save(&b, &mut draft).await;
        assert_eq!(stored(&b, draft.id).await.attachments.len(), 1);
    }
}

#[tokio::test]
async fn the_conversation_shows_the_files_of_its_draft() {
    let mut b = idle().await;
    let mut draft = empty(&b).await;
    let unseen = try_attach(&b, &draft, data("a.txt", "", b"a"), false)
        .await
        .unwrap();
    let thread = save(&b, &mut draft).await.thread_id;
    let told = |e: &AppEvent| match e {
        AppEvent::ThreadsChanged {
            thread_ids: Some(t),
            ..
        } if t.contains(&thread) => Some(()),
        _ => None,
    };
    b.event("it was saved", told).await;
    try_attach(&b, &draft, data("b.txt", "", b"b"), false)
        .await
        .unwrap();
    b.event("a file was attached", told).await;
    detach(
        &b.session,
        DetachReq {
            draft_id: draft.id,
            attachment_id: unseen.id.clone(),
        },
    )
    .await
    .unwrap();
    b.event("a file was taken away", told).await;
    // Once more, by another click.
    detach(
        &b.session,
        DetachReq {
            draft_id: draft.id,
            attachment_id: unseen.id,
        },
    )
    .await
    .unwrap();
    assert_eq!(stored(&b, draft.id).await.attachments.len(), 1);
    let gone = pr_types::DraftId(4711);
    assert!(
        detach(
            &b.session,
            DetachReq {
                draft_id: gone,
                attachment_id: "x".into()
            }
        )
        .await
        .is_err()
    );
    assert!(
        attach(
            &b.session,
            AttachReq {
                draft_id: gone,
                source: data("a", "", b"a"),
                inline: false
            }
        )
        .await
        .is_err()
    );
}
