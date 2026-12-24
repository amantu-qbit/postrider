//! Whether something from one text is in another, compared word by word, without regard to case, punctuation and
//! formatting.
//!
//! A sentence is not written twice by chance, a few words are. So words have weights, and a passage is as many of
//! them in a row as weigh [`PASSAGE`]. Of a quote that the user has edited, everything is from the original, so there
//! much less is enough ([`REMNANT`]).

use super::text::{Stream, streams};
use pr_mime::{forward_subject, reply_subject};
use std::collections::HashSet;
use std::hash::{BuildHasher, RandomState};

/// Eight ordinary words.
const PASSAGE: u32 = 40;
/// Three of them.
const REMNANT: u32 = 15;
/// An original of up to twenty words has no long passages. Its lines count as a whole.
const SHORT: u32 = 100;

#[derive(Debug, Clone, Copy)]
struct Word {
    /// Of its letters. With a key of this comparison, so nobody can prepare two words that look the same.
    id: u64,
    weight: u32,
    has_digit: bool,
}

/// What may not be read by everybody.
#[derive(Default)]
pub(super) struct Secrets {
    hasher: RandomState,
    /// All passages of [`PASSAGE`], as hashes.
    passages: HashSet<u64>,
    /// The same with [`REMNANT`].
    remnants: HashSet<u64>,
    /// Lines of short originals, and subjects.
    lines: Vec<Vec<Word>>,
    subjects: Vec<Vec<Word>>,
}

impl Secrets {
    /// A text that was encrypted.
    pub fn add_html(&mut self, html: &str) {
        for s in streams(html) {
            let words = self.words(&s.text);
            self.passages.extend(windows(&self.hasher, &words, PASSAGE));
            self.remnants.extend(windows(&self.hasher, &words, REMNANT));
            if s.is_text && words.iter().map(|w| w.weight).sum::<u32>() < SHORT {
                let lines = s.text.split('\n').chain([s.text.as_str()]);
                let lines: Vec<_> = lines
                    .map(|l| self.words(l))
                    .filter(|l| !l.is_empty())
                    .collect();
                self.lines.extend(lines);
            }
        }
    }

    pub fn add_subject(&mut self, subject: &str) {
        let words = self.words(&bare(subject));
        if !words.is_empty() {
            self.subjects.push(words);
        }
    }

    /// A text of the user. The original may quote it, or have it below as a signature.
    pub fn allow_html(&mut self, html: &str) {
        for s in streams(html) {
            let words = self.words(&s.text);
            for id in windows(&self.hasher, &words, PASSAGE) {
                self.passages.remove(&id);
            }
            for id in windows(&self.hasher, &words, REMNANT) {
                self.remnants.remove(&id);
            }
            self.lines.retain(|l| !contains(&words, l));
        }
    }

    pub fn are_in_html(&self, html: &str) -> bool {
        streams(html).iter().any(|s| self.are_in(s))
    }

    fn are_in(&self, s: &Stream) -> bool {
        let words = self.words(&s.text);
        let (weight, forbidden) = if s.in_quote {
            (REMNANT, &self.remnants)
        } else {
            (PASSAGE, &self.passages)
        };
        let lines = self.lines.iter().chain(&self.subjects);
        // One or two ordinary words say something only where nothing else can be.
        let mut lines = lines
            .filter(|l| s.is_text && (s.in_quote || l.len() >= 3 || l.iter().any(|w| w.has_digit)));
        windows(&self.hasher, &words, weight).any(|id| forbidden.contains(&id))
            || lines.any(|l| contains(&words, l))
    }

    /// Everybody reads a subject, so it is compared with all there is, and for less.
    pub fn are_in_subject(&self, subject: &str) -> bool {
        let words = self.words(subject);
        let known = |s: &Vec<Word>| {
            let parts: HashSet<u64> = windows(&self.hasher, s, REMNANT).collect();
            contains(&words, s)
                || windows(&self.hasher, &words, REMNANT).any(|id| parts.contains(&id))
        };
        let mut lines = self
            .lines
            .iter()
            .filter(|l| l.len() >= 3 || l.iter().any(|w| w.has_digit));
        self.subjects.iter().any(known)
            || windows(&self.hasher, &words, PASSAGE).any(|id| self.passages.contains(&id))
            || lines.any(|l| contains(&words, l))
    }

    fn words(&self, text: &str) -> Vec<Word> {
        let mut out = Vec::new();
        split(text, |word| {
            let (mut digits, mut letters, mut length) = (0, 0, 0);
            for c in word.chars() {
                length += 1;
                if c.is_numeric() {
                    digits += 1
                } else {
                    letters += 1
                }
            }
            let weight = match word.chars().next().map(alone) {
                Some(Some(weight)) => weight,
                // Nobody comes up with a password by themselves.
                _ if length >= 16 && digits > 0 && letters > 0 => PASSAGE,
                _ if digits >= 4 => 10,
                _ => 5,
            };
            out.push(Word {
                id: self.hasher.hash_one(word),
                weight,
                has_digit: digits > 0,
            });
        });
        out
    }
}

