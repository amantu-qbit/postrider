//! Attachments. Small, made up, and valid: other programs open them.

use super::mime::{Part, Transfer, encoded_words};
use super::rng::Rng;
use super::template::{Story, money};
use crate::time::Civil;
use std::fmt::Write as _;

/// A file as it goes into a message.
pub(super) struct File {
    pub name: String,
    pub media_type: &'static str,
    pub data: Vec<u8>,
}

/// How a file name is written into the header. All of these are in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NameStyle {
    /// RFC 2231, as it should be.
    Standard,
    /// RFC 2231 in pieces: `filename*0*=`.
    Pieces,
    /// An encoded word in quotes, which RFC 2047 forbids and everybody understands.
    EncodedWord,
    /// The bytes as they are.
    Raw,
}

impl File {
    pub fn part(&self, style: NameStyle, disposition: &str) -> Part {
        let quoted =
            |name: &str| format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""));
        let (in_type, in_disposition) = match style {
            _ if self.name.is_ascii() => (
                format!("name={}", quoted(&self.name)),
                format!("filename={}", quoted(&self.name)),
            ),
            NameStyle::Standard => {
                let value = percent(&self.name);
                (
                    format!("name*=UTF-8''{value}"),
                    format!("filename*=UTF-8''{value}"),
                )
            }
            NameStyle::Pieces => {
                let pieces = |key: &str| {
                    let mut out = String::new();
                    let value = percent(&self.name);
                    for (i, piece) in in_pieces(&value, 40).into_iter().enumerate() {
                        let charset = if i == 0 { "UTF-8''" } else { "" };
                        let _ = write!(
                            out,
                            "{}{key}*{i}*={charset}{piece}",
                            if i == 0 { "" } else { ";\r\n " }
                        );
                    }
                    out
                };
                (pieces("name"), pieces("filename"))
            }
            NameStyle::EncodedWord => {
                let words = encoded_words(&self.name, "UTF-8", true);
                (format!("name=\"{words}\""), format!("filename=\"{words}\""))
            }
            NameStyle::Raw => (
                format!("name=\"{}\"", self.name),
                format!("filename=\"{}\"", self.name),
            ),
        };
        let text = self.media_type.starts_with("text/") || self.media_type.starts_with("message/");
        let transfer = match self.media_type {
            // RFC 2046 does not allow encoding this one.
            "message/rfc822" => Transfer::Plain,
            _ if text
                && self.data.is_ascii()
                && self
                    .data
                    .split_inclusive(|&b| b == b'\n')
                    .all(|l| l.len() < 900 && l.ends_with(b"\r\n")) =>
            {
                Transfer::Plain
            }
            _ => Transfer::Base64,
        };
        Part::new(
            &format!("{};\r\n {in_type}", self.media_type),
            &self.data,
            transfer,
        )
        .with(
            "Content-Disposition",
            &format!("{disposition};\r\n {in_disposition}"),
        )
    }
}

