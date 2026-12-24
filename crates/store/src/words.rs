//! What counts as a word, and when two of them are the same.
//!
//! The index, queries and the names of people all go through here, so that one finds what another
//! has stored.
//!
//! [`fold`] takes away what people leave out when they type: case, accents, vowel points, the
//! difference between full and half width. Letters that Unicode does not decompose, such as `ø` and
//! `ß`, are spelled out. What makes another word stays: the vowel signs and tone marks of South and
//! South-East Asia, and the dots that turn `か` into `が`.
//!
//! Chinese, Japanese and Thai are written without spaces, and Korean glues endings to its words. To
//! say where a word begins there takes a dictionary. So every pair of neighbouring characters is a
//! word in the index, and the last character is one by itself: `東京都` becomes `東京 京都 都`. A query
//! is cut into the same pairs, which have to be next to each other, and so finds any part of a text.
//! A single character is the beginning of a pair. Pairs rather than single characters, because every
//! character is in a great part of all messages, and few pairs are.

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::{
    canonical_combining_class, decompose_compatible, is_combining_mark,
};

/// In bytes. Longer words are cut off, in the index as in queries: they are keys and hashes.
const MAX_WORD: usize = 64;
/// Marks on one character. Nobody needs more, but some people have fun with them.
const MAX_MARKS: usize = 8;
/// Words of a phrase that are compared.
const MAX_SOUGHT: usize = 64;
/// Letters of a word that are the beginning of others while the user is typing. Fewer are the
/// beginning of a great part of all words, which says nothing and takes long.
const MIN_BEGINNING: usize = 3;

/// Has to be raised whenever the same text is cut in another way, so that an index made before is
/// made again.
pub(crate) const VERSION: i64 = 1;

/// Texts are the same if this makes them equal.
pub(crate) fn fold(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    let mut out = String::with_capacity(s.len());
    let mut compose = false;
    for c in s.chars() {
        match c {
            '\0'..='\x7f' => out.push(c.to_ascii_lowercase()),
            // Most of a Chinese, Japanese or Korean text. There is nothing to do.
            '\u{3041}'..='\u{3096}'
            | '\u{30a1}'..='\u{30fa}'
            | '\u{4e00}'..='\u{9fff}'
            | '\u{ac00}'..='\u{d7a3}' => {
                out.push(c);
            }
            _ if is_invisible(c) => {}
            // `Rust™` is not `rusttm`.
            _ if !is_part(c) => out.push(c),
            _ => decompose_compatible(c, |part| {
                if !is_accent(part) && !is_invisible(part) {
                    compose |= is_combining_mark(part) || matches!(part, '\u{1100}'..='\u{11ff}');
                    part.to_lowercase().for_each(|c| spell(c, &mut out));
                }
            }),
        }
    }
    // Korean syllables and voiced kana are single characters again, in whatever form they came.
    if compose { out.nfc().collect() } else { out }
}

/// Appends a lower-case letter, or what is typed for it.
fn spell(c: char, out: &mut String) {
    let plain = match c {
        'ß' => "ss",
        'æ' => "ae",
        'œ' => "oe",
        'þ' => "th",
        'ø' => "o",
        'đ' | 'ð' => "d",
        'ħ' => "h",
        'ı' => "i",
        'ȷ' => "j",
        'ĸ' => "k",
        'ł' => "l",
        'ŋ' => "n",
        'ŧ' => "t",
        // At the end of a word.
        'ς' => "σ",
        // Persian and Arabic keyboards differ here.
        'ى' | 'ی' => "ي",
        'ک' => "ك",
        // Apostrophes that count as letters. The usual one does not.
        '\u{2b9}'..='\u{2bf}' => " ",
        _ => return out.push(c),
    };
    out.push_str(plain);
}

/// Hints for line breaks, joining and direction, and variants of one character.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{640}' | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
            | '\u{e0000}'..='\u{e0fff}'
    )
}

/// Marks that a reader does not miss.
fn is_accent(c: char) -> bool {
    match canonical_combining_class(c) {
        // Vowel signs, except for circles and the like around a character.
        0 => matches!(c, '\u{20dd}'..='\u{20e4}'),
        // Voiced kana, letters without their vowel, and the vowels and tones of Telugu, Thai, Lao
        // and Tibetan.
        8 | 9 | 84 | 91 | 103 | 107 | 118 | 122 | 129 | 130 | 132 => false,
        _ => true,
    }
}

/// Whether this belongs to a word. Everything else separates words.
pub(crate) fn is_part(c: char) -> bool {
    c.is_alphanumeric() || is_combining_mark(c)
}