/// Every run of words that weighs just enough, as one number each.
fn windows<'a>(
    hasher: &'a RandomState,
    words: &'a [Word],
    weight: u32,
) -> impl Iterator<Item = u64> + 'a {
    (0..words.len()).filter_map(move |start| {
        let rest = words.get(start..)?;
        let mut sum = 0;
        let end = rest.iter().position(|w| {
            sum += w.weight;
            sum >= weight
        })?;
        let ids: Vec<u64> = rest.iter().take(end + 1).map(|w| w.id).collect();
        Some(hasher.hash_one(ids))
    })
}

/// Whether `part` is somewhere in `words`, in one piece.
fn contains(words: &[Word], part: &[Word]) -> bool {
    !part.is_empty()
        && words
            .windows(part.len())
            .any(|w| w.iter().zip(part).all(|(a, b)| a.id == b.id))
}

/// Calls `found` for every word, in small letters.
fn split(text: &str, mut found: impl FnMut(&str)) {
    let mut word = String::new();
    for c in text.chars().filter(|c| !is_invisible(*c)) {
        if c.is_alphanumeric() && alone(c).is_none() {
            word.extend(c.to_lowercase());
            continue;
        }
        if !word.is_empty() {
            found(&word);
            word.clear();
        }
        if c.is_alphanumeric() {
            found(c.encode_utf8(&mut [0; 4]));
        }
    }
    if !word.is_empty() {
        found(&word);
    }
}

/// The weight of a character in scripts that put no space between words, so that every character is taken for one.
/// A word has about two of them in Chinese, and four or five in Thai.
fn alone(c: char) -> Option<u32> {
    match c {
        '\u{3040}'..='\u{30ff}'
        | '\u{31f0}'..='\u{31ff}'
        | '\u{3400}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}'
        | '\u{20000}'..='\u{3ffff}' => Some(3),
        '\u{e00}'..='\u{eff}' | '\u{1000}'..='\u{109f}' | '\u{1780}'..='\u{17ff}' => Some(1),
        _ => None,
    }
}

/// Somebody could put these between the letters of a word, and nobody would see it.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}')
}

/// The subject without the `Re:` and `Fwd:` of its answers.
pub(super) fn bare(subject: &str) -> String {
    let mut rest = subject.trim().to_owned();
    loop {
        let answer = reply_subject(&rest);
        let forward = forward_subject(answer.strip_prefix("Re:").unwrap_or(&answer));
        let next = forward.strip_prefix("Fwd:").unwrap_or(&forward).trim();
        if next.len() >= rest.len() {
            return rest;
        }
        rest = next.to_owned();
    }
}

