//! Attachments that are opened or saved, and messages as files.

use super::*;
use crate::reading::{attachment_open, attachment_save, clear_opened};
use crate::testing::server::{Call, Fault};
use pr_types::ErrorKind;
use pr_types::api::{OpenAttachmentReq, OpenAttachmentRes, SaveAttachmentsReq, SavedPaths};
use std::time::Duration;
use tokio::sync::Notify;

const PDF: &[u8] = b"%PDF-1.4 not really";

/// The place of a file in the last message of a conversation.
pub(super) async fn part(b: &Bench, subject: &str, name: &str) -> (MessageId, String) {
    let m = message(b, subject).await;
    let found = m.attachments.iter().find(|a| a.name == name);
    let found = found.unwrap_or_else(|| panic!("no {name:?} in {:?}", m.attachments));
    (m.id, found.part.clone())
}

pub(super) async fn open(
    b: &Bench,
    (message_id, part): (MessageId, String),
    confirmed: bool,
) -> Result<OpenAttachmentRes> {
    attachment_open(
        &b.session,
        OpenAttachmentReq {
            message_id,
            part,
            confirmed,
        },
    )
    .await
}

pub(super) async fn save(
    b: &Bench,
    message_id: MessageId,
    parts: &[&str],
    path: Option<&Path>,
) -> Result<SavedPaths> {
    let parts = parts.iter().map(|p| (*p).to_owned()).collect();
    let path = path.map(|p| p.to_str().unwrap().to_owned());
    attachment_save(
        &b.session,
        SaveAttachmentsReq {
            message_id,
            parts,
            path,
        },
    )
    .await
}

fn opened(b: &Bench) -> PathBuf {
    b.session.options.opened_dir.clone()
}

