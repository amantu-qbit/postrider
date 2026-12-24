//! Our reader and our table against the files of Thunderbird's database. They are not part of this
//! repository (MPL 2.0), so the tests want their directory in `POSTRIDER_ISPDB` and skip themselves
//! without it.

use super::{autoconfig, plan::Plan, xml};
use crate::{address::Address, providers};
use pr_types::{Incoming, TlsMode};
use std::{collections::BTreeMap, fs};

struct File {
    name: String,
    domains: Vec<String>,
    /// No server for receiving is encrypted.
    unencrypted: bool,
    plan: Option<Plan>,
}

fn files() -> Option<Vec<File>> {
    let Ok(directory) = std::env::var("POSTRIDER_ISPDB") else {
        eprintln!("skipped: POSTRIDER_ISPDB does not name a directory with Thunderbird's database");
        return None;
    };
    let mut all = Vec::new();
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "xml") {
            continue;
        }
        let file = fs::read(&path).unwrap();
        let root = xml::parse(&file).unwrap_or_else(|| panic!("{path:?} cannot be parsed"));
        let provider = root.all("emailProvider").next().unwrap();
        let domains: Vec<_> = provider.all("domain").map(|d| d.text.clone()).collect();
        // Any domain will do for those files that are only for servers.
        let domain = domains
            .iter()
            .find(|d| !d.contains('%'))
            .map_or("example.com", String::as_str);
        let who = Address::parse(&format!("jo@{domain}")).unwrap();
        all.push(File {
            name: path.file_name().unwrap().to_string_lossy().into_owned(),
            unencrypted: provider
                .all("incomingServer")
                .all(|s| s.text_of("socketType") == Some("plain")),
            plan: autoconfig::read(&file, &who),
            domains,
        });
    }
    all.sort_by(|a, b| a.name.cmp(&b.name));
    Some(all)
}

#[test]
fn every_file_of_the_database_gives_sensible_settings() {
    let Some(files) = files() else { return };
    assert!(files.len() > 100, "only {} files", files.len());
    let (mut without, mut unusual) = (Vec::new(), Vec::new());
    for File {
        name: file,
        domains,
        unencrypted,
        plan,
    } in &files
    {
        assert!(!domains.is_empty(), "{file}");
        let Some(plan) = plan else {
            assert!(
                unencrypted,
                "{file} has encrypted servers that were not understood"
            );
            without.push(file.as_str());
            continue;
        };
        if plan.smtp.is_empty() {
            unusual.push(format!("{file}: no server for sending"));
        }
        let mut usual = |servers: &[super::Named], implicit: &[u16], start: &[u16]| {
            for s in servers {
                let ports = if s.tls == TlsMode::Implicit {
                    implicit
                } else {
                    start
                };
                assert!(s.tls != TlsMode::None, "{file}: {s:?}");
                if !ports.contains(&s.port) {
                    unusual.push(format!("{file}: port {} at {}", s.port, s.host));
                }
                assert!(s.host.contains('.'), "{file}: {s:?}");
                let user = s.username.as_deref().unwrap_or("jo@x");
                assert!(user.contains("jo") && !user.contains('%'), "{file}: {s:?}");
            }
        };
        usual(&plan.imap, &[993], &[143]);
        usual(&plan.pop3, &[995], &[110]);
        usual(&plan.smtp, &[465], &[587, 25]);
    }
    println!(
        "{} files, {} of them only with unencrypted servers: {without:?}",
        files.len(),
        without.len()
    );
    println!("{unusual:#?}");
    // More would mean that the reader is wrong, and not a few files.
    assert!(unusual.len() < 10);
}

/// Both were written down independently, so a difference is a mistake in one of them or has a reason.
#[test]
fn the_table_agrees_with_the_database() {
    let Some(files) = files() else { return };
    let mut differ = BTreeMap::new();
    let mut compared = 0;
    for File {
        name: file,
        domains,
        plan,
        ..
    } in files
    {
        let Some(plan) = plan else { continue };
        for domain in domains {
            let Some(provider) = providers::by_domain(&domain) else {
                continue;
            };
            let who = Address::parse(&format!("jo@{domain}")).unwrap();
            let ours = provider.candidates(&who, false, &[]);
            let hosts = ours.iter().filter_map(|c| match &c.config.incoming {
                Incoming::Imap { server } => Some(&server.host),
                _ => None,
            });
            let theirs: Vec<_> = plan.imap.iter().map(|s| &s.host).collect();
            compared += 1;
            let hosts: Vec<_> = hosts.collect();
            if !theirs.is_empty() && !hosts.iter().any(|h| theirs.contains(h)) {
                differ
                    .entry(provider.name())
                    .or_insert(format!("{file}: {hosts:?}, not {theirs:?}"));
            }
        }
    }
    for (provider, difference) in &differ {
        println!("{provider}: {difference}");
    }
    println!("{compared} domains compared");
    assert!(compared > 300 && differ.is_empty());
}