/// Written without spaces between words, or with endings that belong to no word.
pub(crate) fn is_dense(c: char) -> bool {
    matches!(
        c,
        // Thai and Lao, Burmese, Khmer
        '\u{e00}'..='\u{eff}' | '\u{1000}'..='\u{109f}' | '\u{1780}'..='\u{17ff}'
            | '\u{a9e0}'..='\u{a9ff}' | '\u{aa60}'..='\u{aa7f}'
            // Korean
            | '\u{1100}'..='\u{11ff}' | '\u{a960}'..='\u{a97f}' | '\u{ac00}'..='\u{d7ff}'
            // Marks and numerals, kana, bopomofo
            | '\u{3005}'..='\u{3007}' | '\u{3021}'..='\u{303c}' | '\u{3040}'..='\u{31ff}' | '\u{1aff0}'..='\u{1b16f}'
            // Chinese characters
            | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'
            | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}'
    )
}

enum Piece<'a> {
    /// Between spaces or punctuation.
    Word(&'a str),
    /// A character without a space after it, with its marks. `joined`: it goes on where the piece
    /// before it ended, which was one as well.
    Unit { text: &'a str, joined: bool },
}

struct Pieces<'a> {
    rest: &'a str,
    in_run: bool,
}

/// `folded` has been through [`fold`].
fn pieces(folded: &str) -> Pieces<'_> {
    Pieces {
        rest: folded,
        in_run: false,
    }
}

impl<'a> Iterator for Pieces<'a> {
    type Item = Piece<'a>;

    fn next(&mut self) -> Option<Piece<'a>> {
        let (between, rest) = self.rest.split_at(self.rest.find(is_part)?);
        // Lines are broken in the middle of a word if a word does not end anywhere.
        let joined = self.in_run && matches!(between, "" | "\n" | "\r\n");
        self.in_run = rest.starts_with(is_dense);
        let mut length = 0;
        if self.in_run {
            for (n, c) in rest.chars().enumerate() {
                if n > 0 && (n > MAX_MARKS || !is_combining_mark(c)) {
                    break;
                }
                length += c.len_utf8();
            }
            let (text, rest) = rest.split_at(length);
            self.rest = rest;
            return Some(Piece::Unit { text, joined });
        }
        let end = rest
            .find(|c| !is_part(c) || is_dense(c))
            .unwrap_or(rest.len());
        let (word, rest) = rest.split_at(end);
        self.rest = rest;
        Some(Piece::Word(crate::text::clip(word, MAX_WORD)))
    }
}

/// Appends the words of a text for the index, each with a space behind it.
pub(crate) fn cut_into(text: &str, out: &mut String) {
    let mut add = |a: &str, b: &str| {
        out.push_str(a);
        out.push_str(b);
        out.push(' ');
    };
    let folded = fold(text);
    let mut last = None;
    for piece in pieces(&folded) {
        match piece {
            Piece::Unit { text, joined } => {
                if let Some(before) = last.replace(text) {
                    add(before, if joined { text } else { "" });
                }
            }
            Piece::Word(word) => {
                if let Some(before) = last.take() {
                    add(before, "");
                }
                add(word, "");
            }
        }
    }
    if let Some(before) = last {
        add(before, "");
    }
}

/// What to look for in the index: these words, next to each other.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Sought {
    pub words: Vec<String>,
    /// The last one may go on.
    pub open: bool,
}

/// Whether this is enough of a word to look for others that begin with it.
pub(crate) fn is_beginning(word: &str) -> bool {
    word.starts_with(is_dense) || word.chars().nth(MIN_BEGINNING - 1).is_some()
}

/// The words of a phrase. `open`: its last word may go on, if it is long enough.
pub(crate) fn sought(text: &str, open: bool) -> Sought {
    let mut out = Sought {
        words: Vec::new(),
        open,
    };
    // The character that waits for the next one, and whether it is the second of a pair already.
    let mut last: Option<(&str, bool)> = None;
    let folded = fold(text);
    for piece in pieces(&folded) {
        if out.words.len() >= MAX_SOUGHT {
            return Sought { open: false, ..out };
        }
        match piece {
            Piece::Unit { text, joined } => {
                if let Some((before, _)) = last.replace((text, joined)) {
                    out.words.push(if joined {
                        format!("{before}{text}")
                    } else {
                        before.to_owned()
                    });
                }
            }
            Piece::Word(word) => {
                // Something else follows the run, so it has to end here in the text as well.
                out.words
                    .extend(last.take().map(|(before, _)| before.to_owned()));
                out.words.push(word.to_owned());
            }
        }
    }
    if let Some((only, false)) = last {
        out.words.push(only.to_owned());
        out.open = true;
    }
    out.open &= out.words.last().is_some_and(|w| is_beginning(w));
    out
}

