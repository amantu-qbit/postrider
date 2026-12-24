//! What somebody could find out who watches the program from outside.

use super::desk::{Desk, binary, in_path};
use memchr::memmem::Finder;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{BufRead as _, BufReader};
use std::os::unix::fs::{FileExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

/// Takes down whom the program and everything it starts talk to.
pub struct Contacts {
    /// To be started instead of the program.
    pub program: PathBuf,
    trace: PathBuf,
    /// Has the address at which the driver of the tests waits for the webview.
    driver: PathBuf,
}

impl Contacts {
    /// `None`, with a note, if this computer has nothing to watch with.
    pub fn of(desk: &Desk) -> Option<Self> {
        if !in_path("strace") {
            eprintln!("skipped: strace is not installed");
            return None;
        }
        let [program, trace, driver] =
            ["watched", "trace", "driver"].map(|name| desk.dir.join(name));
        // With -D it is the program that keeps the number of the process, and not the one who watches.
        let script = format!(
            "#!/bin/sh\nprintf %s \"$WEBKIT_INSPECTOR_SERVER\" > '{}'\nexec strace -D -f -q -s 0 -e trace=connect,sendto,sendmsg,sendmmsg -o '{}' '{}' \"$@\"\n",
            driver.display(),
            trace.display(),
            binary().display()
        );
        fs::write(&program, script).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        Some(Self {
            program,
            trace,
            driver,
        })
    }

    /// Addresses on a network, such as `127.0.0.1:993`, without that of the driver. Sockets that are files are no
    /// contact.
    pub fn addresses(&self) -> BTreeSet<String> {
        let driver = fs::read_to_string(&self.driver).unwrap();
        let lines = BufReader::new(File::open(&self.trace).unwrap()).lines();
        lines
            .filter_map(|l| address(&l.unwrap()))
            .filter(|a| *a != driver)
            .collect()
    }
}

/// From `connect(9, {sa_family=AF_INET, sin_port=htons(993), sin_addr=inet_addr("127.0.0.1")}, 16) = 0`.
fn address(line: &str) -> Option<String> {
    let between = |from: &str, to: &str| {
        let rest = line.split_once(from)?.1;
        Some(rest.split_once(to)?.0)
    };
    let port = between("_port=htons(", ")")?;
    let host = between("inet_addr(\"", "\"").or_else(|| between("inet_pton(AF_INET6, \"", "\""))?;
    Some(format!("{host}:{port}"))
}

/// Text looks like this in memory and in files.
fn forms(word: &str) -> [Vec<u8>; 2] {
    [
        word.as_bytes().to_vec(),
        word.encode_utf16().flat_map(u16::to_le_bytes).collect(),
    ]
}

/// Hundreds of megabytes are looked through again and again, so this has to be quick in a debug build as well.
struct Words<'a>(Vec<(&'a str, [Finder<'static>; 2])>);

impl<'a> Words<'a> {
    fn new(words: &[&'a str]) -> Self {
        let finder = |word: &'a str| (word, forms(word).map(|f| Finder::new(&f).into_owned()));
        Self(words.iter().copied().map(finder).collect())
    }
    fn found_in(&self, content: &[u8]) -> impl Iterator<Item = &'a str> {
        self.0
            .iter()
            .filter(|(_, forms)| forms.iter().any(|f| f.find(content).is_some()))
            .map(|(word, _)| *word)
    }
}

/// Which of these words can be read in the memory of a process.
pub fn find_in_memory(pid: u32, words: &[&str]) -> BTreeSet<String> {
    /// Words are not longer than this.
    const OVERLAP: usize = 256;
    let mut found = BTreeSet::new();
    let words = Words::new(words);
    let of_process = |name: &str| format!("/proc/{pid}/{name}");
    let (Ok(maps), Ok(memory), Ok(pages)) = (
        fs::read_to_string(of_process("maps")),
        File::open(of_process("mem")),
        File::open(of_process("pagemap")),
    ) else {
        return found;
    };
    let mut piece = vec![0; 4 << 20];
    for line in maps.lines() {
        let mut parts = line.split_whitespace();
        let (Some(range), Some(rights)) = (parts.next(), parts.next()) else {
            continue;
        };
        // What cannot be written to is a copy of a file.
        if !rights.starts_with("rw") {
            continue;
        }
        let (from, to) = range.split_once('-').unwrap();
        let [from, to] = [from, to].map(|hex| u64::from_str_radix(hex, 16).unwrap());
        // Of memory that is shared the kernel only tells what this process has seen of it.
        let parts = if rights.ends_with('s') {
            vec![(from, to)]
        } else {
            in_use(&pages, from, to)
        };
        for (mut at, end) in parts {
            while at < end {
                let wanted = piece.len().min((end - at) as usize);
                let Ok(n @ 1..) = memory.read_at(&mut piece[..wanted], at) else {
                    break;
                };
                found.extend(words.found_in(&piece[..n]).map(str::to_owned));
                at += n
                    .saturating_sub(if n == wanted && at + (n as u64) < end {
                        OVERLAP
                    } else {
                        0
                    })
                    .max(1) as u64;
            }
        }
    }
    found
}

/// The parts of a range that are in memory or swapped out. A webview reserves 64 GB for itself, and has never
/// touched most of it.
fn in_use(pages: &File, from: u64, to: u64) -> Vec<(u64, u64)> {
    const PAGE: u64 = 4096;
    /// The kernel describes every page in a number of its own.
    const ENTRY: usize = 8;
    let nothing = [0; 8 << 10];
    let mut entries = nothing;
    let mut parts: Vec<(u64, u64)> = Vec::new();
    let mut at = from;
    while at < to {
        let wanted = entries.len().min((to - at).div_ceil(PAGE) as usize * ENTRY);
        let Ok(n @ ENTRY..) = pages.read_at(&mut entries[..wanted], at / PAGE * ENTRY as u64)
        else {
            break;
        };
        // To compare them all at once is quick in a debug build as well.
        if entries[..n] != nothing[..n] {
            for (entry, page) in entries[..n]
                .as_chunks::<ENTRY>()
                .0
                .iter()
                .zip((at..).step_by(PAGE as usize))
            {
                let [.., flags] = entry;
                if flags & 0b1100_0000 == 0 {
                    continue;
                }
                match parts.last_mut() {
                    Some((_, end)) if *end == page => *end += PAGE,
                    _ => parts.push((page, page + PAGE)),
                }
            }
        }
        at += (n / ENTRY) as u64 * PAGE;
    }
    parts
}

/// Which of these words can be read in the files below a folder, or in their names, and where.
pub fn find_in_files(dir: &Path, words: &[&str]) -> Vec<String> {
    let mut found = Vec::new();
    look_through(dir, &Words::new(words), &mut found);
    found
}

fn look_through(dir: &Path, words: &Words, found: &mut Vec<String>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            look_through(&path, words, found);
        }
        let content = if kind.is_file() {
            fs::read(&path).unwrap_or_default()
        } else {
            Vec::new()
        };
        let name = entry.file_name();
        let all: BTreeSet<_> = words
            .found_in(&content)
            .chain(words.found_in(name.as_encoded_bytes()))
            .collect();
        found.extend(
            all.into_iter()
                .map(|word| format!("{word} in {}", path.display())),
        );
    }
}
