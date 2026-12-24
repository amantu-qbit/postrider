//! Rules and the automatic reply as a script.
//!
//! On this computer all rules that match count, and what they do does not depend on their order
//! except for the folder, where the last one wins. In a script a message is put away the moment
//! that is asked for, with the flags it has by then, and again with the next rule. So the rules only
//! note what they want, and it is carried out at the end. That takes the extension `variables`.
//! Without it, a rule that puts a message away has to be the last one that is applied to it.

use crate::{
    Action, Capabilities, Outcome, Rule,
    condition::{Reason, Test, Translator, all, any, not},
    dates, folder,
    text::{clean, parts, strings},
};
use pr_types::{Error, Result, Vacation};
use std::{collections::BTreeSet, fmt::Write as _};

/// Days until somebody gets the automatic reply again. Google has the same.
const DAYS: u8 = 4;
/// How long the filters may be, in steps. Stalwart stops a script after 5000 of them. The rest is for
/// what comes after the filters, and for the script that ours hands over to.
const MAX_STEPS: usize = 4000;
/// To put a message into a folder, once it is decided.
const STEPS_PER_FOLDER: usize = 7;

/// Everything the script does.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Wishes<'a> {
    pub rules: &'a [Rule],
    pub vacation: &'a Vacation,
    /// The user's own addresses. Only messages to one of them are answered.
    pub addresses: &'a [String],
    /// Another script that goes on with what is left in the inbox.
    pub then: Option<Then<'a>>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Then<'a> {
    pub name: &'a str,
    /// It moves nothing, so it can look at every message.
    pub only_answers: bool,
}

/// What a line of the script belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    Rule(usize),
    Vacation,
    Then,
    Other,
}

#[derive(Debug)]
pub(crate) struct Generated {
    pub text: String,
    pub outcomes: Vec<Outcome>,
    /// Where something begins, as a number of line breaks.
    places: Vec<(usize, Place)>,
}

impl Generated {
    /// What stands in this line. The first one is 1.
    pub fn place(&self, line: usize) -> Place {
        let begun = self.places.iter().rev().find(|(before, _)| *before < line);
        begun.map_or(Place::Other, |(_, place)| *place)
    }

    /// There is something to do for the server.
    pub fn is_needed(&self) -> bool {
        let is_real =
            |(_, place): &(usize, Place)| matches!(place, Place::Rule(_) | Place::Vacation);
        self.places.iter().any(is_real)
    }

    fn mark(&mut self, place: Place) {
        let before = self.text.matches('\n').count();
        self.places.push((before, place));
    }

    fn line(&mut self, line: &str) {
        self.text.push_str(line);
        self.text.push_str("\r\n");
    }

    /// `if test { … }`
    fn block(&mut self, test: &Test, variables: bool, lines: &[String]) {
        self.line(&format!("if {} {{", test.write(variables)));
        lines.iter().for_each(|l| self.line(&format!("    {l}")));
        self.line("}");
    }
}

/// A rule that the server can apply, translated.
struct Part {
    test: Test,
    flags: Vec<String>,
    redirects: Vec<String>,
    copies: Vec<usize>,
    /// Which folder, or none, which is the inbox.
    folder: Option<Option<usize>>,
}

impl Part {
    /// How many steps this takes, if everything has to be looked at. A test is one, and so is the
    /// jump after it.
    fn steps(&self) -> usize {
        let folders = self.copies.len() + usize::from(self.folder.is_some());
        let actions = self.flags.len() + self.redirects.len() + folders + 1;
        2 * (self.test.leaves() + 1) + actions + STEPS_PER_FOLDER * folders
    }
}

/// For each rule whether a server like this could apply it. Rules that depend on each other are
/// seen together, so this wants all of an account, in their order.
#[must_use]
pub fn assess(rules: &[Rule], capabilities: &Capabilities) -> Vec<Outcome> {
    let wishes = Wishes {
        rules,
        vacation: &Vacation::default(),
        addresses: &[],
        then: None,
    };
    // Only the automatic reply can fail as a whole.
    generate(&wishes, &BTreeSet::new(), capabilities)
        .map(|generated| generated.outcomes)
        .unwrap_or_default()
}

