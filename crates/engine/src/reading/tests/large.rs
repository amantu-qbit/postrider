//! Files that need more than there is: memory, or space on the disk.

use super::files::{open, part, save};
use super::*;
use crate::reading::{export, source};
use crate::testing::server::{Call, Fault};
use pr_types::ErrorKind;
use pr_types::api::{ExportReq, MessageRef};

#[test]
fn a_file_of_30_mb_goes_straight_to_the_disk() {
    run(async {
        for style in BOTH {
            let data: Vec<u8> = (0..30u32 << 18)
                .flat_map(|n| n.wrapping_mul(2_654_435_761).to_le_bytes())
                .collect();
            let b = with(
                style,
                [mail(
                    "Subject: Film",
                    &multipart("mixed", &[text("Hi"), file("film.mp4", "video/mp4", &data)]),
                )],
            )
            .await;
            let (id, film) = part(&b, "Film", "film.mp4").await;
            let saved = save(&b, id, &[&film], None).await.unwrap().paths;
            assert!(std::fs::read(&saved[0]).unwrap() == data);
            assert!(open(&b, (id, film.clone()), false).await.unwrap().opened);
            assert!(std::fs::read(&handed(&b)[0]).unwrap() == data);
            // Neither of them has put a copy into the store.
            assert!(b.session.store.part(id, &film).await.unwrap().is_none());
            // The connection breaks at the end.
            b.server.fault(Call::Part, Fault::After(ErrorKind::Network));
            assert_eq!(
                save(&b, id, &[&film], None).await.unwrap_err().kind,
                ErrorKind::Network
            );
            assert_eq!(names(&downloads(&b)), ["film.mp4"]);
        }
    });
}

/// What the system says that this program needs, in kilobytes: now, and at the highest.
#[cfg(target_os = "linux")]
fn memory() -> (u64, u64) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let field = |name: &str| {
        status
            .lines()
            .find_map(|l| l.strip_prefix(name)?.trim().split(' ').next()?.parse().ok())
            .unwrap()
    };
    (field("VmRSS:"), field("VmHWM:"))
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "measures the memory of the whole program, so it has to run alone"]
fn a_file_of_100_mb_needs_little_memory() {
    const SIZE: u64 = 100 << 20;
    // Above this nothing is kept in the store.
    const KEPT: u64 = 24 << 20;
    run(async {
        for size in [SIZE, KEPT] {
            let server = FakeServer::new(Style::Folders).with(|o| o.made_up = Some(size));
            server.deliver(
                "INBOX",
                mail(
                    "Subject: Film",
                    &multipart("mixed", &[text("Hi"), file("film.mp4", "video/mp4", b"x")]),
                ),
            );
            let b = begin(server).await;
            let (message_id, film) = part(&b, "Film", "film.mp4").await;
            let whole = |path: &str| assert_eq!(std::fs::metadata(path).unwrap().len(), size);
            let measured = async |what: &str, work: &mut (dyn Future<Output = ()> + Unpin)| {
                std::fs::write("/proc/self/clear_refs", "5").unwrap();
                let (before, start) = (memory().0, std::time::Instant::now());
                work.await;
                let more = memory().1.saturating_sub(before);
                println!(
                    "{what} {} MB: {more} KB more than the {before} KB before, {:?}",
                    size >> 20,
                    start.elapsed()
                );
                assert!(more < 16 << 10, "{what}: {more} KB");
            };
            measured(
                "Saving",
                &mut Box::pin(async {
                    whole(&save(&b, message_id, &[&film], None).await.unwrap().paths[0])
                }),
            )
            .await;
            measured(
                "Opening",
                &mut Box::pin(async {
                    assert!(
                        open(&b, (message_id, film.clone()), false)
                            .await
                            .unwrap()
                            .opened
                    );
                    whole(handed(&b)[0].to_str().unwrap());
                }),
            )
            .await;
            measured(
                "Exporting",
                &mut Box::pin(async {
                    whole(
                        &export(
                            &b.session,
                            ExportReq {
                                message_id,
                                path: None,
                            },
                        )
                        .await
                        .unwrap()
                        .paths[0],
                    );
                }),
            )
            .await;
            measured(
                "The source of",
                &mut Box::pin(async {
                    assert!(
                        source(&b.session, MessageRef { message_id })
                            .await
                            .unwrap()
                            .truncated
                    );
                }),
            )
            .await;
        }
    });
}

/// `SMALL_DISK` is a folder on a disk with less than 20 MB, such as a `tmpfs`.
#[test]
#[ignore = "needs a small disk"]
fn a_full_disk_is_named_and_left_as_it_was() {
    let small = PathBuf::from(std::env::var_os("SMALL_DISK").expect("SMALL_DISK is not set"));
    run(async move {
        for size in [30 << 20, 22 << 20] {
            let raw = mail(
                "Subject: Film",
                &multipart(
                    "mixed",
                    &[text("Hi"), file("film.mp4", "video/mp4", &vec![1; size])],
                ),
            );
            let b = with(Style::Folders, [raw]).await;
            b.session.paths.allow(small.clone());
            let (id, film) = part(&b, "Film", "film.mp4").await;
            let before = names(&small);
            let e = save(&b, id, &[&film], Some(&small)).await.unwrap_err();
            assert_eq!(
                (e.kind, e.message.as_str()),
                (ErrorKind::Storage, "There is not enough space on the disk")
            );
            let message_id = id;
            let path = Some(small.to_str().unwrap().to_owned());
            assert_eq!(
                export(&b.session, ExportReq { message_id, path })
                    .await
                    .unwrap_err()
                    .kind,
                ErrorKind::Storage
            );
            assert_eq!(names(&small), before);
            // The connection is not to blame.
            assert!(b.account().is_online());
        }
    });
}