/// Report, program, picture inside of the text, and a message.
pub(super) fn letter() -> Bytes {
    let inner = "Content-Type: message/rfc822\n\nFrom: tim@corp.example\nSubject: The other: one\n\nForwarded".to_owned();
    let page = html("<p>Hi <img src=\"cid:logo@example\"></p>");
    let picture = file_with(
        "Content-ID: <logo@example>\nContent-Disposition: inline; filename=\"logo.png\"",
        "image/png",
        PNG,
    );
    let parts = [
        multipart("related", &[page, picture]),
        file("report.pdf", "application/pdf", PDF),
        file("setup.exe", "application/octet-stream", b"MZ and so on"),
        file("invoice.pdf", "application/pdf", b"MZ and so on"),
        inner,
    ];
    mail("Subject: Files", &multipart("mixed", &parts))
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_file_opens_as_a_copy_that_nobody_else_can_see() {
    run(async {
        for style in BOTH {
            let b = with(style, [letter()]).await;
            let report = part(&b, "Files", "report.pdf").await;
            for _ in 0..2 {
                let answer = open(&b, report.clone(), false).await.unwrap();
                assert_eq!((answer.opened, answer.warning), (true, None));
            }
            let all = handed(&b);
            assert_eq!(all.len(), 2);
            assert_ne!(all[0], all[1]);
            for path in &all {
                assert_eq!(path.file_name().unwrap(), "report.pdf");
                assert!(path.starts_with(opened(&b)));
                assert_eq!(std::fs::read(path).unwrap(), PDF);
                assert!(std::fs::metadata(path).unwrap().permissions().readonly());
                #[cfg(unix)]
                {
                    assert_eq!(mode(path) & 0o333, 0, "{:o}", mode(path));
                    assert_eq!(
                        (mode(path.parent().unwrap()), mode(&opened(&b))),
                        (0o700, 0o700)
                    );
                }
            }
            // The second time it was here already.
            assert_eq!(b.server.count(Call::Part), 1);
        }
    });
}

#[test]
fn a_program_is_opened_only_if_the_user_insists() {
    run(async {
        let b = with(Style::Folders, [letter()]).await;
        shown(&b, "Files").await;
        let fetched = b.server.count(Call::Part);
        let setup = part(&b, "Files", "setup.exe").await;
        let answer = open(&b, setup.clone(), false).await.unwrap();
        assert!(!answer.opened && answer.warning.unwrap().contains("setup.exe"));
        // Its name says enough.
        assert_eq!(b.server.count(Call::Part), fetched);
        // Here only the content does.
        let invoice = part(&b, "Files", "invoice.pdf").await;
        let answer = open(&b, invoice.clone(), false).await.unwrap();
        assert!(!answer.opened && answer.warning.unwrap().contains("invoice.pdf"));
        assert!(handed(&b).is_empty());
        assert!(names(&opened(&b)).is_empty());

        for wanted in [setup, invoice] {
            assert!(open(&b, wanted, true).await.unwrap().opened);
        }
        for path in handed(&b) {
            assert_eq!(std::fs::read(&path).unwrap(), b"MZ and so on");
            #[cfg(unix)]
            assert_eq!(mode(&path) & 0o111, 0);
        }
    });
}

#[test]
fn nothing_is_left_of_a_file_that_could_not_be_opened() {
    run(async {
        let b = Arc::new(with(Style::Labels, [letter()]).await);
        let report = part(&b, "Files", "report.pdf").await;
        // No program for it.
        b.session.reading.hands.lock().unwrap().fail = true;
        assert_eq!(
            open(&b, report.clone(), false).await.unwrap_err().kind,
            ErrorKind::NotFound
        );
        assert_eq!(handed(&b).len(), 1);
        assert!(names(&opened(&b)).is_empty());
        b.session.reading.hands.lock().unwrap().fail = false;

        // No connection.
        let other = part(&b, "Files", "invoice.pdf").await;
        b.server
            .fault(Call::Part, Fault::Before(ErrorKind::Network));
        assert_eq!(
            open(&b, other.clone(), true).await.unwrap_err().kind,
            ErrorKind::Network
        );
        assert!(names(&opened(&b)).is_empty());

        // The window was closed while it was on its way.
        let gate = Arc::new(Notify::new());
        b.server.fault(Call::Part, Fault::Hold(gate.clone()));
        let (held, before) = (b.clone(), b.server.count(Call::Part));
        let task = tokio::spawn(async move { open(&held, other, true).await });
        while b.server.count(Call::Part) == before {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        task.abort();
        gate.notify_one();
        let _ = task.await;
        b.until("the copy is gone", || async {
            names(&opened(&b)).is_empty()
        })
        .await;

        // The interface was locked in the meantime.
        b.session.shut(true);
        assert_eq!(
            open(&b, report, false).await.unwrap_err().kind,
            ErrorKind::Locked
        );
        assert!(names(&opened(&b)).is_empty() && handed(&b).is_empty());
        // Nothing of all this belongs to the user.
        assert!(names(&downloads(&b)).is_empty());
    });
}

#[test]
fn work_that_was_saved_into_a_copy_is_rescued() {
    run(async {
        let b = with(Style::Folders, [letter()]).await;
        let report = part(&b, "Files", "report.pdf").await;
        open(&b, report.clone(), false).await.unwrap();
        open(&b, report, false).await.unwrap();
        let path = handed(&b).pop().unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, "with my notes").unwrap();
        clear_opened(&opened(&b), &downloads(&b)).unwrap();
        assert!(!opened(&b).exists());
        assert_eq!(names(&downloads(&b)), ["report.pdf"]);
        assert_eq!(
            std::fs::read(downloads(&b).join("report.pdf")).unwrap(),
            b"with my notes"
        );
    });
}

#[test]
fn files_are_saved_without_replacing_anything() {
    run(async {
        for style in BOTH {
            let b = with(style, [letter()]).await;
            let (id, report) = part(&b, "Files", "report.pdf").await;
            // The folder is made if it is not there.
            let first = save(&b, id, &[&report], None).await.unwrap().paths;
            let second = save(&b, id, &[&report], None).await.unwrap().paths;
            assert_eq!(names(&downloads(&b)), ["report (1).pdf", "report.pdf"]);
            assert_eq!(
                [first, second].concat(),
                ["report.pdf", "report (1).pdf"].map(|n| downloads(&b)
                    .join(n)
                    .to_str()
                    .unwrap()
                    .to_owned())
            );
            for name in names(&downloads(&b)) {
                let path = downloads(&b).join(name);
                assert_eq!(std::fs::read(&path).unwrap(), PDF);
                #[cfg(unix)]
                assert_eq!(mode(&path) & 0o711, 0o600);
            }
            // The same one twice in one request is a mistake of the interface.
            assert_eq!(
                save(&b, id, &[&report, &report], None)
                    .await
                    .unwrap()
                    .paths
                    .len(),
                1
            );
        }
    });
}

#[test]
fn everything_means_what_is_listed_below_the_message() {
    run(async {
        for style in BOTH {
            for read_first in [true, false] {
                let b = with(style, [letter()]).await;
                let id = message(&b, "Files").await.id;
                if read_first {
                    read(&b, id, false).await.unwrap();
                }
                let saved = save(&b, id, &[], None).await.unwrap().paths;
                assert_eq!(saved.len(), 4);
                // The picture is a part of the text.
                assert_eq!(
                    names(&downloads(&b)),
                    [
                        "The other_ one.eml",
                        "invoice.pdf",
                        "report.pdf",
                        "setup.exe"
                    ]
                );
                let inner = std::fs::read(downloads(&b).join("The other_ one.eml")).unwrap();
                assert_eq!(
                    pr_mime::parse_message(&inner).headers.subject,
                    "The other: one"
                );
            }
            // A picture that its sender has attached counts as one, although the text shows it. If there is
            // nothing else, it is what the user means.
            let page = html("<img src=\"cid:a\">");
            let picture = |how: &str| {
                let head =
                    format!("Content-ID: <a>\nContent-Disposition: {how}; filename=\"a.png\"");
                multipart(
                    "related",
                    &[page.clone(), file_with(&head, "image/png", PNG)],
                )
            };
            let mails = [
                mail("Subject: P", &picture("attachment")),
                mail("Subject: Logo", &picture("inline")),
                mail("Subject: None", &text("Hi")),
            ];
            let b = with(style, mails).await;
            let id = message(&b, "P").await.id;
            save(&b, id, &[], None).await.unwrap();
            assert_eq!(names(&downloads(&b)), ["a.png"]);
            let id = message(&b, "Logo").await.id;
            assert_eq!(
                save(&b, id, &[], None).await.unwrap_err().kind,
                ErrorKind::Invalid
            );
            let id = message(&b, "None").await.id;
            assert_eq!(
                save(&b, id, &[], None).await.unwrap_err().kind,
                ErrorKind::Invalid
            );
        }
    });
}

#[test]
fn the_user_says_where_to() {
    run(async {
        let b = with(Style::Folders, [letter()]).await;
        let (id, report) = part(&b, "Files", "report.pdf").await;
        let (_, setup) = part(&b, "Files", "setup.exe").await;
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        // Only what the dialog has returned.
        let e = save(&b, id, &[&report], Some(dir.path()))
            .await
            .unwrap_err();
        assert!(!e.message.contains(dir.path().to_str().unwrap()));
        assert!(names(dir.path()).is_empty());

        b.session.paths.allow(dir.path().to_owned());
        save(&b, id, &[&report, &setup], Some(dir.path()))
            .await
            .unwrap();
        assert_eq!(names(dir.path()), ["report.pdf", "setup.exe"]);

        b.session.paths.allow(at("my name.pdf"));
        let saved = save(&b, id, &[&report], Some(&at("my name.pdf")))
            .await
            .unwrap();
        assert_eq!(saved.paths, [at("my name.pdf").to_str().unwrap()]);
        let saved = save(&b, id, &[&report], Some(&at("my name.pdf")))
            .await
            .unwrap();
        assert_eq!(saved.paths, [at("my name (1).pdf").to_str().unwrap()]);
        // Two files cannot have one name.
        assert_eq!(
            save(&b, id, &[&report, &setup], Some(&at("my name.pdf")))
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Invalid
        );

        // The folder is gone by now.
        b.session.paths.allow(at("gone").join("x.pdf"));
        assert_eq!(
            save(&b, id, &[&report], Some(&at("gone").join("x.pdf")))
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Storage
        );
        assert_eq!(
            names(dir.path()),
            ["my name (1).pdf", "my name.pdf", "report.pdf", "setup.exe"]
        );
    });
}

#[test]
fn all_files_or_none() {
    run(async {
        let b = Arc::new(with(Style::Folders, [letter()]).await);
        let id = message(&b, "Files").await.id;
        read(&b, id, false).await.unwrap();
        let (_, report) = part(&b, "Files", "report.pdf").await;
        // The second of them fails.
        save(&b, id, &[&report], None).await.unwrap();
        b.server
            .fault(Call::Part, Fault::Before(ErrorKind::Network));
        assert_eq!(
            save(&b, id, &[], None).await.unwrap_err().kind,
            ErrorKind::Network
        );
        assert_eq!(names(&downloads(&b)), ["report.pdf"]);
        // Somebody closes the window.
        let gate = Arc::new(Notify::new());
        b.server.fault(Call::Part, Fault::Hold(gate.clone()));
        let (held, before) = (b.clone(), b.server.count(Call::Part));
        let task = tokio::spawn(async move { save(&held, id, &[], None).await });
        while b.server.count(Call::Part) == before {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert!(names(&downloads(&b)).len() > 1);
        task.abort();
        gate.notify_one();
        let _ = task.await;
        b.until("nothing is left", || async {
            names(&downloads(&b)) == ["report.pdf"]
        })
        .await;
        // A part that is not there.
        assert_eq!(
            save(&b, id, &["9.9"], None).await.unwrap_err().kind,
            ErrorKind::NotFound
        );
        assert_eq!(names(&downloads(&b)), ["report.pdf"]);
    });
}

#[test]
fn names_from_strangers_stay_in_the_folder() {
    let hostile = [
        "../../../../tmp/evil.sh",
        "/etc/passwd",
        "..\\..\\evil.bat",
        "C:\\evil.exe",
        "..",
        ".",
        "",
        "CON",
        "com1.txt",
        "a:b.txt",
        "evil\u{202e}fdp.exe",
        ".bashrc",
        "~/.ssh/config",
        "nul",
        "a|b?.txt",
        "-rf",
        "$(id).txt",
        "x\ty.txt",
        " . . ",
        "a\u{0}b",
    ];
    let mut parts: Vec<String> = hostile
        .iter()
        .map(|n| {
            let name: String = n.bytes().map(|b| format!("%{b:02X}")).collect();
            file_with(
                &format!("Content-Disposition: attachment; filename*=utf-8''{name}"),
                "application/octet-stream",
                b"x",
            )
        })
        .collect();
    let long = "%C3%BC".repeat(500);
    parts.push(file_with(
        &format!("Content-Disposition: attachment; filename*=utf-8''{long}.pdf"),
        "application/pdf",
        PDF,
    ));
    parts.insert(0, text("Hi"));
    run(async move {
        let b = with(
            Style::Folders,
            [mail("Subject: Files", &multipart("mixed", &parts))],
        )
        .await;
        let m = message(&b, "Files").await;
        assert_eq!(m.attachments.len(), hostile.len() + 1);
        let dir = tempfile::tempdir().unwrap();
        let inside = dir.path().join("a").join("b").join("c");
        std::fs::create_dir_all(&inside).unwrap();
        b.session.paths.allow(inside.clone());
        let saved = save(&b, m.id, &[], Some(&inside)).await.unwrap().paths;
        assert_eq!(saved.len(), hostile.len() + 1);
        for path in &saved {
            assert_eq!(Path::new(path).parent().unwrap(), inside, "{path}");
            assert!(Path::new(path).is_file(), "{path}");
        }
        assert_eq!(names(&inside).len(), saved.len());
        assert_eq!(
            (
                names(dir.path()),
                names(&dir.path().join("a")),
                names(&dir.path().join("a").join("b"))
            ),
            (vec!["a".into()], vec!["b".into()], vec!["c".into()])
        );
        for a in &m.attachments {
            open(&b, (m.id, a.part.clone()), true).await.unwrap();
        }
        for path in handed(&b) {
            assert_eq!(
                path.parent().unwrap().parent().unwrap(),
                opened(&b),
                "{path:?}"
            );
        }
    });
}
