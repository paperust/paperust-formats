//! Damaged and malicious books (`testdata/books/hostile`, written by `tools/gen_books.py`).
//!
//! Every file is opened the way the reader opens it and read to the end in batches of five
//! pages. It must end in an error or a book: no panic, no endless loop, and within a time limit.
//! Each book is read on its own thread, so a parser stuck inside one call fails the test too.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use paperust_fonts::{FontFamily, builtin};
use paperust_formats::{BookSource, FileKind, ZipArchive, single_book};
use paperust_layout::{BlockStyle, FontMeasure, RenderConfig, WidthMode};

/// Time for one book in a debug build; the slowest takes a few seconds.
const TIME_LIMIT: Duration = Duration::from_secs(60);
/// Pages one hostile book may produce; the largest makes about ten thousand.
const MAX_PAGES: usize = 50_000;

fn hostile_dir() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/books/hostile"))
}

fn reader_family() -> &'static FontFamily<'static> {
    &builtin::families().iter().find(|(id, _)| *id == builtin::READER_SMALL).expect("reader font").1
}

fn config() -> RenderConfig {
    RenderConfig {
        font_id: builtin::READER_SMALL,
        line_compression: 1.0,
        indent_level: 2,
        spacing_level: 1,
        paragraph_alignment: BlockStyle::Justified,
        hyphenation: true,
        plain_text_hyphenation: true,
        show_images: false,
        viewport_width: 464,
        viewport_height: 765,
    }
}

/// What reading one file gave.
#[derive(Debug)]
enum Outcome {
    /// Not opened, or the parser stopped with an error.
    Refused,
    /// A book of this many pages.
    Pages(usize),
    /// An archive shown as a folder.
    Folder,
}

fn paginate(source: &BookSource, work: &Path) -> Outcome {
    let Ok(mut parser) = paperust_formats::open(source, config(), work) else { return Outcome::Refused };
    let measure = FontMeasure::new(reader_family(), WidthMode::AdvanceSum);
    let mut pages = 0;
    while parser.has_more_content() {
        if !parser.parse_pages(&measure, &mut |_| pages += 1, 5, &mut || false) {
            return Outcome::Refused;
        }
        assert!(pages <= MAX_PAGES, "{}: more than {MAX_PAGES} pages", source.name());
    }
    Outcome::Pages(pages)
}

/// Opens a file as the browser does: a book by its name, an archive as a single book or a folder.
fn read(path: &Path, work: &Path) -> Outcome {
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    match FileKind::of_name(&name) {
        Some(FileKind::Book(_)) => paginate(&BookSource::file(path), work),
        Some(FileKind::ZippedBook(format)) => {
            let Ok(archive) = ZipArchive::open(path) else { return Outcome::Refused };
            match single_book(&archive, format) {
                Some(entry) => paginate(&BookSource::zip_entry(path, entry.name.clone()), work),
                None => Outcome::Folder,
            }
        }
        Some(FileKind::Archive) => match ZipArchive::open(path) {
            Ok(_) => Outcome::Folder,
            Err(_) => Outcome::Refused,
        },
        None => panic!("{name}: not a file the reader opens"),
    }
}

#[test]
fn hostile_books_end_in_an_error_or_a_book() {
    let work = std::env::temp_dir().join(format!("paperust-hostile-{}", std::process::id()));
    let mut paths: Vec<PathBuf> =
        std::fs::read_dir(hostile_dir()).unwrap().map(|entry| entry.unwrap().path()).collect();
    paths.sort();
    assert!(paths.len() >= 15, "the hostile corpus is missing; run tools/gen_books.py");

    let mut outcomes = Vec::new();
    for path in &paths {
        std::fs::create_dir_all(&work).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let started = Instant::now();
        let (sender, receiver) = mpsc::channel();
        let (path, work_dir) = (path.clone(), work.clone());
        let reader = std::thread::spawn(move || sender.send(read(&path, &work_dir)).unwrap());
        let outcome = match receiver.recv_timeout(TIME_LIMIT) {
            Ok(outcome) => outcome,
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("{name}: still reading after {TIME_LIMIT:?}"),
            Err(mpsc::RecvTimeoutError::Disconnected) => match reader.join() {
                Err(panic) => std::panic::resume_unwind(panic),
                Ok(()) => unreachable!("the reader sends before it ends"),
            },
        };
        eprintln!("{name}: {outcome:?} in {:?}", started.elapsed());
        outcomes.push((name, outcome));
        std::fs::remove_dir_all(&work).unwrap();
    }

    let outcome = |name: &str| &outcomes.iter().find(|(file, _)| file == name).unwrap().1;
    // Damage the reader can detect must not pass as a book.
    for refused in ["bomb.txt.zip", "bomb-lying-size.txt.zip", "empty.epub", "garbage.epub", "no-package.epub"] {
        assert!(matches!(outcome(refused), Outcome::Refused), "{refused}: {:?}", outcome(refused));
    }
    assert!(matches!(outcome("many-entries.zip"), Outcome::Refused), "the directory lies about its size");
    // Text that survives the damage, or that limits cut short, is still shown. Elements deeper
    // than 100 levels are skipped in FB2, as in C++, so nested.fb2.zip may be empty.
    for readable in [
        "bom.txt",
        "bom.md",
        "bomb.epub",
        "huge-css.epub",
        "many-rules.epub",
        "nested.epub",
        "nested.html.zip",
        "nested.md.zip",
        "nested-toc.epub",
        "spine-loop.epub",
        "spine-self.epub",
    ] {
        assert!(
            matches!(outcome(readable), Outcome::Pages(pages) if *pages > 0),
            "{readable}: {:?}",
            outcome(readable)
        );
    }
}
