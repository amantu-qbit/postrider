//! No text can break out of its string.
//!
//! Random texts, made of everything that means something to a script, stand wherever a script has
//! text. Each filter leaves a mark, and there is one more after them all, so what a server makes of
//! the texts can be seen in a message: nothing is missing, and nothing has happened that nobody
//! asked for. The compiler of Dovecot, if it is installed, says the same about every command.

mod common;

use common::{Dice, SERVERS, client, mail, model, number, places, rule};
use pr_sieve::{Action, Condition, Rule, Text};
use pr_testbed::{Server, Testbed};
use pr_types::Vacation;
use std::{collections::BTreeMap, path::Path, process::Command};

const PIECES: &[&str] = &[
    "\"",
    "\\",
    "\\\"",
    "${",
    "}",
    "${a}",
    "${gap}",
    "${done}",
    "${1}",
    "${unicode:41}",
    "$",
    "{",
    "{3}\r\n",
    ";",
    "#",
    "/*",
    "*/",
    "\r",
    "\n",
    "\r\n",
    "\r\n.\r\n",
    "\t",
    "\0",
    "\u{1}",
    "\u{7f}",
    "\u{85}",
    "\u{2028}",
    "\u{feff}",
    "\u{202e}",
    "\u{ad}",
    "text:",
    ".",
    "%",
    "*",
    "?",
    "[",
    "]",
    "[[:alpha:]]",
    "(",
    ")",
    "|",
    "^",
    "+",
    "discard;",
    "stop;",
    "\"; discard; #",
    "\r\ndiscard;\r\n",
    "\"]) { discard; } #",
    "redirect \"x@example.org\";",
    "a",
    "É",
    "é",
    "ß",
    "7",
    " ",
    "  ",
    "🎉",
    "日本",
    "e\u{301}",
    "-",
    "'",
    "=",
    "&",
    "<",
    ">",
    "@",
    ",",
    ":",
    "`",
    "~",
];

fn nasty(dice: &mut Dice) -> String {
    (0..=dice.below(7)).map(|_| *dice.pick(PIECES)).collect()
}

/// As it can stand in a subject. Filters see it in the same way.
fn line(text: &str) -> String {
    let is_space = |c: char| c.is_whitespace() || c.is_control();
    let words = text.split(is_space).filter(|w| !w.is_empty());
    words.collect::<Vec<_>>().join(" ")
}

/// What Dovecot's own compiler has understood: every command, and how often it is there.
fn commands(script: &str) -> Option<BTreeMap<String, usize>> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let [source, binary] = ["nasty.sieve", "nasty.svbin"].map(|name| dir.join(name));
    std::fs::write(&source, script).unwrap();
    let mut compiler = Command::new("sievec");
    let output = compiler.args(["-x", "+regex"]).args([&source, &binary]);
    let output = output.output().ok()?;
    assert!(output.status.success(), "{output:?}");
    let dump = Command::new("sieve-dump").arg(&binary).output().ok()?;
    let dump = String::from_utf8_lossy(&dump.stdout);
    let mut commands = BTreeMap::new();
    // `000000fd:   33: STRING-TEST`
    for line in dump.lines() {
        let mut words = line.split_whitespace();
        let numbers = [words.next(), words.next()];
        let is_number = |w: &str| w.ends_with(':') && w.len() > 1;
        if let (true, Some(name)) = (numbers.iter().flatten().all(|w| is_number(w)), words.next()) {
            *commands.entry(name.to_owned()).or_default() += 1;
        }
    }
    Some(commands)
}

