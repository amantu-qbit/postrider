//! Checks requests against Microsoft's own schema, if it is here and `xmllint` as well. `EWS_XSD`
//! names a directory with `messages.xsd` and `types.xsd`, which every Exchange server gives out
//! next to its address. This is what shows that our mock has not misunderstood the documents in the
//! same way as the client.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

const NAMESPACES: &str = " xmlns:m=\"http://schemas.microsoft.com/exchange/services/2006/messages\" \
    xmlns:t=\"http://schemas.microsoft.com/exchange/services/2006/types\"";

/// What the schema is about, without the envelope.
fn payload(request: &str) -> String {
    let (_, body) = request.split_once("<soap:Body>").unwrap();
    let (body, _) = body.rsplit_once("</soap:Body>").unwrap();
    let end = body.find([' ', '>', '/']).unwrap();
    format!("{}{NAMESPACES}{}", &body[..end], &body[end..])
}

/// Exchange's own files mention the attribute `xml:lang` but not where it comes from.
const LANG: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="http://www.w3.org/XML/1998/namespace">
<xs:attribute name="lang" type="xs:language"/></xs:schema>"#;

/// Copies the schema and makes `xmllint` accept it.
fn prepare(from: &Path, to: &Path) {
    let read = |name: &str| std::fs::read_to_string(from.join(name)).unwrap();
    let bare = "<xs:import namespace=\"http://www.w3.org/XML/1998/namespace\"";
    let types = read("types.xsd").replacen(bare, &format!("{bare} schemaLocation=\"xml.xsd\""), 1);
    // Its definition is ambiguous, which Microsoft's own parser lets pass. It is about time zones,
    // and no request of ours has one.
    let ambiguous = "<xs:complexType name=\"ArrayOfTransitionsType\">";
    let (before, after) = types.split_once(ambiguous).unwrap();
    let (_, after) = after.split_once("</xs:complexType>").unwrap();
    let types = format!("{before}{ambiguous}</xs:complexType>{after}");
    std::fs::write(to.join("types.xsd"), types).unwrap();
    std::fs::write(to.join("messages.xsd"), read("messages.xsd")).unwrap();
    std::fs::write(to.join("xml.xsd"), LANG).unwrap();
}

pub fn validate(requests: &[String]) {
    let schema = PathBuf::from(std::env::var("EWS_XSD").unwrap_or_default());
    let known = Command::new("xmllint").arg("--version").output().is_ok();
    if !schema.join("messages.xsd").exists() || !known {
        eprintln!(
            "not checked against the schema of Exchange (EWS_XSD={})",
            schema.display()
        );
        return;
    }
    // One of each kind and length is enough: the others differ in nothing but ids.
    let mut distinct = BTreeMap::new();
    for request in requests {
        let payload = payload(request);
        let kind = payload.split([' ', '>']).next().unwrap().to_owned();
        distinct.insert((kind, payload.len()), payload);
    }
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let name = format!(
        "ews-xsd-{}-{}",
        std::process::id(),
        COUNT.fetch_add(1, Ordering::Relaxed)
    );
    let directory = std::env::temp_dir().join(name);
    std::fs::create_dir(&directory).unwrap();
    prepare(&schema, &directory);
    let files: Vec<PathBuf> = distinct
        .values()
        .take(400)
        .enumerate()
        .map(|(n, payload)| {
            let file = directory.join(format!("{n}.xml"));
            std::fs::write(&file, payload).unwrap();
            file
        })
        .collect();
    let verdict = Command::new("xmllint")
        .args(["--huge", "--noout", "--schema"])
        .arg(directory.join("messages.xsd"))
        .args(&files)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&verdict.stderr).into_owned();
    let bad: Vec<&str> = text
        .lines()
        .filter(|line| !line.ends_with(" validates"))
        .take(20)
        .collect();
    let valid = text
        .lines()
        .filter(|line| line.ends_with(" validates"))
        .count();
    if verdict.status.success() && valid == files.len() {
        std::fs::remove_dir_all(directory).unwrap();
        return;
    }
    panic!(
        "{valid} of {} requests are valid, see {}: {bad:#?}",
        files.len(),
        directory.display()
    );
}