fn percent(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~!#$&+^`|".contains(&b) {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Cuts between characters, never inside a `%xx`.
fn in_pieces(value: &str, length: usize) -> Vec<&str> {
    let (mut pieces, mut rest) = (Vec::new(), value);
    while rest.len() > length {
        let cut = (length - 2..=length)
            .rev()
            .find(|&i| !rest[..i].ends_with('%') && !rest[..i - 1].ends_with('%'));
        let (piece, tail) = rest.split_at(cut.unwrap_or(length));
        pieces.push(piece);
        rest = tail;
    }
    pieces.push(rest);
    pieces
}

/// A file of the given kind, with a name and content that fit the story.
pub(super) fn make(kind: &str, story: &Story, rng: &mut Rng, date: i64, limit: usize) -> File {
    let slug = |text: &str| text.replace([' ', '/', ':', ','], "_").replace("__", "_");
    let project = story.get("project");
    match kind {
        "pdf" => {
            let title = story.tell(
                "[project]: {draft|proposal|overview|notes for [month]}",
                rng,
            );
            let mut lines = vec![title.clone(), String::new()];
            for _ in 0..rng.between(8, 60) {
                lines.push(story.tell(SENTENCES, rng));
            }
            File {
                name: format!("{}.pdf", slug(&title)),
                media_type: "application/pdf",
                data: pdf(&lines),
            }
        }
        "invoice" => {
            let number = rng.between(2000, 9999);
            let mut total = 0.0;
            let mut lines = vec![
                story.get("company"),
                format!("Invoice {number}"),
                String::new(),
                format!("Date: {}", iso_date(date)),
                String::new(),
            ];
            for item in [
                "Consulting",
                "Travel",
                "[part] module",
                "Training in [city]",
            ] {
                let amount = rng.skewed(300.0, 0.8);
                total += amount;
                lines.push(format!(
                    "{:<40}{:>14}",
                    story.tell(item, rng),
                    ascii_money(amount)
                ));
            }
            lines.extend([
                String::new(),
                format!("{:<40}{:>14}", "Total", ascii_money(total)),
                String::new(),
                "Payable within 30 days.".into(),
            ]);
            File {
                name: format!("Invoice-{number}.pdf"),
                media_type: "application/pdf",
                data: pdf(&lines),
            }
        }
        "docx" => {
            let mut paragraphs = vec![format!("{project}: proposal")];
            for _ in 0..rng.between(4, 30) {
                paragraphs.push(
                    (0..3)
                        .map(|_| story.tell(SENTENCES, rng))
                        .collect::<Vec<_>>()
                        .join(" "),
                );
            }
            File {
                name: format!("{} v{}.docx", project, rng.between(1, 9)),
                media_type: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                data: docx(&paragraphs),
            }
        }
        "xlsx" => File {
            name: format!("{project} {}.xlsx", story.get("month")),
            media_type: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            data: xlsx(&table(rng)),
        },
        "csv" => {
            let rows = table(rng);
            let data = rows
                .iter()
                .map(|r| r.join(",") + "\r\n")
                .collect::<String>()
                .into_bytes();
            File {
                name: format!("{}.csv", slug(&story.tell("[month]_numbers", rng))),
                media_type: "text/csv",
                data,
            }
        }
        "photo" => {
            let c = Civil::new(date - rng.between(3600, 90_000), 60);
            let name = format!(
                "IMG_{:04}{:02}{:02}_{:02}{:02}{:02}.jpg",
                c.year, c.month, c.day, c.hour, c.minute, c.second
            );
            // Usually shrunk by the phone, sometimes straight from the camera.
            let (width, grain) = match rng.below(20) {
                0 => (3200, 24),
                1..6 => (1600, 16),
                _ => (800, 10),
            };
            let mut width = width;
            // About 1.5 bytes per block for the picture and 0.4 for each grain, times 64 pixels.
            while width > 160 && width * width * 3 / 4 / 64 * (3 + grain * 2 / 5) > limit {
                width /= 2;
            }
            File {
                name,
                media_type: "image/jpeg",
                data: jpeg(rng, width, width * 3 / 4, grain),
            }
        }
        "zip" => {
            let files: Vec<(String, Vec<u8>)> = (1..=rng.between(2, 5))
                .map(|i| {
                    let lines = rng.between(5, 200);
                    (
                        format!("{}/part-{i}.txt", slug(&project)),
                        (0..lines)
                            .map(|_| story.tell(SENTENCES, rng) + "\n")
                            .collect::<String>()
                            .into_bytes(),
                    )
                })
                .collect();
            File {
                name: format!("{}.zip", slug(&project)),
                media_type: "application/zip",
                data: zip(&files),
            }
        }
        "vcf" => {
            let person = super::people::Person::contact(rng.next(), 1);
            let data = format!(
                "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:{}\r\nEMAIL;TYPE=work:{}\r\nTEL;TYPE=cell:+1 555 01{}\r\nEND:VCARD\r\n",
                person.first,
                person.address,
                rng.digits(2)
            );
            File {
                name: format!("{}.vcf", person.first),
                media_type: "text/vcard",
                data: data.into_bytes(),
            }
        }
        "txt" => {
            let lines = rng.between(20, 400);
            let data: String = (0..lines)
                .map(|i| {
                    format!(
                        "{} {}\n",
                        iso_date(date - 60 * i),
                        story.tell(SENTENCES, rng)
                    )
                })
                .collect();
            File {
                name: "notes.txt".into(),
                media_type: "text/plain",
                data: data.into_bytes(),
            }
        }
        // Compressed or encrypted data of a kind nobody knows.
        _ => {
            let size = (rng.skewed(60_000.0, 1.3) as usize).min(limit);
            File {
                name: format!("backup-{}.bin", rng.digits(4)),
                media_type: "application/octet-stream",
                data: rng.bytes(size),
            }
        }
    }
}

const SENTENCES: &str = "{The [part] module is ready for {a first test|review|the customers}.|\
    [someone] takes care of the [part] part until [month].|The costs are estimated at [amount].|\
    We start on [weekday] at [time] in [city].|All open questions are listed on page [2-9].|\
    [company] delivers the parts, and we put them together.|Nothing changes for existing customers.|\
    The [part2] module follows in [month2].|If the plan slips, [part] goes first and [part2] later.}";

fn table(rng: &mut Rng) -> Vec<Vec<String>> {
    let story = Story::new(rng);
    let mut rows = vec![vec![
        "Order".into(),
        "City".into(),
        "Product".into(),
        "Quantity".into(),
        "Price".into(),
    ]];
    for i in 0..rng.between(10, 300) {
        rows.push(vec![
            (10_000 + i).to_string(),
            super::words::list("city").map_or_else(String::new, |l| (*rng.pick(l)).to_owned()),
            story.tell("{Kettle|Lamp|Blanket|Knife|Backpack|Notebook}", rng),
            rng.between(1, 12).to_string(),
            format!("{}.{:02}", rng.between(3, 180), rng.between(0, 99)),
        ]);
    }
    rows
}

fn iso_date(date: i64) -> String {
    let c = Civil::new(date, 0);
    format!("{}-{:02}-{:02}", c.year, c.month, c.day)
}

/// The fonts of a simple PDF have no euro sign at the place where Unicode has it.
fn ascii_money(value: f64) -> String {
    money(value).replace(['€', '£'], "$")
}

/// A PDF with one column of text in Helvetica.
pub(super) fn pdf(lines: &[String]) -> Vec<u8> {
    let pages: Vec<&[String]> = lines.chunks(54).collect();
    let mut objects: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        format!(
            "<< /Type /Pages /Count {} /Kids [{}] >>",
            pages.len(),
            (0..pages.len())
                .map(|i| format!("{} 0 R", 4 + 2 * i))
                .collect::<Vec<_>>()
                .join(" ")
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
    ];
    for (i, page) in pages.iter().enumerate() {
        let mut text = String::from("BT /F1 10 Tf 13 TL 60 780 Td\n");
        for line in *page {
            let safe: String = line
                .chars()
                .map(|c| if c.is_ascii() { c } else { '?' })
                .collect();
            let _ = writeln!(
                text,
                "({}) Tj T*",
                safe.replace('\\', "\\\\")
                    .replace('(', "\\(")
                    .replace(')', "\\)")
            );
        }
        text.push_str("ET");
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
            5 + 2 * i
        ));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{text}\nendstream",
            text.len()
        ));
    }
    let mut out = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let start = out.len();
    let mut end = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for offset in offsets {
        let _ = writeln!(end, "{offset:010} 00000 n ");
    }
    let _ = write!(
        end,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n",
        objects.len() + 1
    );
    out.extend_from_slice(end.as_bytes());
    out
}

