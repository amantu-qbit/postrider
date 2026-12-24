//! format=flowed (RFC 3676): paragraphs that were wrapped for transport and can be joined again.

/// Column at which our own flowed text is broken.
const WIDTH: usize = 72;

/// Quote depth and content of a line. Senders write both `>>` and `> >`.
pub(crate) fn split_quote(line: &str) -> (usize, &str) {
    let mut rest = line;
    let mut depth = 0;
    loop {
        if let Some(r) = rest.strip_prefix('>') {
            rest = r;
        } else if depth > 0
            && let Some(r) = rest.strip_prefix(" >")
        {
            rest = r;
        } else {
            return (depth, rest);
        }
        depth += 1;
    }
}

/// Joins flowed lines. Quote marks are written as `>> text`.
pub(crate) fn unflow(text: &str, delsp: bool) -> String {
    let mut out = String::with_capacity(text.len());
    // Depth of the paragraph that the next line continues.
    let mut open: Option<usize> = None;
    let mut lines = text.split('\n').peekable();
    while let Some(line) = lines.next() {
        if line.is_empty() && lines.peek().is_none() {
            break;
        }
        let depth = line.bytes().take_while(|b| *b == b'>').count();
        let content = line.get(depth..).unwrap_or_default();
        let content = content.strip_prefix(' ').unwrap_or(content);
        let signature = content == "-- ";
        if open != Some(depth) || signature {
            if open.is_some() {
                out.push('\n');
            }
            if depth > 0 {
                out.extend(std::iter::repeat_n('>', depth));
                out.push(' ');
            }
        }
        let flowed = content.ends_with(' ') && !signature;
        let kept = if flowed && delsp {
            content.strip_suffix(' ')
        } else {
            None
        };
        out.push_str(kept.unwrap_or(content));
        if flowed {
            open = Some(depth);
        } else {
            out.push('\n');
            open = None;
        }
    }
    out
}

/// Whether text of unknown format was probably wrapped as flowed text: most lines that break near
/// the right margin end in a single space.
pub(crate) fn looks_flowed(text: &str) -> bool {
    let mut soft = 0usize;
    let mut hard = 0usize;
    let mut lines = text.split('\n').take(2000).peekable();
    while let Some(line) = lines.next() {
        let len = line.chars().count();
        let continues = lines.peek().is_some_and(|next| !next.trim().is_empty());
        if !(50..=80).contains(&len) || !continues {
            if line.ends_with(' ') && line != "-- " && len > 80 {
                return false;
            }
            continue;
        }
        if line.ends_with(' ') && !line.ends_with("  ") {
            soft += 1;
        } else if len >= 60 {
            hard += 1;
        }
    }
    soft > 0 && soft > hard * 3
}

/// Encodes text as format=flowed, without DelSp. Lines that must not be joined, such as quotes of
/// several lines, stay as they are.
pub(crate) fn flow(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 16);
    let mut lines = text.split('\n').peekable();
    while let Some(line) = lines.next() {
        if line.is_empty() && lines.peek().is_none() {
            break;
        }
        let line = line.trim_end_matches('\r');
        if line == "-- " {
            out.push_str("-- \n");
            continue;
        }
        // A trailing space would mean that the paragraph goes on.
        let line = line.trim_end_matches(' ');
        let depth = line.bytes().take_while(|b| *b == b'>').count();
        let (marks, content) = line.split_at_checked(depth).unwrap_or(("", line));
        let content = if depth > 0 {
            content.strip_prefix(' ').unwrap_or(content)
        } else {
            content
        };
        flow_line(&mut out, marks, content);
    }
    out
}

fn flow_line(out: &mut String, marks: &str, content: &str) {
    let width = WIDTH.saturating_sub(marks.len() + 1).max(20);
    let mut rest = content;
    loop {
        let (piece, more) = split_at_width(rest, width);
        out.push_str(marks);
        // Quoted lines always get the space. Others need it if they could be taken for something
        // else, by a reader of flowed text or by a mail server that protects "From " lines.
        if !marks.is_empty() || piece.starts_with([' ', '>']) || piece.starts_with("From ") {
            out.push(' ');
        }
        out.push_str(piece);
        out.push('\n');
        if more.is_empty() {
            return;
        }
        rest = more;
    }
}

