//! Speed and memory with large messages, on Linux:
//!
//! `cargo run -p pr-mime --profile bench-fast --example measure`
//!
//! Every step runs in a process of its own, which reads a prepared file and does nothing else first:
//! memory that was used once and given back would hide what a step needs. "Rise" is how far the
//! peak rose during the step, with its result; "peak" is that of the whole process, with its input.
//! Times are computing time, not that on the clock, so that other programs disturb them less.

#[path = "../tests/common/busy.rs"]
mod busy;

use busy::busy;
use pr_mime::*;
use pr_types::{Address, MessageId, MessageSource, Result};
use std::hint::black_box;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt};

const STEPS: &[&str] = &[
    "headers",
    "parse",
    "render",
    "render with pictures",
    "text",
    "quote",
    "send",
    "small",
    "attach",
    "receive",
];
const MIB: usize = 1 << 20;

fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    if let [_, step, directory] = &arguments[..] {
        return measure(step, Path::new(directory));
    }
    let program = std::env::current_exe().expect("the path of this program");
    let directory = program.with_file_name(format!("measure-{}", std::process::id()));
    std::fs::create_dir(&directory).expect("a directory for the messages");
    let html = newsletter(MIB);
    let write =
        |name: &str, data: &[u8]| std::fs::write(directory.join(name), data).expect("a file");
    write("large.html", html.as_bytes());
    write(
        "large.eml",
        &whole(&message(Content {
            html: Some(html),
            ..Content::default()
        })),
    );
    let small = include_str!("../tests/fixtures/newsletter.html");
    write(
        "small.eml",
        &whole(&message(Content {
            html: Some(small.into()),
            ..Content::default()
        })),
    );
    write("file.eml", &whole(&with_file(25 * MIB)));
    let mut worked = true;
    for step in STEPS {
        std::io::stdout().flush().expect("standard output");
        worked &= std::process::Command::new(&program)
            .arg(step)
            .arg(&directory)
            .status()
            .is_ok_and(|s| s.success());
    }
    std::fs::remove_dir_all(&directory).expect("to clean up");
    assert!(worked);
}

fn measure(step: &str, directory: &Path) {
    let read = |name: &str| std::fs::read(directory.join(name)).expect("a prepared file");
    let html = || String::from_utf8(read("large.html")).expect("text");
    let empty = RenderInput {
        message_id: MessageId(7),
        subject: "Autumn at Example Garden",
        text: None,
        html: None,
        parts: &[],
        resource_base: "app://localhost",
        images: None,
        encrypted: false,
    };
    let context = ComposeContext {
        resource_base: "app://localhost",
        ..Default::default()
    };
    match step {
        "headers" => {
            let raw = read("large.eml");
            let end = raw
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .map_or(raw.len(), |i| i + 4);
            report("parse_headers", end, || parse_headers(&raw[..end]));
        }
        "parse" => {
            let raw = read("large.eml");
            report("parse_message", raw.len(), || parse_message(&raw));
        }
        "render" => {
            let html = html();
            report("render", html.len(), || {
                render(&RenderInput {
                    html: Some(&html),
                    ..empty
                })
            });
        }
        "render with pictures" => {
            let html = html();
            let images = Some(ImageKey(b"0123456789abcdef0123456789abcdef"));
            report("render, pictures shown", html.len(), || {
                render(&RenderInput {
                    html: Some(&html),
                    images,
                    ..empty
                })
            });
        }
        "text" => {
            let html = html();
            report("snippet and search_text", html.len(), || {
                (snippet(None, Some(&html)), search_text(None, Some(&html)))
            });
        }
        "quote" => {
            let html = html();
            let from = Address::new(Some("Ann"), "ann@garden.example");
            let subject = empty.subject;
            let original = Original {
                from: &from,
                to: &[],
                cc: &[],
                date: 0,
                subject,
                text: None,
                html: Some(&html),
            };
            report("quote_reply", html.len(), || {
                quote_reply(&original, &context)
            });
        }
        "send" => {
            let html = html();
            report("outgoing_html", html.len(), || {
                outgoing_html(&html, None, &context)
            });
        }
        "small" => {
            let raw = read("small.eml");
            report("6 KB newsletter: parse and render", raw.len(), || {
                let m = parse_message(&raw);
                render(&RenderInput {
                    html: m.body.html.as_deref(),
                    parts: &m.parts,
                    ..empty
                })
                .html
                .len()
            });
        }
        "attach" => {
            let message = with_file(25 * MIB);
            report("build with a file of 25 MiB", 25 * MIB, || {
                run(drain(&message))
            });
        }
        "receive" => {
            let raw = read("file.eml");
            report("parse_message with a file of 25 MiB", raw.len(), || {
                parse_message(&raw)
            });
        }
        _ => panic!("unknown step {step}"),
    }
}