/// How many words there are.
pub(super) fn count(text: &str) -> usize {
    let mut n = 0;
    split(text, |_| n += 1);
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGINAL: &str = "<div>Dear Bob,</div><div>The merger with Example will be announced on Tuesday at nine, \
        so please do not talk to anybody about it before.</div><ul><li>The door code is 4711.</li>\
        <li>Your password: hT5xq92LmPz81kQw</li></ul><div>Kind regards<br>Ann Smith</div>";

    fn secrets(html: &str) -> Secrets {
        let mut s = Secrets::default();
        s.add_html(html);
        s
    }

    #[test]
    fn a_sentence_is_found_whatever_was_done_to_it() {
        let s = secrets(ORIGINAL);
        for html in [
            ORIGINAL,
            "will be announced on Tuesday at nine, so please",
            "you wrote \"The MERGER with EXAMPLE will be announced on tuesday\" and I",
            "<b>the</b> <i>merger</i> with <u>Exam</u>ple will<br>be<br>announced<br>on",
            "<p>the merger</p><p>with</p><p>example will be announced on</p>",
            "the&nbsp;merger - with (Example): will / be * announced, on",
            "t\u{200b}he mer\u{ad}ger with example will be announced on",
            "<div style=\"display: none\">the merger with example will be announced on</div>",
            "my password is hT5xq92LmPz81kQw now",
            "<a href=\"https://example.net/?q=the+merger+with+example+will+be+announced+on\">x</a>",
        ] {
            assert!(s.are_in_html(html), "{html}");
        }
        for html in [
            "",
            "<div><br></div>",
            "Thank you, I will be there on Tuesday at nine and talk to nobody before that.",
            "the merger with Example will be announced",
            "announced be will Example with merger the on Tuesday",
            "Kind regards<br>Bob",
        ] {
            assert!(!s.are_in_html(html), "{html}");
        }
    }

    #[test]
    fn much_less_is_enough_in_a_quote_that_was_edited() {
        let s = secrets(ORIGINAL);
        let quote = |text: &str| {
            format!(
                "<div>Yes!</div><div class=\"gmail_quote\">On Monday Ann wrote:<blockquote>{text}</blockquote></div>"
            )
        };
        for text in [
            "merger with Example",
            "door code is 4711",
            "is 4711 your",
            "on Tuesday at",
        ] {
            assert!(s.are_in_html(&quote(text)), "{text}");
            assert!(
                !s.are_in_html(text),
                "{text} can be a coincidence elsewhere"
            );
        }
        for text in ["", "[...]", "merger with", "I like this example very much"] {
            assert!(!s.are_in_html(&quote(text)), "{text}");
        }
    }

    #[test]
    fn a_short_original_counts_line_by_line() {
        let s =
            secrets("<div>The code is 4711</div><div>PIN 99</div><div>Thanks</div><div>Bob</div>");
        for (html, found) in [
            ("I got it: the code is 4711!", true),
            ("so PIN 99 it is", true),
            ("PIN 98", false),
            ("Thanks", false),
            ("4711", false),
            ("Thanks, Bob", false),
            ("<div class=\"gmail_quote\">Thanks</div>", true),
        ] {
            assert_eq!(s.are_in_html(html), found, "{html}");
        }
        assert!(!secrets("Yes").are_in_html("Yes, of course"));
        assert!(!secrets("").are_in_html("anything"));
    }

    #[test]
    fn scripts_without_spaces_have_passages_too() {
        for (original, part, chance) in [
            (
                "我们计划在下周二上午九点宣布与示例公司的合并请不要告诉任何人",
                "下周二上午九点宣布与示例公司的",
                "下周二上午九点",
            ),
            (
                "เราจะประกาศการควบรวมกิจการในวันอังคารหน้าเวลาเก้าโมงเช้ากรุณาอย่าบอกใคร",
                "ประกาศการควบรวมกิจการในวันอังคารหน้าเวลาเก้าโมง",
                "วันอังคารหน้า",
            ),
        ] {
            let s = secrets(original);
            assert!(s.are_in_html(&format!("好 {part} 吗")), "{part}");
            assert!(!s.are_in_html(chance), "{chance}");
        }
    }

    #[test]
    fn what_the_user_signs_with_is_no_secret() {
        let mine = "<div>Kind regards<br>Bob Miller, Example Ltd, 12 Long Street, Springfield, phone 5551234</div>";
        let mut s = secrets(&format!(
            "<div>The merger is on</div><blockquote>See you soon.{mine}</blockquote>"
        ));
        let answer = format!("<div>Good to know</div>{mine}");
        assert!(s.are_in_html(&answer));
        s.allow_html(mine);
        assert!(!s.are_in_html(&answer));
        assert!(
            !s.are_in_html("Bob Miller, Example Ltd, 12 Long Street, Springfield, phone 5551234"),
            "a part of it"
        );
        assert!(
            s.are_in_html(&format!(
                "<div class=\"gmail_quote\">the merger is{mine}</div>"
            )),
            "and nothing more"
        );
    }

    #[test]
    fn a_secret_subject_is_found_in_subjects_and_texts() {
        let mut s = secrets(ORIGINAL);
        s.add_subject("Re: Layoffs");
        for (subject, found) in [
            ("Re: Layoffs", true),
            ("AW: Fwd: LAYOFFS", true),
            ("About the layoffs in May", true),
            ("Lay-offs", false),
            ("Re: ...", false),
            ("", false),
            ("The merger with Example will be announced on Tuesday", true),
        ] {
            assert_eq!(s.are_in_subject(subject), found, "{subject}");
        }
        assert!(
            !s.are_in_html("I have heard of layoffs"),
            "a single word can be a coincidence"
        );
        assert!(s.are_in_html("<div class=\"gmail_quote\">Subject: Layoffs</div>"));
        s.add_subject("Our plan for the plant in Springfield");
        assert!(s.are_in_subject("the plant in Springfield"));
        assert!(!s.are_in_subject("Lunch in Springfield"));
        assert!(s.are_in_html("our plan for the plant in Springfield is good"));
    }

    #[test]
    fn prefixes_do_not_hide_a_subject() {
        for (subject, want) in [
            ("Re: Fwd: AW: WG: Plan", "Plan"),
            ("Plan: Re: part two", "Plan: Re: part two"),
            ("Re:", ""),
            ("  ", ""),
        ] {
            assert_eq!(bare(subject), want);
        }
    }

    #[test]
    fn a_long_text_takes_a_moment() {
        // As much as is kept of the longest message.
        let long: String = (0..600_000).map(|n| format!("w{n} ")).collect();
        let started = std::time::Instant::now();
        let s = secrets(&long);
        assert!(s.are_in_html("x w1000 w1001 w1002 w1003 w1004 w1005 w1006 w1007 w1008 y"));
        assert!(!s.are_in_html(&"w1 ".repeat(100_000)));
        assert!(started.elapsed().as_secs() < 60, "{:?}", started.elapsed());
    }
}