fn crc32(data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut n = 0;
        while n < 256 {
            let mut c = n as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 == 1 {
                    0xedb8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
                k += 1;
            }
            table[n] = c;
            n += 1;
        }
        table
    };
    !data.iter().fold(!0, |crc: u32, &b| {
        TABLE[usize::from(crc as u8 ^ b)] ^ (crc >> 8)
    })
}

/// A ZIP archive without compression.
pub(super) fn zip(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let (mut out, mut directory) = (Vec::new(), Vec::new());
    for (name, data) in files {
        // Version 2.0, UTF-8 names, stored, a fixed date (2024-01-01 12:00), then checksum and sizes.
        let mut common = vec![20, 0, 0, 8, 0, 0, 0, 0x60, 0x21, 0x58];
        common.extend_from_slice(&crc32(data).to_le_bytes());
        common.extend_from_slice(&(data.len() as u32).to_le_bytes());
        common.extend_from_slice(&(data.len() as u32).to_le_bytes());
        common.extend_from_slice(&(name.len() as u16).to_le_bytes());
        common.extend_from_slice(&[0, 0]);

        directory.extend_from_slice(b"PK\x01\x02\x14\x00");
        directory.extend_from_slice(&common);
        directory.extend_from_slice(&[0; 10]);
        directory.extend_from_slice(&(out.len() as u32).to_le_bytes());
        directory.extend_from_slice(name.as_bytes());

        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&common);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
    }
    let start = out.len() as u32;
    let count = (files.len() as u16).to_le_bytes();
    out.extend_from_slice(&directory);
    out.extend_from_slice(b"PK\x05\x06\0\0\0\0");
    out.extend_from_slice(&count);
    out.extend_from_slice(&count);
    out.extend_from_slice(&(directory.len() as u32).to_le_bytes());
    out.extend_from_slice(&start.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    out
}

const XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";

fn office(main: &str, content_type: &str, more: Vec<(String, Vec<u8>)>) -> Vec<u8> {
    let types = format!(
        "{XML}<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/>{content_type}</Types>"
    );
    let rels = format!(
        "{XML}<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"{main}\"/></Relationships>"
    );
    let mut files = vec![
        ("[Content_Types].xml".to_owned(), types.into_bytes()),
        ("_rels/.rels".to_owned(), rels.into_bytes()),
    ];
    files.extend(more);
    zip(&files)
}

fn docx(paragraphs: &[String]) -> Vec<u8> {
    let mut body = String::new();
    for p in paragraphs {
        let _ = write!(
            body,
            "<w:p><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
            super::mime::escape(p)
        );
    }
    let document = format!(
        "{XML}<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body>{body}</w:body></w:document>"
    );
    office(
        "word/document.xml",
        "<Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>",
        vec![("word/document.xml".to_owned(), document.into_bytes())],
    )
}

fn xlsx(rows: &[Vec<String>]) -> Vec<u8> {
    let mut data = String::new();
    for row in rows {
        data.push_str("<row>");
        for cell in row {
            if cell.parse::<f64>().is_ok() {
                let _ = write!(data, "<c><v>{cell}</v></c>");
            } else {
                let _ = write!(
                    data,
                    "<c t=\"inlineStr\"><is><t>{}</t></is></c>",
                    super::mime::escape(cell)
                );
            }
        }
        data.push_str("</row>");
    }
    const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    const RELS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let sheet =
        format!("{XML}<worksheet xmlns=\"{MAIN}\"><sheetData>{data}</sheetData></worksheet>");
    let book = format!(
        "{XML}<workbook xmlns=\"{MAIN}\" xmlns:r=\"{RELS}\"><sheets><sheet name=\"Orders\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>"
    );
    let rels = format!(
        "{XML}<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"{RELS}/worksheet\" Target=\"worksheets/sheet1.xml\"/></Relationships>"
    );
    office(
        "xl/workbook.xml",
        "<Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/><Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>",
        vec![
            ("xl/workbook.xml".to_owned(), book.into_bytes()),
            ("xl/_rels/workbook.xml.rels".to_owned(), rels.into_bytes()),
            ("xl/worksheets/sheet1.xml".to_owned(), sheet.into_bytes()),
        ],
    )
}

type Color = [u8; 3];

/// Sky, sun and hills, in colours that differ from picture to picture.
struct Scene {
    sky: Color,
    ground: [Color; 3],
    sun: (f64, f64, f64),
    /// Where the hills start, for every column.
    hills: Vec<[f64; 3]>,
}

/// Goes up and down between -1 and 1 like a sine, once from 0 to 1.
fn wave(x: f64) -> f64 {
    let t = x - x.floor();
    if t < 0.5 {
        16.0 * t * (0.5 - t)
    } else {
        -16.0 * (t - 0.5) * (1.0 - t)
    }
}

impl Scene {
    fn new(rng: &mut Rng, columns: usize) -> Self {
        let mut color = |low: i64, high: i64| [0; 3].map(|_| rng.between(low, high) as u8);
        let sky = color(120, 235);
        let ground = [color(60, 160), color(40, 130), color(20, 100)];
        let sun = (
            0.2 + 0.6 * rng.fraction(),
            0.1 + 0.3 * rng.fraction(),
            0.05 + 0.08 * rng.fraction(),
        );
        let shape = [0.5, 0.66, 0.82].map(|top| (top, rng.fraction(), 0.4 + 0.8 * rng.fraction()));
        let hills = (0..columns)
            .map(|x| {
                let x = x as f64 / columns as f64;
                shape.map(|(top, phase, frequency)| top + 0.07 * wave(x * frequency + phase))
            })
            .collect();
        Self {
            sky,
            ground,
            sun,
            hills,
        }
    }