/// Runs a step once for its memory and then for some seconds for its time.
fn report<T>(name: &str, bytes: usize, mut step: impl FnMut() -> T) {
    // Resets the peak to what is in use now.
    let reset = std::fs::write("/proc/self/clear_refs", "5").is_ok();
    let before = status("VmRSS:");
    let result = step();
    let peak = status("VmHWM:");
    drop(black_box(result));
    let mut repeat = |times: u32| {
        busy(|| {
            for _ in 0..times {
                black_box(step());
            }
        })
    };
    // The system counts computing time in steps of up to some milliseconds.
    let mut rounds = 1;
    while repeat(rounds) < Duration::from_millis(20) {
        rounds *= 2;
    }
    let mut times = Vec::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(4) || times.len() < 5 {
        times.push(repeat(rounds) / rounds);
    }
    times.sort();
    let median = times[times.len() / 2];
    let speed = bytes as f64 / MIB as f64 / median.as_secs_f64();
    let mib = |kib: usize| kib as f64 / 1024.0;
    let rise = if reset {
        format!("{:.1}", mib(peak.saturating_sub(before)))
    } else {
        "?".to_owned()
    };
    println!(
        "{name:<36} {:>8.3} ms (best {:>7.3}) {speed:>6.0} MiB/s   rise {rise:>4} MiB   peak {:>5.1} MiB",
        median.as_secs_f64() * 1e3,
        times[0].as_secs_f64() * 1e3,
        mib(peak),
    );
}

/// In KiB.
fn status(field: &str) -> usize {
    let all = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = all.lines().find_map(|l| l.strip_prefix(field));
    line.and_then(|l| l.trim().trim_end_matches(" kB").parse().ok())
        .unwrap_or_default()
}

/// The newsletter of the tests, with its middle repeated and an address of its own for each link
/// and picture.
fn newsletter(size: usize) -> String {
    let html = include_str!("../tests/fixtures/newsletter.html");
    let start = html
        .find("<tr><td valign=\"top\"><table width=\"100%\">")
        .expect("the first article");
    let end = html
        .find("</table>\n<p style=\"font-size:12px")
        .expect("the footer");
    let mut out = html[..start].to_owned();
    for i in 0.. {
        if out.len() + html.len() - end >= size {
            break;
        }
        let article = html[start..end]
            .replace("/images/", &format!("/images/{i}/"))
            .replace("id=1", &format!("id={i}"));
        out.push_str(&article);
    }
    out.push_str(&html[end..]);
    out
}

fn message(content: Content) -> Message {
    let from = Address::new(Some("Example Garden"), "news@garden.example");
    let mut headers = OutgoingHeaders::new(from, 1_727_000_000);
    headers.to = vec![Address::new(Some("Ann"), "ann@example.org")];
    headers.subject = "Autumn at Example Garden".into();
    let entity = run(content.into_entity()).expect("a message");
    headers.message(&entity).expect("headers")
}

fn with_file(size: usize) -> Message {
    let source = Arc::new(File(size as u64));
    let attachments = vec![Attachment {
        name: "film.mp4".into(),
        mime: "video/mp4".into(),
        content_id: None,
        source,
    }];
    message(Content {
        text: Some("Look!".into()),
        attachments,
        ..Content::default()
    })
}

/// A file that is not in memory.
struct File(u64);

#[async_trait::async_trait]
impl MessageSource for File {
    fn len(&self) -> u64 {
        self.0
    }
    async fn open(&self) -> Result<Box<dyn AsyncRead + Send + Unpin>> {
        Ok(Box::new(tokio::io::repeat(0xa7).take(self.0)))
    }
}

fn whole(m: &Message) -> Vec<u8> {
    run(async {
        let mut out = Vec::with_capacity(usize::try_from(m.len()).expect("a size"));
        m.open()
            .await
            .expect("a message")
            .read_to_end(&mut out)
            .await
            .expect("its bytes");
        out
    })
}

async fn drain(m: &Message) -> u64 {
    let mut reader = m.open().await.expect("a message");
    let mut buffer = vec![0; 64 << 10];
    let mut total = 0;
    loop {
        match reader.read(&mut buffer).await.expect("its bytes") {
            0 => return total,
            n => total += n as u64,
        }
    }
}

fn run<T>(f: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime")
        .block_on(f)
}
