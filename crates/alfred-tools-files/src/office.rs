//! docx, pptx, xlsx and pdf text.
use std::fs::File;
use std::io::{self, Read};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use alfred_core::Core;
use calamine::{DataRef, Reader as _};
use quick_xml::Reader;
use quick_xml::events::Event;
use zip::ZipArchive;

const ENTRY_CAP: u64 = 50_000_000;
const TOTAL_CAP: u64 = 200_000_000;
const PDF_CAP: u64 = 100_000_000;
const PDF_TIME: Duration = Duration::from_secs(30);

pub(crate) enum Fail {
    Unreadable,
    Locked,
    TooBig,
}
impl Fail {
    pub(crate) fn say(&self, name: &str) -> String {
        match self {
            Fail::Unreadable => format!("I could not read {name}."),
            Fail::Locked => format!("{name} is password protected, so I cannot read it."),
            Fail::TooBig => format!("{name} is too large when unpacked."),
        }
    }
}

/// The readable text of a document, at most cap characters.
pub(crate) fn text(core: &Core, src: &Path, kind: &str, cap: usize) -> Result<String, Fail> {
    let text = match kind {
        "pdf" => pdf(core, src)?,
        "docx" => docx(&mut open(src, false)?)?,
        "pptx" => pptx(&mut open(src, false)?)?,
        "excel" => excel(src, cap)?,
        _ => {
            let mut raw = Vec::new();
            File::open(src)
                .and_then(|f| f.take(cap as u64 * 4).read_to_end(&mut raw))
                .map_err(|_| Fail::Unreadable)?;
            String::from_utf8_lossy(&raw).replace('\u{fffd}', "")
        }
    };
    Ok(text.trim().chars().take(cap).collect())
}

/// Opens the zip and measures what will be unpacked (every entry, or only the XML ones);
/// sizes in the header can lie, so they are not trusted.
fn open(src: &Path, every: bool) -> Result<ZipArchive<File>, Fail> {
    let mut file = File::open(src).map_err(|_| Fail::Unreadable)?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).map_err(|_| Fail::Unreadable)?;
    if magic == [0xd0, 0xcf, 0x11, 0xe0] {
        return Err(Fail::Locked); // an encrypted Office file is an OLE container
    }
    let mut zip = ZipArchive::new(file).map_err(|_| Fail::Unreadable)?;
    let mut total = 0;
    for i in 0..zip.len() {
        let wanted = {
            let entry = zip.by_index_raw(i).map_err(|_| Fail::Unreadable)?;
            if entry.encrypted() {
                return Err(Fail::Locked);
            }
            every || entry.name().is_ok_and(|n| n.ends_with(".xml") || n.ends_with(".rels"))
        };
        if !wanted {
            continue;
        }
        let entry = zip.by_index(i).map_err(|_| Fail::Unreadable)?;
        let n = io::copy(&mut entry.take(ENTRY_CAP + 1), &mut io::sink()).map_err(|_| Fail::Unreadable)?;
        total += n;
        if n > ENTRY_CAP || total > TOTAL_CAP {
            return Err(Fail::TooBig);
        }
    }
    Ok(zip)
}