/// Writes the script. `refused` are rules that the server does not take, for reasons of its own.
pub(crate) fn generate(
    wishes: &Wishes<'_>,
    refused: &BTreeSet<usize>,
    caps: &Capabilities,
) -> Result<Generated> {
    let variables = caps.has("variables");
    let mut writer = Writer {
        language: Translator {
            caps,
            variables,
            uses: BTreeSet::new(),
            differences: BTreeSet::new(),
        },
        folders: Vec::new(),
        trash: BTreeSet::new(),
        redirects: BTreeSet::new(),
    };
    let mut outcomes = Vec::new();
    let mut parts = Vec::new();
    let mut steps = 0;
    for (n, rule) in wishes.rules.iter().enumerate() {
        let mut part = if refused.contains(&n) {
            Err("The server does not accept this filter".into())
        } else {
            writer.part(rule)
        };
        let more = part.as_ref().map_or(0, Part::steps);
        if steps + more > MAX_STEPS {
            part = Err("All filters together are too much for the server".into());
        } else {
            steps += more;
        }
        let differences = std::mem::take(&mut writer.language.differences);
        outcomes.push(Outcome {
            on_server: part.is_ok(),
            note: match &part {
                Err(reason) => Some(reason.clone()),
                Ok(_) if differences.is_empty() => None,
                Ok(_) => Some(differences.into_iter().collect::<Vec<_>>().join(". ")),
            },
        });
        parts.push(part.ok());
    }
    if !variables {
        only_the_last(wishes.rules, &mut parts, &mut outcomes);
    }

    let mut out = Generated {
        text: String::new(),
        outcomes,
        places: Vec::new(),
    };
    let vacation = writer.vacation(wishes)?;
    let reply = |out: &mut Generated| {
        if let Some((test, command)) = &vacation {
            out.line("");
            out.mark(Place::Vacation);
            out.line("# Automatic reply");
            out.block(test, variables, std::slice::from_ref(command));
        }
    };
    if !variables {
        reply(&mut out);
    }
    let then = wishes.then.map(|then| writer.include(then));
    for (n, (part, rule)) in parts.iter().zip(wishes.rules).enumerate() {
        let Some(part) = part else { continue };
        out.line("");
        out.mark(Place::Rule(n));
        out.line(&format!("# rule:[{}]", shorten(&clean(&rule.name))));
        writer.rule(&mut out, part, rule.stop, then.as_ref());
    }
    if parts.iter().any(Option::is_some) || !variables {
        out.mark(Place::Other);
    }
    if variables {
        reply(&mut out);
        writer.carry_out(&mut out, &parts, then.as_ref());
    }
    if let Some(then) = &then {
        out.line("");
        out.mark(Place::Then);
        out.line("# Filters that were there before");
        out.line(&then.command);
    }

    // What is needed is only known now. It has to come first.
    let mut definitions = Vec::new();
    let mut required = std::mem::take(&mut writer.language.uses);
    if variables {
        definitions = name_parts(&mut out.text, caps.knows_characters());
        if out.text.contains("${") {
            required.insert("variables");
        }
    }
    let mut head = String::new();
    if !required.is_empty() {
        let required = strings(&required.into_iter().collect::<Vec<_>>(), false);
        let required = if required.starts_with('[') {
            required
        } else {
            format!("[{required}]")
        };
        let _ = write!(head, "require {required};\r\n");
    }
    definitions.iter().for_each(|d| head.push_str(d));
    let lines = head.matches('\n').count();
    out.places
        .iter_mut()
        .for_each(|(before, _)| *before += lines);
    out.text.insert_str(0, &head);
    Ok(out)
}

/// Defines what the expressions in a script have in common, so that it does not grow by a page
/// with every filter. A variable stands for exactly what it replaces, so nothing else changes.
fn name_parts(script: &mut String, classes: bool) -> Vec<String> {
    let define = |name: &str, value: &str| format!("set \"{name}\" \"{value}\";\r\n");
    let mut definitions = Vec::new();
    for (name, part) in parts(classes) {
        if script.contains(&part) {
            *script = script.replace(&part, &format!("${{{name}}}"));
            definitions.push(define(&name, &part));
        }
    }
    if script.contains("${dollar}") {
        definitions.push(define("dollar", "$"));
    }
    definitions
}