    /// The colour in a column, `y` from the top with 1 at the bottom.
    fn at(&self, column: usize, y: f64) -> Color {
        if let Some(i) = self.hills[column].iter().rposition(|&top| y > top) {
            return self.ground[i];
        }
        let (sx, sy, r) = self.sun;
        let (dx, dy) = (
            column as f64 / self.hills.len() as f64 - sx,
            (y - sy) * 0.75,
        );
        if dx * dx + dy * dy < r * r {
            return [255, 244, 190];
        }
        self.sky
            .map(|c| (f64::from(c) + (255.0 - f64::from(c)) * y) as u8)
    }
}

/// A picture as a PNG with 24 bits per pixel.
pub(super) fn png(rng: &mut Rng, width: usize, height: usize) -> Vec<u8> {
    let scene = Scene::new(rng, width);
    let mut pixels = Vec::with_capacity((width * 3 + 1) * height);
    for y in 0..height {
        // No filter for this row.
        pixels.push(0);
        for x in 0..width {
            pixels.extend(scene.at(x, y as f64 / height as f64));
        }
    }
    let mut size = Vec::new();
    size.extend_from_slice(&(width as u32).to_be_bytes());
    size.extend_from_slice(&(height as u32).to_be_bytes());
    // 8 bits per channel, RGB, and the only existing compression, filter and order.
    size.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    for (name, data) in [
        (b"IHDR", size),
        (
            b"IDAT",
            miniz_oxide::deflate::compress_to_vec_zlib(&pixels, 3),
        ),
        (b"IEND", Vec::new()),
    ] {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(name);
        out.extend_from_slice(&data);
        let crc = crc32(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }
    out
}

/// A picture as a baseline JPEG. Every block of 8 by 8 pixels has one colour, plus `grain` random
/// coefficients that give the file a realistic size.
pub(super) fn jpeg(rng: &mut Rng, width: usize, height: usize, grain: usize) -> Vec<u8> {
    let (columns, rows) = (width.div_ceil(8), height.div_ceil(8));
    let scene = Scene::new(rng, columns);
    let mut out = b"\xff\xd8\xff\xe0\x00\x10JFIF\0\x01\x01\0\0\x01\0\x01\0\0".to_vec();
    // All coefficients are divided by 8, so that the first one is the mean of the block.
    out.extend_from_slice(&[0xff, 0xdb, 0, 67, 0]);
    out.extend_from_slice(&[8; 64]);
    let (h, w) = ((height as u16).to_be_bytes(), (width as u16).to_be_bytes());
    // Three components without subsampling.
    out.extend_from_slice(&[
        0xff, 0xc0, 0, 17, 8, h[0], h[1], w[0], w[1], 3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0,
    ]);
    // Codes for the size of the first coefficient: the usual ones of annex K.
    out.extend_from_slice(&[
        0xff, 0xc4, 0, 31, 0x00, 0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0,
    ]);
    out.extend(0..12);
    // Codes for the others: 0 ends the block, then sizes 1 to 3 without gaps.
    out.extend_from_slice(&[
        0xff, 0xc4, 0, 23, 0x10, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3,
    ]);
    out.extend_from_slice(&[0xff, 0xda, 0, 12, 3, 1, 0, 2, 0, 3, 0, 0, 63, 0]);

    const FIRST: [(u32, u32); 9] = [
        (0, 2),
        (2, 3),
        (3, 3),
        (4, 3),
        (5, 3),
        (6, 3),
        (14, 4),
        (30, 5),
        (62, 6),
    ];
    let (mut pending, mut count) = (0u64, 0u32);
    let mut put = |out: &mut Vec<u8>, bits: u32, length: u32| {
        pending = pending << length | u64::from(bits);
        count += length;
        while count >= 8 {
            count -= 8;
            let byte = (pending >> count) as u8;
            out.push(byte);
            if byte == 0xff {
                // So that nobody takes it for a marker.
                out.push(0);
            }
        }
    };
    // Negative numbers are written as one less, without the leading ones.
    let number = |value: i32| -> (u32, u32) {
        let size = 32 - value.unsigned_abs().leading_zeros();
        (
            (if value < 0 {
                value - 1 + (1 << size)
            } else {
                value
            }) as u32,
            size,
        )
    };
    let mut before = [0i32; 3];
    for y in 0..rows {
        for x in 0..columns {
            let [r, g, b] = scene.at(x, y as f64 / rows as f64).map(f64::from);
            let ycc = [
                0.299 * r + 0.587 * g + 0.114 * b - 128.0,
                -0.1687 * r - 0.3313 * g + 0.5 * b,
                0.5 * r - 0.4187 * g - 0.0813 * b,
            ];
            for (i, value) in ycc.into_iter().enumerate() {
                let value = value as i32;
                let (bits, size) = number(value - before[i]);
                before[i] = value;
                let (code, length) = FIRST[size as usize];
                put(&mut out, code, length);
                put(&mut out, bits, size);
                if i == 0 {
                    let mut random = rng.next();
                    for _ in 0..grain.min(60) {
                        // One to three, positive or negative.
                        let value = [1, -1, 2, -2, 1, -1, 3, -1][(random & 7) as usize];
                        random = random.rotate_right(3);
                        let (bits, size) = number(value);
                        put(&mut out, (1 << (size + 1)) - 2, size + 1);
                        put(&mut out, bits, size);
                    }
                }
                put(&mut out, 0, 1);
            }
        }
    }
    put(&mut out, 0x7f, 7);
    out.extend_from_slice(&[0xff, 0xd9]);
    out
}

/// The container that Outlook sends as `winmail.dat` when it thinks the receiver uses Outlook, too.
pub(super) fn tnef(file_name: &str, data: &[u8]) -> Vec<u8> {
    let mut out = 0x223e_9f78_u32.to_le_bytes().to_vec();
    out.extend_from_slice(&[1, 0]);
    let mut attribute = |level: u8, id: u32, data: &[u8]| {
        out.push(level);
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        let sum = data
            .iter()
            .fold(0u16, |sum, &b| sum.wrapping_add(u16::from(b)));
        out.extend_from_slice(&sum.to_le_bytes());
    };
    // Version and message class, then the attachment: how to draw it, its name, its data.
    attribute(1, 0x0008_9006, &0x0001_0000_u32.to_le_bytes());
    attribute(1, 0x0007_8008, b"IPM.Microsoft Mail.Note\0");
    attribute(
        2,
        0x0006_9002,
        &[1, 0, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0],
    );
    attribute(2, 0x0001_8010, &[file_name.as_bytes(), b"\0"].concat());
    attribute(2, 0x0006_800f, data);
    out
}

/// The way files were sent before MIME.
pub(super) fn uuencode(name: &str, data: &[u8]) -> String {
    let mut out = format!("begin 644 {name}\n");
    let digit = |n: u8| char::from(if n & 63 == 0 { b'`' } else { b' ' + (n & 63) });
    for line in data.chunks(45) {
        out.push(digit(line.len() as u8));
        for c in line.chunks(3) {
            let (a, b, c) = (
                c[0],
                c.get(1).copied().unwrap_or(0),
                c.get(2).copied().unwrap_or(0),
            );
            out.extend([
                digit(a >> 2),
                digit(a << 4 | b >> 4),
                digit(b << 2 | c >> 6),
                digit(c),
            ]);
        }
        out.push('\n');
    }
    out.push_str("`\nend\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_is_the_one_of_zip_and_png() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn pieces_of_a_file_name_do_not_cut_escapes() {
        let value = percent("Übersicht für März – Kosten.pdf");
        for length in 5..60 {
            let pieces = in_pieces(&value, length);
            assert_eq!(pieces.concat(), value);
            for piece in pieces {
                assert!(piece.len() <= length);
                assert!(
                    !piece.ends_with('%') && !piece[..piece.len().max(1) - 1].ends_with('%'),
                    "{piece}"
                );
            }
        }
    }

    #[test]
    fn uuencode_matches_the_program() {
        // printf 'Hello, world' | uuencode x
        assert_eq!(
            uuencode("x", b"Hello, world"),
            "begin 644 x\n,2&5L;&\\L('=O<FQD\n`\nend\n"
        );
    }
}