/// Splits after the last space that keeps the first part within `width` columns, or after the
/// first space beyond if a word is longer. The space stays with the first part, which must not look
/// like the mark in front of a signature.
fn split_at_width(s: &str, width: usize) -> (&str, &str) {
    let mut last_space = None;
    for (column, (i, c)) in s.char_indices().enumerate() {
        let ends_word = c == ' '
            && s.get(i + 1..)
                .is_some_and(|r| !r.is_empty() && !r.starts_with(' '));
        if ends_word && s.get(..=i) != Some("-- ") {
            last_space = Some(i + 1);
        }
        if column + 1 >= width
            && let Some(at) = last_space
        {
            return s.split_at_checked(at).unwrap_or((s, ""));
        }
    }
    (s, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paragraphs_are_joined_within_their_quote_level() {
        let text =
            "This is \na paragraph.\nNext line.\n> quoted \n> text\n>> deeper \n> other\n\n end\n";
        assert_eq!(
            unflow(text, false),
            "This is a paragraph.\nNext line.\n> quoted text\n>> deeper \n> other\n\nend\n"
        );
    }

    #[test]
    fn signature_separator_and_stuffing() {
        assert_eq!(unflow("text \n-- \nMe\n", false), "text \n-- \nMe\n");
        assert_eq!(
            unflow(" >not a quote\n From here\n", false),
            ">not a quote\nFrom here\n"
        );
    }

    #[test]
    fn delsp_removes_the_space_used_for_wrapping() {
        assert_eq!(unflow("日本 \n語\n", true), "日本語\n");
        assert_eq!(unflow("two \nwords\n", false), "two words\n");
    }

    #[test]
    fn flow_and_unflow_are_inverse() {
        for text in [
            "short\n",
            "A long paragraph that has to be wrapped because it does not fit into seventy-two columns of text at all.\n\nSecond.\n",
            "> A long quoted paragraph that has to be wrapped because it does not fit into seventy-two columns.\n>> and a nested one\n",
            "From the start\n indented\n  two spaces\n>quote without space\n",
            "-- \nSignature\n",
            "-- not-a-signature-but-the-beginning-of-a-line-that-has-a-word-too-long-to-stay-in-it and more\n",
            "word   with   several   spaces that is long enough to be wrapped somewhere, hopefully not wrongly\n",
            "https://example.com/a/very/long/link/that/cannot/be/broken/because/it/contains/no/spaces/at/all and more\n",
            "",
            "\n\n",
        ] {
            let flowed = flow(text);
            let longest = flowed
                .lines()
                .filter(|l| l.contains(' '))
                .map(str::len)
                .max()
                .unwrap_or(0);
            assert!(longest <= 110, "{flowed}");
            let expected = text.replace(">quote", "> quote");
            assert_eq!(unflow(&flowed, false), expected, "{flowed:?}");
        }
    }

    #[test]
    fn detection_without_the_parameter() {
        let flowed =
            flow(&"All work and no play makes Jack a dull boy, they say again. ".repeat(20));
        assert!(looks_flowed(&flowed));
        // The same text wrapped hard.
        let hard: String = flowed
            .lines()
            .map(|l| format!("{}\n", l.trim_end()))
            .collect();
        assert!(!looks_flowed(&hard));
        assert!(!looks_flowed("short lines \nwith spaces \nat the end \n"));
        assert!(!looks_flowed(""));
    }

    #[test]
    fn quote_marks_with_and_without_spaces() {
        assert_eq!(split_quote("> > a"), (2, " a"));
        assert_eq!(split_quote(">>a"), (2, "a"));
        assert_eq!(split_quote(" > a"), (0, " > a"));
        assert_eq!(split_quote(""), (0, ""));
    }
}
