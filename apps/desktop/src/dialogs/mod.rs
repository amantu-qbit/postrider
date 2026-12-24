//! The few questions the program asks outside of the interface.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(not(target_os = "linux"))]
mod native;

#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(not(target_os = "linux"))]
pub use native::*;

use pr_types::api::{OutboxItem, OutboxState};

/// More does not help anybody to decide.
const MOST_LISTED: usize = 5;
const LONGEST_LINE: usize = 90;

/// The suffixes to offer, without anything a file dialog could take for a pattern.
fn suffixes(extensions: &[String]) -> Vec<String> {
    let clean = |e: &String| e.trim_start_matches('.').to_ascii_lowercase();
    let fine =
        |e: &String| !e.is_empty() && e.len() <= 16 && e.bytes().all(|b| b.is_ascii_alphanumeric());
    extensions.iter().map(clean).filter(fine).take(32).collect()
}

/// Proposed by the interface. A name, not a way to another folder.
fn file_name(name: &str) -> String {
    let name: String = name
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if matches!(c, '/' | '\\') { '_' } else { c })
        .take(200)
        .collect();
    let name = name
        .trim_start_matches(|c: char| c == '.' || c.is_whitespace())
        .trim_end();
    if name.is_empty() {
        "file".into()
    } else {
        name.into()
    }
}

/// What the user is told before unsent mail is left alone: a headline and the messages.
fn unsent_text(items: &[OutboxItem]) -> (String, String) {
    let headline = match items.len() {
        1 => "A message has not been sent".to_owned(),
        n => format!("{n} messages have not been sent"),
    };
    let mut text = String::new();
    for item in items.iter().take(MOST_LISTED) {
        let subject = if item.subject.trim().is_empty() {
            "(no subject)"
        } else {
            item.subject.trim()
        };
        let to = item
            .to
            .first()
            .map_or(String::new(), |a| format!(" to {}", a.email));
        let more = if item.to.len() > 1 {
            format!(" and {} more", item.to.len() - 1)
        } else {
            String::new()
        };
        let state = match item.state {
            OutboxState::Failed => "needs your attention",
            OutboxState::Uncertain => "may or may not have been sent",
            OutboxState::Scheduled => "is waiting for its time",
            _ => "is waiting for the connection",
        };
        text.push_str(&format!(
            "{}\n{state}\n\n",
            shorten(
                &format!("\u{201c}{}\u{201d}{to}{more}", shorten(subject, 50)),
                LONGEST_LINE
            )
        ));
    }
    if items.len() > MOST_LISTED {
        text.push_str(&format!("and {} more\n\n", items.len() - MOST_LISTED));
    }
    // Not "will be sent": some of them wait for the user and not for the program.
    text.push_str("Nothing is lost. What is in the outbox stays there until Postrider runs again.");
    (headline, text)
}

fn shorten(text: &str, longest: usize) -> String {
    let mut out: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(longest)
        .collect();
    if text.chars().nth(longest).is_some() {
        out.push('\u{2026}');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::{AccountId, Address, OutboxId, ThreadId};

    #[test]
    fn patterns_and_paths_from_the_page_are_not_taken_literally() {
        let given = ["PDF", ".ics", "*", "../x", "", "a b", "[a-z]"].map(String::from);
        assert_eq!(suffixes(&given), ["pdf", "ics"]);
        assert_eq!(file_name("../../.bashrc"), "_.._.bashrc");
        assert_eq!(file_name(".bashrc"), "bashrc");
        assert_eq!(file_name("a\nb\\c.txt"), "ab_c.txt");
        assert_eq!(file_name(" . .. "), "file");
    }

    #[test]
    fn unsent_mail_is_named_but_does_not_fill_the_screen() {
        let item = |subject: &str, to: usize| OutboxItem {
            id: OutboxId(1),
            account_id: AccountId(1),
            thread_id: ThreadId(1),
            to: vec![
                Address {
                    name: None,
                    email: "ada@example.org".into()
                };
                to
            ],
            subject: subject.into(),
            state: OutboxState::Failed,
            send_at: 0,
            attempts: 1,
            error: None,
            rejected: Vec::new(),
        };
        let (headline, text) = unsent_text(&[item("Plans\r\n", 3)]);
        assert_eq!(headline, "A message has not been sent");
        assert!(
            text.starts_with(
                "\u{201c}Plans\u{201d} to ada@example.org and 2 more\nneeds your attention\n"
            ),
            "{text}"
        );
        let many = vec![item(&"long ".repeat(1000), 0); 40];
        let (headline, text) = unsent_text(&many);
        assert_eq!(headline, "40 messages have not been sent");
        assert!(text.contains("and 35 more") && text.len() < 1200, "{text}");
        assert!(unsent_text(&[item("", 1)]).1.contains("(no subject)"));
    }
}
