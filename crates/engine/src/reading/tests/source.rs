//! Complete messages: as files, and as text.

use super::files::letter;
use super::*;
use crate::reading::{export, source};
use pr_types::ErrorKind;
use pr_types::api::{ExportReq, MessageRef};

#[test]
fn a_message_as_a_file_is_what_the_server_has() {
    run(async {
        for style in BOTH {
            let raw = letter();
            let b = with(
                style,
                [
                    raw.clone(),
                    mail("Subject: ../a: b", &text("x")),
                    mail("Subject:", &text("x")),
                ],
            )
            .await;
            let export = async |subject: &str, path: Option<&Path>| {
                let message_id = message(&b, subject).await.id;
                let path = path.map(|p| p.to_str().unwrap().to_owned());
                export(&b.session, ExportReq { message_id, path })
                    .await
                    .unwrap()
                    .paths
            };
            let paths = export("Files", None).await;
            assert_eq!(paths, [downloads(&b).join("Files.eml").to_str().unwrap()]);
            assert_eq!(std::fs::read(&paths[0]).unwrap(), raw);
            export("Files", None).await;
            export("../a: b", None).await;
            export("", None).await;
            assert_eq!(
                names(&downloads(&b)),
                ["Files (1).eml", "Files.eml", "a_ b.eml", "message.eml"]
            );
            // Once it is here, no connection is needed.
            let id = message(&b, "Files").await.id;
            source(&b.session, MessageRef { message_id: id })
                .await
                .unwrap();
            b.server.offline(true);
            assert_eq!(std::fs::read(&export("Files", None).await[0]).unwrap(), raw);
        }
    });
}

#[test]
fn the_source_of_a_message() {
    run(async {
        for style in BOTH {
            let small = letter();
            let line = "The same line again and again, as in a log.\n";
            let big = mail("Subject: Big", &text(&line.repeat(40_000)));
            let huge = mail(
                "Subject: Huge",
                &multipart(
                    "mixed",
                    &[
                        text("Hi"),
                        file("a.bin", "application/octet-stream", &vec![7; 6 << 20]),
                    ],
                ),
            );
            assert!(big.len() > 1 << 20 && big.len() < 4 << 20 && huge.len() > 4 << 20);
            let b = with(style, [small.clone(), big.clone(), huge.clone()]).await;
            let of = async |subject: &str| {
                let message_id = message(&b, subject).await.id;
                source(&b.session, MessageRef { message_id }).await.unwrap()
            };
            let expected = |raw: &Bytes| {
                String::from_utf8(raw[..raw.len().min(1 << 20)].to_vec())
                    .unwrap()
                    .replace("\r\n", "\n")
            };
            let s = of("Files").await;
            assert_eq!((s.source == expected(&small), s.truncated), (true, false));
            for (subject, raw) in [("Big", &big), ("Huge", &huge)] {
                let s = of(subject).await;
                assert_eq!(
                    (
                        s.source.trim_end_matches('\r') == expected(raw).trim_end_matches('\r'),
                        s.truncated
                    ),
                    (true, true),
                    "{subject}"
                );
            }
            // The small ones are here now. Nobody needs a second copy of the huge one.
            b.server.offline(true);
            of("Files").await;
            of("Big").await;
            let message_id = message(&b, "Huge").await.id;
            assert_eq!(
                source(&b.session, MessageRef { message_id })
                    .await
                    .unwrap_err()
                    .kind,
                ErrorKind::Network
            );
        }
    });
}