/// Without variables nothing is remembered from one rule to the next.
fn only_the_last(rules: &[Rule], parts: &mut [Option<Part>], outcomes: &mut [Outcome]) {
    let mut is_last = true;
    for ((rule, slot), outcome) in rules.iter().zip(parts).zip(outcomes).rev() {
        let Some(part) = slot else { continue };
        let puts_away = part.folder.is_some_and(|f| f.is_some()) || !part.copies.is_empty();
        if puts_away && !rule.stop && !is_last {
            *slot = None;
            *outcome = Outcome {
                on_server: false,
                note: Some(
                    "This server cannot apply other filters to a message that this one has moved or \
                     copied. It could run there if no other filters were applied after it"
                        .into(),
                ),
            };
        } else {
            is_last = false;
        }
    }
}

fn shorten(name: &str) -> &str {
    name.get(..name.floor_char_boundary(100))
        .unwrap_or_default()
}

/// The command that hands over to another script.
struct Include {
    command: String,
    only_answers: bool,
}

struct Writer<'a> {
    language: Translator<'a>,
    /// All folders that something goes to. Their numbers are what the variables hold.
    folders: Vec<String>,
    /// Which of them are the trash.
    trash: BTreeSet<usize>,
    redirects: BTreeSet<String>,
}

impl Writer<'_> {
    fn part(&mut self, rule: &Rule) -> std::result::Result<Part, Reason> {
        // A rule that cannot be translated leaves no traces.
        let (uses, folders) = (self.language.uses.clone(), self.folders.len());
        let (trash, redirects) = (self.trash.clone(), self.redirects.clone());
        let part = self.try_part(rule);
        if part.is_err() {
            self.language.uses = uses;
            self.folders.truncate(folders);
            (self.trash, self.redirects) = (trash, redirects);
        }
        part
    }

    fn try_part(&mut self, rule: &Rule) -> std::result::Result<Part, Reason> {
        let mut part = Part {
            test: self.language.condition(&rule.condition)?,
            flags: Vec::new(),
            redirects: Vec::new(),
            copies: Vec::new(),
            folder: None,
        };
        for action in &rule.actions {
            match action {
                Action::File(id) => part.folder = Some(self.folder(id)?),
                Action::Trash(id) => {
                    let folder = self.folder(id)?;
                    self.trash.extend(folder);
                    part.folder = Some(folder);
                }
                Action::Keep => part.folder = Some(None),
                Action::Copy(id) => {
                    self.need_copy()?;
                    // A copy in the inbox is the message itself.
                    part.copies.extend(self.folder(id)?);
                }
                Action::Flag(flag) => {
                    self.language.need(
                        "imap4flags",
                        "The filters of this server cannot mark messages",
                    )?;
                    if !is_flag(flag) {
                        return Err("This filter adds a label that the server cannot store".into());
                    }
                    part.flags.push(flag.clone());
                }
                Action::Redirect(to) => {
                    self.need_copy()?;
                    if !is_address(to) {
                        return Err("This filter forwards to something that is no address".into());
                    }
                    self.redirects.insert(to.to_ascii_lowercase());
                    let most = self.language.caps.max_redirects.unwrap_or(u32::MAX);
                    if self.redirects.len() > usize::try_from(most).unwrap_or(usize::MAX) {
                        return Err(match most {
                            0 => "This server does not forward messages".into(),
                            1 => "This server forwards messages to no more than one address".into(),
                            _ => format!(
                                "This server forwards messages to no more than {most} addresses"
                            ),
                        });
                    }
                    part.redirects.push(to.clone());
                }
                Action::OnlyHere(what) => {
                    return Err(format!("The server cannot {}", clean(what)));
                }
            }
        }
        Ok(part)
    }

    fn need_copy(&mut self) -> std::result::Result<(), Reason> {
        self.language
            .need("copy", "The filters of this server cannot make copies")
    }

    /// The number of a folder. `None` for the inbox, where messages are anyway.
    fn folder(&mut self, id: &str) -> std::result::Result<Option<usize>, Reason> {
        if id.eq_ignore_ascii_case("INBOX") {
            return Ok(None);
        }
        self.language.need(
            "fileinto",
            "The filters of this server cannot move messages",
        )?;
        let name =
            folder::name(id).ok_or("The name of the folder cannot be written in a filter")?;
        if let Some(at) = self.folders.iter().position(|f| *f == name) {
            return Ok(Some(at + 1));
        }
        self.folders.push(name);
        Ok(Some(self.folders.len()))
    }

    fn name(&self, folder: usize) -> String {
        let name = folder.checked_sub(1).and_then(|n| self.folders.get(n));
        self.language.string(name.map_or("INBOX", |n| n))
    }

    /// It would be an error to put something into a folder that is gone, and then nothing else in
    /// the script would count either.
    fn exists(&mut self, folder: usize) -> Test {
        if !self.language.caps.has("mailbox") {
            return Test::Always;
        }
        self.language.uses.insert("mailbox");
        Test::Plain(format!("mailboxexists {}", self.name(folder)))
    }

    fn rule(&mut self, out: &mut Generated, part: &Part, stop: bool, then: Option<&Include>) {
        let mut lines = Vec::new();
        for flag in &part.flags {
            lines.push(format!("addflag {};", self.language.string(flag)));
        }
        for to in &part.redirects {
            lines.push(format!("redirect :copy {};", self.language.string(to)));
        }
        if self.language.variables {
            for folder in &part.copies {
                lines.push(format!("set \"copy{folder}\" \"1\";"));
            }
            if let Some(folder) = part.folder {
                let folder = folder.map_or_else(String::new, |n| n.to_string());
                lines.push(format!("set \"folder\" \"{folder}\";"));
            }
            if stop {
                lines.push("set \"done\" \"1\";".into());
            }
            let test = all(vec![not(is("done", "1")), part.test.clone()]);
            out.block(&test, true, &lines);
            return;
        }
        for folder in &part.copies {
            // The message goes there itself. Dovecot takes the two for one, and would leave the
            // message in the inbox as well.
            if part.folder == Some(Some(*folder)) {
                continue;
            }
            let command = format!("fileinto :copy {};", self.name(*folder));
            lines.push(guarded(&self.exists(*folder), &command));
        }
        let mut end = String::new();
        if let Some(then) = then {
            let _ = write!(end, "{} ", then.command);
        }
        end.push_str("stop;");
        if let Some(Some(folder)) = part.folder {
            let more = then.filter(|t| t.only_answers).map_or("stop;", |_| &end);
            let command = format!("fileinto {}; {more}", self.name(folder));
            lines.push(guarded(&self.exists(folder), &command));
        }
        if stop {
            lines.push(end);
        }
        out.block(&part.test, false, &lines);
    }

    /// What all rules together have decided.
    fn carry_out(&mut self, out: &mut Generated, parts: &[Option<Part>], then: Option<&Include>) {
        let all_parts = || parts.iter().flatten();
        let copies: BTreeSet<usize> = all_parts().flat_map(|p| p.copies.iter().copied()).collect();
        let folders: BTreeSet<usize> = all_parts().filter_map(|p| p.folder?).collect();
        // If the server does not like a folder, that is a mistake of the first rule that uses it.
        let place = |n: usize| {
            let uses = |p: &Part| p.copies.contains(&n) || p.folder == Some(Some(n));
            let first = parts.iter().position(|p| p.as_ref().is_some_and(uses));
            first.map_or(Place::Other, Place::Rule)
        };
        if !(copies.is_empty() && folders.is_empty()) {
            out.line("");
            out.mark(Place::Other);
            out.line("# What the filters above have decided");
        }
        for n in copies {
            out.mark(place(n));
            let mut tests = vec![is(&format!("copy{n}"), "1")];
            if folders.contains(&n) {
                tests.push(not(is("folder", &n.to_string())));
            }
            tests.push(self.exists(n));
            out.block(
                &all(tests),
                true,
                &[format!("fileinto :copy {};", self.name(n))],
            );
        }
        for n in folders {
            out.mark(place(n));
            let test = all(vec![is("folder", &n.to_string()), self.exists(n)]);
            let mut lines = vec![format!("fileinto {};", self.name(n))];
            let then = then.filter(|t| t.only_answers && !self.trash.contains(&n));
            lines.extend(then.map(|t| t.command.clone()));
            lines.push("stop;".into());
            out.block(&test, true, &lines);
        }
    }

    fn include(&mut self, then: Then<'_>) -> Include {
        self.language.uses.insert("include");
        let name = self.language.string(then.name);
        Include {
            // It may be deleted without telling us.
            command: format!("include :personal :optional {name};"),
            only_answers: then.only_answers,
        }
    }

    fn vacation(&mut self, wishes: &Wishes<'_>) -> Result<Option<(Test, String)>> {
        let Vacation {
            enabled,
            from,
            until,
            subject,
            message,
            contacts_only,
        } = wishes.vacation;
        if !enabled {
            return Ok(None);
        }
        let unsupported = |reason: Reason| Error::unsupported(reason);
        if *contacts_only {
            return Err(Error::unsupported(
                "This server cannot limit automatic replies to contacts",
            ));
        }
        if from.zip(*until).is_some_and(|(from, until)| from >= until) {
            return Err(Error::invalid(
                "The automatic reply has to begin before it ends",
            ));
        }
        let language = &mut self.language;
        language
            .need("vacation", "This server has no automatic replies")
            .map_err(unsupported)?;
        let mut tests: Vec<Test> = self
            .trash
            .iter()
            .filter(|_| language.variables)
            .map(|n| not(is("folder", &n.to_string())))
            .collect();
        for (moment, later, earlier) in [(from, "gt", "ge"), (until, "lt", "lt")] {
            let Some(moment) = moment else { continue };
            for extension in ["date", "relational"] {
                let reason = "This server cannot begin and end automatic replies by itself";
                language.need(extension, reason).map_err(unsupported)?;
            }
            let (date, time) = dates::write(*moment);
            let now = |how: &str, part: &str, value: &str| {
                let test = format!("currentdate :zone \"+0000\" {how} \"{part}\" \"{value}\"");
                Test::Plain(test)
            };
            tests.push(any(vec![
                now(&format!(":value \"{later}\""), "date", &date),
                all(vec![
                    now(":is", "date", &date),
                    now(&format!(":value \"{earlier}\""), "time", &time),
                ]),
            ]));
        }
        let mut command = format!("vacation :days {DAYS}");
        let addresses: Vec<String> = wishes.addresses.iter().map(|a| clean(a)).collect();
        let addresses: Vec<&String> = addresses.iter().filter(|a| is_address(a)).collect();
        if !addresses.is_empty() {
            let _ = write!(
                command,
                " :addresses {}",
                strings(&addresses, language.variables)
            );
        }
        let subject = clean(subject);
        if !subject.is_empty() {
            let _ = write!(command, " :subject {}", language.string(&subject));
        }
        // Lines end as they do in mail.
        let message = message.replace("\r\n", "\n").replace(['\r', '\n'], "\r\n");
        let _ = write!(command, " {};", language.string(message.trim_end()));
        Ok(Some((all(tests), command)))
    }
}