/// The other ways in which a word stands in a text. Arabic and Hebrew write words like `the`, `and`,
/// `in` and `for` together with the one that follows, and whoever looks for a meeting means all
/// mail about the meeting. What is typed with its article is looked for with it.
pub(crate) fn in_sentences(word: &str) -> Vec<String> {
    const THE: &str = "ال";
    /// The last one swallows a letter of the article.
    const FOR_THE: &str = "لل";
    const ARABIC: [&str; 5] = ["و", "ف", "ب", "ك", "ل"];
    const HEBREW: [&str; 9] = ["ה", "ו", "ב", "ל", "כ", "מ", "ש", "וה", "שה"];
    let named = word.strip_prefix(THE);
    if named
        .unwrap_or(word)
        .chars()
        .nth(MIN_BEGINNING - 1)
        .is_none()
    {
        // Too short to know what is a part of it.
        return Vec::new();
    }
    let all: Vec<String> = match word.chars().next() {
        Some('\u{620}'..='\u{64a}') => {
            let bare = named.unwrap_or(word);
            let the = ARABIC[..4].iter().map(|p| format!("{p}{THE}{bare}"));
            let the = the.chain([format!("{FOR_THE}{bare}")]);
            if named.is_some() {
                the.collect()
            } else {
                let alone = ARABIC.iter().map(|p| format!("{p}{bare}"));
                the.chain([format!("{THE}{bare}")]).chain(alone).collect()
            }
        }
        Some('\u{5d0}'..='\u{5ea}') => HEBREW.iter().map(|p| format!("{p}{word}")).collect(),
        _ => Vec::new(),
    };
    // As it is in the index.
    all.iter()
        .map(|w| crate::text::clip(w, MAX_WORD).to_owned())
        .collect()
}