fn entry(zip: &mut ZipArchive<File>, name: &str) -> Result<String, Fail> {
    let file = zip.by_name(name).map_err(|_| Fail::Unreadable)?;
    let mut raw = Vec::new();
    file.take(ENTRY_CAP).read_to_end(&mut raw).map_err(|_| Fail::Unreadable)?;
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

/// The text runs (`<x:t>`) of an Office XML part, one line per paragraph. With `shape`, only
/// what is inside that element, and each such element ends with a space instead.
fn runs(xml: &str, shape: Option<&str>) -> Result<String, Fail> {
    let mut reader = Reader::from_str(xml);
    let (mut out, mut in_run, mut inside) = (String::new(), false, shape.is_none());
    loop {
        match reader.read_event().map_err(|_| Fail::Unreadable)? {
            Event::Start(e) => {
                if shape.is_some_and(|s| e.name().as_ref() == s) {
                    inside = true;
                }
                in_run = inside && e.local_name().as_ref() == "t";
            }
            Event::Empty(e) if inside => match e.local_name().as_ref() {
                "tab" => out.push('\t'),
                "br" => out.push('\n'),
                "p" => out.push('\n'),
                _ => {}
            },
            Event::End(e) => {
                in_run = false;
                if shape.is_some_and(|s| e.name().as_ref() == s) {
                    inside = false;
                    out.truncate(out.trim_end_matches('\n').len());
                    out.push(' ');
                } else if inside && e.local_name().as_ref() == "p" {
                    out.push('\n');
                }
            }
            Event::Text(e) if in_run => out.push_str(&e),
            Event::CData(e) if in_run => out.push_str(&e),
            Event::GeneralRef(e) if in_run => {
                if let Ok(Some(c)) = e.resolve_char_ref() {
                    out.push(c);
                } else if let Some(t) = quick_xml::escape::resolve_predefined_entity(&e) {
                    out.push_str(t);
                }
            }
            Event::Eof => return Ok(out),
            _ => {}
        }
    }
}

fn docx(zip: &mut ZipArchive<File>) -> Result<String, Fail> {
    runs(&entry(zip, "word/document.xml")?, None)
}

fn pptx(zip: &mut ZipArchive<File>) -> Result<String, Fail> {
    // shortcut: slides in file-number order; read presentation.xml if reordered decks matter.
    let mut slides: Vec<(u32, String)> = zip
        .file_names()
        .filter_map(|n| {
            let n = n.ok()?;
            let number = n.strip_prefix("ppt/slides/slide")?.strip_suffix(".xml")?.parse().ok()?;
            Some((number, n.into_owned()))
        })
        .collect();
    slides.sort();
    if slides.is_empty() && zip.index_for_name("ppt/presentation.xml").is_none() {
        return Err(Fail::Unreadable);
    }
    let mut out = Vec::new();
    for (i, (_, name)) in slides.iter().enumerate() {
        let text = runs(&entry(zip, name)?, Some("p:txBody"))?;
        out.push(format!("Slide {}: {}", i + 1, text.trim_end()));
    }
    Ok(out.join("\n"))
}

/// The first 200 rows of every sheet. Cells are streamed: a sparse sheet must not be turned
/// into one huge table.
fn excel(src: &Path, cap: usize) -> Result<String, Fail> {
    const ROWS: u32 = 200;
    const COLUMNS: u32 = 200;
    let zip = open(src, true)?;
    let mut book = calamine::Xlsx::new(io::BufReader::new(zip.into_inner())).map_err(|_| Fail::Unreadable)?;
    let mut out = String::new();
    for sheet in book.sheet_names() {
        out.push_str(&format!("[{sheet}]\n"));
        let mut cells = book.worksheet_cells_reader(&sheet).map_err(|_| Fail::Unreadable)?;
        let (mut row, mut column) = (0, 0);
        while let Some(cell) = cells.next_cell().map_err(|_| Fail::Unreadable)? {
            let (r, c) = cell.get_position();
            if r >= ROWS || out.len() > cap * 4 {
                break;
            }
            let value = match cell.get_value() {
                DataRef::Empty => continue,
                DataRef::String(s) => s.clone(),
                DataRef::SharedString(s) => (*s).to_owned(),
                DataRef::DateTime(d) if d.is_datetime() => {
                    let (y, mo, d, h, mi, s, _) = d.to_ymd_hms_milli();
                    format!("{y}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
                }
                other => calamine::Data::from(other.clone()).to_string(),
            };
            if c >= COLUMNS {
                continue;
            }
            while row < r {
                out.push('\n');
                row += 1;
                column = 0;
            }
            while column < c {
                out.push_str(", ");
                column += 1;
            }
            out.push_str(&value);
        }
        out.push('\n');
    }
    Ok(out)
}

/// pdf-extract panics on some files, so it runs on a worker behind catch_unwind.
fn pdf(core: &Core, src: &Path) -> Result<String, Fail> {
    if std::fs::metadata(src).map_err(|_| Fail::Unreadable)?.len() > PDF_CAP {
        return Err(Fail::Unreadable);
    }
    let data = std::fs::read(src).map_err(|_| Fail::Unreadable)?;
    let locked = data.windows(8).any(|w| w == b"/Encrypt");
    let (tx, rx) = mpsc::channel();
    // shortcut: a stuck extraction keeps its thread until it ends; it cannot be killed.
    core.workers.spawn(
        "pdf-text",
        Box::new(move || {
            let text = catch_unwind(AssertUnwindSafe(|| pdf_extract::extract_text_from_mem(&data)));
            let _ = tx.send(text.ok().and_then(Result::ok));
        }),
    );
    match rx.recv_timeout(PDF_TIME) {
        Ok(Some(text)) => Ok(text),
        _ if locked => Err(Fail::Locked),
        _ => Err(Fail::Unreadable),
    }
}
