//! What processes there are and what they use, from `/proc`.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// Sum over some processes.
#[derive(Debug, Default, Clone)]
pub struct Usage {
    /// Memory in MB, where what is shared counts for each process in part.
    pub pss: f64,
    /// The part of it that is no copy of a file, which the system cannot take back.
    pub own: f64,
    /// Seconds of work.
    pub cpu: f64,
    /// How often each thread went to sleep, which is how often it woke up.
    wakeups: HashMap<String, u64>,
}

impl Usage {
    /// How often one of the threads has woken up since then.
    pub fn wakeups_since(&self, before: &Self) -> u64 {
        let old = |thread| before.wakeups.get(thread).copied().unwrap_or(0);
        self.wakeups.iter().map(|(thread, n)| n - old(thread)).sum()
    }
}

/// The one below `pid` that shows the page, if there is one.
pub fn page_of(pid: u32) -> Option<u32> {
    processes_below(pid)
        .into_iter()
        .find(|p| p.1.starts_with("WebKitWebProc"))
        .map(|p| p.0)
}

/// `pid` and everything it has started, directly or not, with their names.
pub fn processes_below(pid: u32) -> Vec<(u32, String)> {
    let all: Vec<(u32, u32, String)> = fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
        .filter_map(|pid: u32| {
            let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            let (name, rest) = stat.split_once('(')?.1.rsplit_once(") ")?;
            let mut rest = rest.split(' ');
            // Zombies have ended and use nothing.
            (rest.next()? != "Z").then_some(())?;
            Some((pid, rest.next()?.parse().ok()?, name.to_owned()))
        })
        .collect();
    let mut found: Vec<(u32, String)> = all
        .iter()
        .filter(|p| p.0 == pid)
        .map(|p| (p.0, p.2.clone()))
        .collect();
    let mut i = 0;
    while let Some(&(parent, _)) = found.get(i) {
        found.extend(
            all.iter()
                .filter(|p| p.1 == parent)
                .map(|p| (p.0, p.2.clone())),
        );
        i += 1;
    }
    found
}

/// When a process began, in seconds since 1970.
pub fn started(pid: u32) -> Option<f64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_boot: f64 = stat.rsplit_once(") ")?.1.split(' ').nth(19)?.parse().ok()?;
    let uptime = fs::read_to_string("/proc/uptime").ok()?;
    let uptime: f64 = uptime.split(' ').next()?.parse().ok()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some(now.as_secs_f64() - uptime + after_boot / 100.0)
}

pub fn usage(pids: impl IntoIterator<Item = u32>) -> Usage {
    pids.into_iter().fold(Usage::default(), |mut sum, pid| {
        let one = of(pid);
        sum.pss += one.pss;
        sum.own += one.own;
        sum.cpu += one.cpu;
        sum.wakeups.extend(one.wakeups);
        sum
    })
}

fn of(pid: u32) -> Usage {
    let proc = Path::new("/proc").join(pid.to_string());
    let read = |name: &str| fs::read_to_string(proc.join(name)).unwrap_or_default();
    let number = |text: &str, key: &str| -> f64 {
        let line = text.lines().find_map(|l| l.strip_prefix(key));
        line.and_then(|l| l.split_whitespace().next())
            .and_then(|n| n.parse().ok())
            .unwrap_or(0.0)
    };
    let stat = read("stat");
    let fields: Vec<&str> = stat
        .rsplit_once(") ")
        .map(|(_, rest)| rest.split(' ').collect())
        .unwrap_or_default();
    let ticks: f64 = [11, 12]
        .iter()
        .filter_map(|i| fields.get(*i)?.parse::<f64>().ok())
        .sum();
    let tasks = fs::read_dir(proc.join("task"))
        .into_iter()
        .flatten()
        .flatten();
    let wakeups = tasks.map(|t| {
        let status = fs::read_to_string(t.path().join("status")).unwrap_or_default();
        let count = number(&status, "voluntary_ctxt_switches:") as u64;
        (t.file_name().to_string_lossy().into_owned(), count)
    });
    let memory = read("smaps_rollup");
    Usage {
        pss: number(&memory, "Pss:") / 1024.0,
        own: (number(&memory, "Pss_Anon:") + number(&memory, "Pss_Shmem:")) / 1024.0,
        cpu: ticks / 100.0,
        wakeups: wakeups.collect(),
    }
}