/// Whether there is anything in it that can be found.
pub(crate) fn has_word(text: &str) -> bool {
    pieces(&fold(text)).next().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cut(text: &str) -> String {
        let mut out = String::new();
        cut_into(text, &mut out);
        out.trim_end().to_owned()
    }

    #[test]
    fn what_looks_the_same_to_a_reader_is_the_same() {
        for (a, b) in [
            ("MÜLLER", "muller"),
            ("Mu\u{308}ller", "muller"),
            ("Straße STRASSE ẞ", "strasse strasse ss"),
            (
                "Ærø Œuvre Þór Łódź Đặng ħal",
                "aero oeuvre thor lodz dang hal",
            ),
            ("ǿ ǽ", "o ae"),
            ("İstanbul Iğdır", "istanbul igdir"),
            ("ΝΊΚΟΣ", "νικοσ"),
            ("Νίκος", "νικοσ"),
            ("Ёлка", "елка"),
            ("ᲗᲑᲘᲚᲘᲡᲘ", "თბილისი"),
            ("ＡＢＣ１２３", "abc123"),
            ("ﬁnance", "finance"),
            ("ǅ", "dz"),
            ("CO₂ m²", "co2 m2"),
            ("שָׁלוֹם", "שלום"),
            ("مُحَمَّد", "محمد"),
            ("أحمد", "احمد"),
            ("کتاب", "كتاب"),
            ("مـحـمـد", "محمد"),
            ("می\u{200c}خواهم", "ميخواهم"),
            ("Donau\u{ad}dampf", "donaudampf"),
            ("ｶﾞﾗｽ", "ガラス"),
            ("カ\u{3099}ラス", "ガラス"),
            ("\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}", "한글"),
            ("1\u{fe0f}\u{20e3}", "1"),
        ] {
            assert_eq!(fold(a), b, "{a}");
        }
    }

    #[test]
    fn a_word_is_looked_for_with_what_is_written_in_front_of_it() {
        let has = |word: &str, other: &str| in_sentences(word).iter().any(|w| w == other);
        for other in ["الاجتماع", "والاجتماع", "للاجتماع", "باجتماع"]
        {
            assert!(has("اجتماع", other), "{other}");
        }
        assert!(has("الاجتماع", "للاجتماع") && !has("الاجتماع", "اجتماع"));
        assert!(has("פגישה", "הפגישה"));
        for word in ["meeting", "اب", "الاب", "会议", "встреча", ""] {
            assert_eq!(in_sentences(word), [""; 0], "{word}");
        }
        let long = "ا".repeat(MAX_WORD / 2);
        assert!(in_sentences(&long).iter().all(|w| w.len() <= MAX_WORD));
    }

    #[test]
    fn what_makes_another_word_stays() {
        for (a, b) in [
            ("ガラス", "カラス"),
            ("क्या", "कया"),
            ("कि", "का"),
            ("ที่", "ที"),
            ("한", "하"),
        ] {
            assert_ne!(fold(a), fold(b), "{a}");
        }
        // Neither of these is a part of the word in front.
        assert_eq!(cut("Rust™ Preis® 5€"), "rust preis 5");
        assert_eq!(
            cut("Qurʾān Hawaiʻi м'я м’я мʼя"),
            "qur an hawai i м я м я м я"
        );
    }

    #[test]
    fn folding_twice_changes_nothing() {
        // Every character on its own, and behind a letter with an accent.
        for c in '\0'..=char::MAX {
            let once = fold(&c.to_string());
            assert_eq!(fold(&once), once, "{:x}", c as u32);
        }
        for c in ('\u{80}'..'\u{3400}')
            .chain('\u{a000}'..'\u{ac10}')
            .chain('\u{f900}'..'\u{1ffff}')
        {
            let once = fold(&format!("é{c}か{c}"));
            assert_eq!(fold(&once), once, "{:x}", c as u32);
        }
    }

    #[test]
    fn texts_are_cut_into_words() {
        for (text, words) in [
            ("", ""),
            (" .,- \n", ""),
            ("Hello, world!", "hello world"),
            ("anna.smith@example.com", "anna smith example com"),
            ("don't O'Brien l’avion", "don t o brien l avion"),
            ("snake_case C++ 3.14 #42", "snake case c 3 14 42"),
            ("naïve–café", "naive cafe"),
            ("प्रिय मित्र", "प्रिय मित्र"),
            // Without spaces: pairs, and the end.
            ("東京都", "東京 京都 都"),
            ("都", "都"),
            ("東京 大阪", "東京 京 大阪 阪"),
            ("会議（東京）", "会議 議 東京 京"),
            ("iPhone手机壳", "iphone 手机 机壳 壳"),
            ("2026年12月", "2026 年 12 月"),
            ("회사에서", "회사 사에 에서 서"),
            ("กี่บาท", "กี่บ บา าท ท"),
            // A line that was full.
            ("今日は天\n気です", "今日 日は は天 天気 気で です す"),
            ("天\r\n気", "天気 気"),
            ("天\n\n気", "天 気"),
            ("天 気", "天 気"),
        ] {
            assert_eq!(cut(text), words, "{text:?}");
            assert_eq!(has_word(text), !words.is_empty(), "{text:?}");
        }
    }

    #[test]
    fn a_query_is_cut_like_the_text_it_looks_for() {
        let q = |text: &str, open| {
            let s = sought(text, open);
            format!("{}{}", s.words.join(" "), if s.open { "*" } else { "" })
        };
        for (text, exact, open) in [
            ("hello", "hello", "hello*"),
            ("foo-bar", "foo bar", "foo bar*"),
            ("...", "", ""),
            // Two letters are the beginning of too many words.
            ("hello me", "hello me", "hello me"),
            ("hello men", "hello men", "hello men*"),
            ("都", "都*", "都*"),
            ("京都", "京都", "京都*"),
            ("東京都", "東京 京都", "東京 京都*"),
            // The run ends in front of a space or another script, and so it must in the text.
            ("東京 大阪", "東京 京 大阪", "東京 京 大阪*"),
            ("手机 iphone", "手机 机 iphone", "手机 机 iphone*"),
            ("iphone手", "iphone 手*", "iphone 手*"),
            ("12月", "12 月*", "12 月*"),
        ] {
            assert_eq!(q(text, false), exact, "{text}");
            assert_eq!(q(text, true), open, "{text}");
        }
    }

    #[test]
    fn nothing_grows_without_bound() {
        assert_eq!(cut(&"x".repeat(1000)).len(), MAX_WORD);
        assert_eq!(cut(&"é".repeat(1000)).len(), MAX_WORD);
        assert_eq!(
            cut(&"ᄀ".repeat(1000)).split(' ').map(str::len).max(),
            Some(6)
        );
        let zalgo = format!("ก{}", "\u{e49}".repeat(10_000));
        assert!(
            cut(&zalgo)
                .split(' ')
                .all(|w| w.len() <= 2 * 3 * (MAX_MARKS + 1))
        );
        assert_eq!(cut(&format!("a{}", "\u{301}".repeat(10_000))), "a");
        assert_eq!(
            sought(&"a ".repeat(1000), true),
            Sought {
                words: vec!["a".into(); MAX_SOUGHT],
                open: false
            }
        );
    }
}