/// Whether a variable has this value.
fn is(variable: &str, value: &str) -> Test {
    Test::Plain(format!("string :is \"${{{variable}}}\" \"{value}\""))
}

fn guarded(test: &Test, command: &str) -> String {
    match test {
        Test::Always => command.into(),
        test => format!("if {} {{ {command} }}", test.write(false)),
    }
}

/// `\Seen` or a keyword, which is an atom of IMAP.
fn is_flag(flag: &str) -> bool {
    let name = flag.strip_prefix('\\').unwrap_or(flag);
    let is_allowed = |b: u8| b.is_ascii_graphic() && !b"(){%*\"\\]".contains(&b);
    (1..=200).contains(&name.len()) && name.bytes().all(is_allowed)
}

/// One address without anything around it.
fn is_address(text: &str) -> bool {
    let is_odd = |c: char| c.is_whitespace() || c.is_control() || "<>(),;:\"[]\\".contains(c);
    text.len() <= 320
        && !text.contains(is_odd)
        && text.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty() && !domain.is_empty() && !domain.contains('@')
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Condition, Text};

    const EVERYTHING: &str = "fileinto copy imap4flags variables mailbox include vacation date \
                              relational regex body envelope mime";

    fn caps(extensions: &str) -> Capabilities {
        Capabilities {
            extensions: extensions.split_whitespace().map(Into::into).collect(),
            ..Capabilities::default()
        }
    }

    fn rule(condition: Condition, actions: Vec<Action>, stop: bool) -> Rule {
        Rule {
            id: "1".into(),
            name: "Bank\r\n]".into(),
            condition,
            actions,
            stop,
            source: String::new(),
        }
    }

    fn rules() -> Vec<Rule> {
        let bills = Action::File("Bills".into());
        vec![
            rule(
                Condition::from("@bank.example"),
                vec![bills, Action::mark_read()],
                false,
            ),
            rule(
                Condition::Larger(1_000_000),
                vec![Action::Copy("Big &AOk-".into()), Action::Keep],
                true,
            ),
            rule(
                Condition::All(vec![]),
                vec![Action::Trash("Trash".into())],
                false,
            ),
        ]
    }

    fn write(rules: &[Rule], then: Option<Then<'_>>, extensions: &str) -> Generated {
        let vacation = Vacation {
            enabled: true,
            until: Some(1_798_761_600),
            subject: "Away".into(),
            message: "Back \"soon\".\n${folder}\n".into(),
            ..Vacation::default()
        };
        let wishes = Wishes {
            rules,
            vacation: &vacation,
            addresses: &["me@example.org".into(), "no address".into()],
            then,
        };
        generate(&wishes, &BTreeSet::new(), &caps(extensions)).unwrap()
    }

    #[test]
    fn a_whole_script() {
        let then = Some(Then {
            name: "roundcube",
            only_answers: true,
        });
        let script = write(&rules(), then, EVERYTHING);
        let expected = r##"require ["copy", "date", "fileinto", "imap4flags", "include", "mailbox", "relational", "vacation", "variables"];
set "dollar" "$";

# rule:[Bank ]]
if allof (not string :is "${done}" "1",
    header :contains "From" "@bank.example") {
    addflag "\\Seen";
    set "folder" "1";
}

# rule:[Bank ]]
if allof (not string :is "${done}" "1",
    size :over 1000000) {
    set "copy2" "1";
    set "folder" "";
    set "done" "1";
}

# rule:[Bank ]]
if not string :is "${done}" "1" {
    set "folder" "3";
}

# Automatic reply
if allof (not string :is "${folder}" "3",
    anyof (currentdate :zone "+0000" :value "lt" "date" "2027-01-01",
    allof (currentdate :zone "+0000" :is "date" "2027-01-01",
    currentdate :zone "+0000" :value "lt" "time" "00:00:00"))) {
    vacation :days 4 :addresses "me@example.org" :subject "Away" "Back \"soon\".
${dollar}{folder}";
}

# What the filters above have decided
if allof (string :is "${copy2}" "1",
    mailboxexists "Big é") {
    fileinto :copy "Big é";
}
if allof (string :is "${folder}" "1",
    mailboxexists "Bills") {
    fileinto "Bills";
    include :personal :optional "roundcube";
    stop;
}
if allof (string :is "${folder}" "3",
    mailboxexists "Trash") {
    fileinto "Trash";
    stop;
}

# Filters that were there before
include :personal :optional "roundcube";
"##;
        assert_eq!(script.text.replace("\r\n", "\n"), expected);
        assert!(!script.text.replace("\r\n", "").contains(['\r', '\n']));
    }

    /// Without `variables`, a message that has gone somewhere is not looked at any more.
    #[test]
    fn a_script_for_a_server_that_forgets() {
        let mut rules = rules();
        let script = write(
            &rules,
            None,
            "fileinto copy imap4flags vacation date relational",
        );
        let notes: Vec<_> = script.outcomes.iter().map(|o| o.note.is_some()).collect();
        assert_eq!(notes, [true, false, false]);
        assert!(
            script.outcomes[0]
                .note
                .as_ref()
                .unwrap()
                .contains("has moved or copied")
        );
        rules[0].stop = true;
        let script = write(
            &rules,
            None,
            "fileinto copy imap4flags vacation date relational",
        );
        assert!(
            script
                .outcomes
                .iter()
                .all(|o| o.on_server && o.note.is_none())
        );
        let (_, script) = script.text.split_once("# rule").unwrap();
        let expected = r##":[Bank ]]
if header :contains "From" "@bank.example" {
    addflag "\\Seen";
    fileinto "Bills"; stop;
    stop;
}

# rule:[Bank ]]
if size :over 1000000 {
    fileinto :copy "Big é";
    stop;
}

# rule:[Bank ]]
if true {
    fileinto "Trash"; stop;
}
"##;
        assert_eq!(script.replace("\r\n", "\n"), expected);
    }

    #[test]
    fn lines_belong_to_filters() {
        let then = Some(Then {
            name: "other",
            only_answers: false,
        });
        let script = write(&rules(), then, EVERYTHING);
        for (n, line) in script.text.lines().enumerate() {
            let place = script.place(n + 1);
            let expected = match line {
                _ if line.contains("bank.example") || line.contains("Bills") => Place::Rule(0),
                _ if line.contains("size :over") || line.contains("Big") => Place::Rule(1),
                _ if line.contains("\"Trash\"") => Place::Rule(2),
                _ if line.contains("vacation :days") || line.contains("${dollar}") => {
                    Place::Vacation
                }
                _ if line.starts_with("include") => Place::Then,
                _ if line.starts_with("require") || line.contains("have decided") => Place::Other,
                _ => continue,
            };
            assert_eq!(place, expected, "{line}");
        }
        assert_eq!(script.place(0), Place::Other);
        assert_eq!(script.place(usize::MAX), Place::Then);
    }

    /// Nothing may turn into a filter for everything.
    #[test]
    fn nothing_matches_everything_by_mistake() {
        let nothing = [
            "",
            " ",
            "\r\n",
            "\u{301}",
            " \u{301}\u{308} ",
            "\0",
            "\u{ad}\u{301}",
        ];
        let header = |text| Condition::header(&["Subject", "From"], text);
        for extensions in [EVERYTHING, "variables fileinto body mime envelope", ""] {
            for text in nothing {
                let (own, words) = (|| text.to_owned(), Text::Words(text.into()));
                let mut conditions = vec![
                    header(words.clone()),
                    Condition::Body(words),
                    Condition::anywhere(text),
                ];
                // This is a sign, which can be part of a text.
                if !text.contains('\u{ad}') {
                    conditions.extend([
                        header(Text::Part(own())),
                        header(Text::Is(own())),
                        Condition::Filename(own()),
                        Condition::DeliveredTo(own()),
                        Condition::List(own()),
                        Condition::Body(Text::Part(own())),
                    ]);
                }
                for condition in conditions {
                    let rules = [rule(condition, vec![Action::Keep], false)];
                    let outcome = assess(&rules, &caps(extensions)).remove(0);
                    assert!(!outcome.on_server, "{text:?}: {:?}", rules[0].condition);
                }
            }
        }
    }

    #[test]
    fn rules_that_stay_here_say_why() {
        let subject = || Condition::subject("x");
        let nested = |depth| {
            (0..depth).fold(Condition::Larger(1), |c, _| {
                Condition::All(vec![c, Condition::Smaller(9)])
            })
        };
        let fields = |field: &str| Condition::header(&[field], Text::Part("1".into()));
        for (extensions, condition, action, note) in [
            (
                EVERYTHING,
                Condition::OnlyHere("which messages are important".into()),
                Action::Keep,
                "The server does not know which messages are important",
            ),
            (
                EVERYTHING,
                subject(),
                Action::OnlyHere("choose a tab".into()),
                "The server cannot choose a tab",
            ),
            (
                "variables",
                subject(),
                Action::Keep,
                "can only look for parts of words",
            ),
            (
                "variables",
                Condition::from("é"),
                Action::Keep,
                "cannot compare letters with accents",
            ),
            (
                "variables",
                Condition::Body(Text::Part("1".into())),
                Action::Keep,
                "cannot look into the text",
            ),
            (
                "variables",
                Condition::HasAttachment,
                Action::Keep,
                "cannot look at attachments",
            ),
            (
                "variables",
                Condition::Larger(1),
                Action::File("a".into()),
                "cannot move messages",
            ),
            (
                "variables",
                Condition::Larger(1),
                Action::Copy("a".into()),
                "cannot make copies",
            ),
            (
                "variables",
                Condition::Larger(1),
                Action::star(),
                "cannot mark messages",
            ),
            (
                EVERYTHING,
                Condition::Larger(1),
                Action::Flag("two words".into()),
                "cannot store",
            ),
            (
                EVERYTHING,
                Condition::Larger(1),
                Action::Redirect("a@b, c@d".into()),
                "no address",
            ),
            (
                EVERYTHING,
                Condition::Larger(1),
                Action::File("a\u{1}".into()),
                "The name of the folder",
            ),
            (
                EVERYTHING,
                Condition::subject("🎉"),
                Action::Keep,
                "pictures and rare signs",
            ),
            (
                EVERYTHING,
                Condition::subject(&"ab ".repeat(2000)),
                Action::Keep,
                "too long",
            ),
            (EVERYTHING, fields("X Y"), Action::Keep, "cannot exist"),
            (EVERYTHING, fields("X:"), Action::Keep, "cannot exist"),
            (EVERYTHING, fields(""), Action::Keep, "cannot exist"),
            (
                EVERYTHING,
                Condition::header(&[], Text::Part("1".into())),
                Action::Keep,
                "cannot exist",
            ),
            (EVERYTHING, nested(12), Action::Keep, "too complicated"),
        ] {
            let outcome = assess(
                &[rule(condition.clone(), vec![action], false)],
                &caps(extensions),
            );
            let found = outcome[0].note.as_deref().unwrap_or_default();
            assert!(
                !outcome[0].on_server && found.contains(note),
                "{condition:?}: {found}"
            );
        }
        let outcome = assess(
            &[rule(nested(9), vec![Action::Keep], false)],
            &caps(EVERYTHING),
        );
        assert!(outcome[0].on_server);
    }

    #[test]
    fn a_rule_that_stays_here_leaves_no_traces() {
        let odd = rule(
            Condition::header(&["Subject"], Text::Part("a b".into())),
            vec![
                Action::Trash("T".into()),
                Action::Redirect("a@b".into()),
                Action::OnlyHere("x".into()),
            ],
            false,
        );
        let script = write(&[odd], None, EVERYTHING);
        assert!(!script.outcomes[0].on_server);
        for trace in ["regex", "fileinto", "copy", "folder", "a@b"] {
            // The reply contains that word.
            let text = script.text.replace("{folder}", "");
            assert!(!text.contains(trace), "{text}");
        }
    }

    #[test]
    fn forwarding_has_limits() {
        let to = |address: &str| {
            let forward = Action::Redirect(address.into());
            rule(Condition::Larger(1), vec![forward], false)
        };
        let rules = [
            to("a@b.org"),
            to("A@B.org"),
            to("c@d.org"),
            to("a@b.org"),
            to("e@f.org"),
        ];
        for (most, expected) in [
            (None, [true; 5]),
            (Some(0), [false; 5]),
            (Some(1), [true, true, false, true, false]),
            (Some(2), [true, true, true, true, false]),
        ] {
            let caps = Capabilities {
                max_redirects: most,
                ..caps(EVERYTHING)
            };
            let there: Vec<bool> = assess(&rules, &caps).iter().map(|o| o.on_server).collect();
            assert_eq!(there, expected, "{most:?}");
        }
    }

    #[test]
    fn a_reply_that_is_not_possible() {
        let reply = |vacation: Vacation, extensions: &str| {
            let wishes = Wishes {
                rules: &[],
                vacation: &vacation,
                addresses: &[],
                then: None,
            };
            let outcome = generate(&wishes, &BTreeSet::new(), &caps(extensions));
            outcome.map(|script| script.is_needed()).map_err(|e| e.kind)
        };
        use pr_types::ErrorKind::{Invalid, Unsupported};
        let on = || Vacation {
            enabled: true,
            ..Vacation::default()
        };
        assert_eq!(reply(Vacation::default(), ""), Ok(false));
        assert_eq!(reply(on(), ""), Err(Unsupported));
        assert_eq!(reply(on(), "vacation"), Ok(true));
        let dates = |from, until| Vacation {
            from,
            until,
            ..on()
        };
        assert_eq!(
            reply(dates(Some(1), None), "vacation date"),
            Err(Unsupported)
        );
        assert_eq!(reply(dates(None, Some(1)), EVERYTHING), Ok(true));
        assert_eq!(reply(dates(Some(1), Some(1)), EVERYTHING), Err(Invalid));
        let contacts = Vacation {
            contacts_only: true,
            ..on()
        };
        assert_eq!(reply(contacts, EVERYTHING), Err(Unsupported));
    }
}