#[tokio::test(flavor = "multi_thread")]
async fn every_text() {
    let Some(tb) = Testbed::get() else { return };
    let mut dice = Dice(number("POSTRIDER_SEED", 1));
    for server in SERVERS {
        let user = tb.user_on(server, "nasty");
        let client = client(&tb, &user);
        let mut left = BTreeMap::<String, usize>::new();
        let mut version = None;
        for round in 0..number("POSTRIDER_ROUNDS", 6) {
            let texts: Vec<String> = (0..12).map(|_| nasty(&mut dice)).collect();
            let mut rules: Vec<Rule> = texts
                .iter()
                .enumerate()
                .map(|(n, text)| {
                    let own = Text::Part(text.clone());
                    let condition = match n % 4 {
                        0 | 1 => Condition::header(&["Subject"], own),
                        // Something else in the same filter must not make a difference.
                        2 => Condition::All(vec![
                            Condition::header(&["Subject"], own.clone()),
                            Condition::Not(Box::new(Condition::header(&["X-Other"], own))),
                        ]),
                        _ => {
                            let ascii: String = text.chars().filter(char::is_ascii).collect();
                            Condition::Any(vec![
                                Condition::header(&["Subject"], own),
                                Condition::List(format!("{ascii}!")),
                                Condition::Filename(format!("{text}!")),
                                Condition::DeliveredTo(format!("{text}!")),
                            ])
                        }
                    };
                    let mut actions = vec![Action::Flag(format!("r{n}"))];
                    match n % 3 {
                        0 => actions.push(Action::File(format!("missing {text}"))),
                        1 => actions.push(Action::Copy(format!("missing {text}"))),
                        _ => {}
                    }
                    Rule {
                        name: text.clone(),
                        source: text.clone(),
                        ..rule(text, condition, &actions)
                    }
                })
                .collect();
            rules.push(rule(
                "last",
                Condition::All(vec![]),
                &[Action::Flag("last".into())],
            ));
            let installed = client.set_rules(&rules, version.as_deref()).await.unwrap();
            let away = Vacation {
                enabled: true,
                subject: nasty(&mut dice),
                message: format!("{}x{}", nasty(&mut dice), nasty(&mut dice)),
                ..Vacation::default()
            };
            let addresses = [nasty(&mut dice), user.name.clone()];
            version = client.set_vacation(&away, &addresses).await.unwrap();
            if server == Server::Full {
                let script = client.get("postrider").await.unwrap();
                if let Some(commands) = commands(&script) {
                    let count = |name: &str| commands.get(name).copied().unwrap_or_default();
                    let there = rules
                        .iter()
                        .zip(&installed.outcomes)
                        .filter(|(_, o)| o.on_server);
                    let filed = there.clone().filter(|(r, _)| r.actions.len() > 1);
                    let is_move = |r: &Rule| matches!(r.actions.get(1), Some(Action::File(_)));
                    assert_eq!(count("ADDFLAG"), there.count(), "{script}");
                    assert_eq!(count("VACATION"), 1, "{script}");
                    assert!(count("FILEINTO") <= filed.clone().count(), "{script}");
                    assert!(
                        count("STOP") <= filed.filter(|(r, _)| is_move(r)).count(),
                        "{script}"
                    );
                    for never in ["DISCARD", "REDIRECT", "REJECT", "KEEP", "INCLUDE"] {
                        assert_eq!(count(never), 0, "{never}: {script}");
                    }
                }
            }
            // It is read as it was written.
            let found = client.filters().await.unwrap();
            assert_eq!(found.rules, rules);
            assert_eq!(client.vacation().await.unwrap().vacation, away);

            let mut raws = Vec::new();
            for (n, text) in texts.iter().enumerate() {
                let subject = format!("({})", line(text));
                let id = format!("{round}.{n}");
                raws.push(mail(
                    &id,
                    "a@example.org",
                    &user.name,
                    &model::encoded(&subject),
                ));
            }
            tb.deliver_all(&user, raws.iter().map(|m| m.as_bytes()));
            let count = raws.len() * (usize::try_from(round).unwrap() + 1);
            let there = places(&tb, &user, count);
            assert_eq!(there.len(), count);
            for (n, text) in texts.iter().enumerate() {
                let subject = format!("({})", line(text));
                let [(folder, flags)] = &there[&format!("{round}.{n}")][..] else {
                    panic!()
                };
                assert_eq!(folder, "INBOX");
                assert!(flags.contains("last"), "{subject}: {flags:?}");
                for (m, outcome) in installed.outcomes.iter().enumerate().take(texts.len()) {
                    if !outcome.on_server {
                        let note = outcome.note.clone().unwrap();
                        // That would be a mistake in the script.
                        assert_ne!(
                            note, "The server does not accept this filter",
                            "{:?}",
                            texts[m]
                        );
                        *left.entry(note).or_default() += 1;
                        continue;
                    }
                    let expected = model::compare(&Text::Part(line(&texts[m])), &subject);
                    assert_eq!(
                        flags.contains(&format!("r{m}")),
                        expected,
                        "{server:?}: {:?} in {subject:?}, {:?}",
                        texts[m],
                        rules[m].condition,
                    );
                }
            }
        }
        println!("{server:?}: left to this computer: {left:#?}");
        tb.remove(&user);
    }
}
