//! Makes mailboxes and puts them onto a test server or into files.

use pr_testbed::generate::{Mailbox, Options, broken, foreign};
use pr_testbed::{Server, Testbed};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const HELP: &str = "\
Makes mailboxes that look like real ones. The same seed and time give the same mailbox.

  gen --user NAME@DOMAIN [OPTIONS]   Put it into the mailbox of a test user on full.test,
                                     minimal.test or stalwart.test.
  gen --files DIRECTORY [OPTIONS]    Write it as .eml files, one directory per folder.
  gen --samples DIRECTORY            Write one of each broken and each foreign message, with a
                                     .txt that says what is wrong or what it should decode to.

Options:
  --messages N          How many (default 1000).
  --seed N              Another number gives another mailbox (default 1).
  --now SECONDS         Unix time of the newest messages (default: now).
  --days N              How far the mail goes back (default 2190).
  --max-attachment N    Bytes (default 5000000).
  --no-broken           Leave out messages that violate standards.
";

enum Target {
    User(String),
    Files(PathBuf),
    Samples(PathBuf),
}

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Vec<String>) -> Result<(), String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let mut options = Options::new(1, now, 1000);
    let mut target = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .ok_or(format!("{arg} needs a value. Try --help."))
        };
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(());
            }
            "--user" => target = Some(Target::User(value()?)),
            "--files" => target = Some(Target::Files(value()?.into())),
            "--samples" => target = Some(Target::Samples(value()?.into())),
            "--messages" => options.messages = number(&value()?)?,
            "--seed" => options.seed = number(&value()?)?,
            "--now" => options.now = number(&value()?)?,
            "--days" => options.days = number(&value()?)?,
            "--max-attachment" => options.max_attachment = number(&value()?)?,
            "--no-broken" => options.broken = false,
            _ => return Err(format!("I do not know {arg}. Try --help.")),
        }
    }
    let start = Instant::now();
    match target.ok_or("Where to? Give --user, --files or --samples. Try --help.")? {
        Target::User(name) => {
            let (local, domain) = name
                .split_once('@')
                .ok_or("A user looks like alice@full.test")?;
            let server = Server::ALL
                .into_iter()
                .find(|s| s.domain() == domain)
                .ok_or(format!("There is no test server for {domain}"))?;
            let tb = Testbed::get().ok_or("The testbed is not running")?;
            let user = tb.named_user(server, local);
            let filled = tb.fill(&user, &Mailbox::new(options.owner(&user.name)));
            let bytes: u64 = filled.mails.iter().map(|m| m.size).sum();
            for (folder, count) in filled.folders() {
                println!("{count:>8}  {folder}");
            }
            report(filled.mails.len(), bytes, start);
        }
        Target::Files(directory) => {
            let mailbox = Mailbox::new(options);
            let mut counts: BTreeMap<String, usize> = BTreeMap::new();
            let mut bytes = 0;
            for mail in mailbox.messages() {
                let count = counts.entry(mail.folder.clone()).or_default();
                *count += 1;
                let folder = directory.join(&mail.folder);
                write(&folder, &format!("{count:06}.eml"), &mail.raw)?;
                bytes += mail.raw.len() as u64;
            }
            report(mailbox.len(), bytes, start);
        }
        Target::Samples(directory) => {
            for sample in broken() {
                write(
                    &directory.join("broken"),
                    &format!("{}.eml", sample.name),
                    &sample.raw,
                )?;
                write(
                    &directory.join("broken"),
                    &format!("{}.txt", sample.name),
                    sample.problem.as_bytes(),
                )?;
            }
            for (i, sample) in foreign().into_iter().enumerate() {
                let name = format!("{i:03}-{}", sample.charset);
                let truth = format!("{}\n{}\n\n{}", sample.name, sample.subject, sample.text);
                write(
                    &directory.join("foreign"),
                    &format!("{name}.eml"),
                    &sample.raw,
                )?;
                write(
                    &directory.join("foreign"),
                    &format!("{name}.txt"),
                    truth.as_bytes(),
                )?;
            }
        }
    }
    Ok(())
}

fn number<T: std::str::FromStr>(text: &str) -> Result<T, String> {
    text.parse().map_err(|_| format!("{text} is not a number"))
}

fn write(directory: &std::path::Path, name: &str, data: &[u8]) -> Result<(), String> {
    let path = directory.join(name);
    std::fs::create_dir_all(directory)
        .and_then(|()| std::fs::write(&path, data))
        .map_err(|e| format!("Cannot write {}: {e}", path.display()))
}

fn report(messages: usize, bytes: u64, start: Instant) {
    let seconds = start.elapsed().as_secs_f64();
    println!(
        "{messages} messages, {:.1} MB, in {seconds:.2} s",
        bytes as f64 / 1e6
    );
}
