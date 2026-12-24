//! Delivers messages as another mail server would.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;

/// The server answers before the message is in the mailbox, so what follows has to wait for it.
pub fn deliver(server: &str, to: &str, message: &str) {
    let stream = TcpStream::connect(server).unwrap();
    let mut answers = BufReader::new(stream.try_clone().unwrap());
    let mut say = |text: &str| {
        (&stream).write_all(text.as_bytes()).unwrap();
        loop {
            let mut line = String::new();
            answers.read_line(&mut line).unwrap();
            assert!(
                matches!(line.as_bytes().first(), Some(b'2' | b'3')),
                "{line}"
            );
            if line.as_bytes().get(3) != Some(&b'-') {
                break;
            }
        }
    };
    say("");
    say("LHLO test\r\n");
    say("MAIL FROM:<sender@example.org>\r\n");
    say(&format!("RCPT TO:<{to}>\r\n"));
    say("DATA\r\n");
    say(&format!("{}\r\n.\r\n", message.replace("\r\n.", "\r\n..")));
    say("QUIT\r\n");
}

/// A name that nobody has had before.
pub fn new_name(name: &str) -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    format!("{name}-{:x}-{count}", time.as_millis())
}
