//! Damaged and malicious books (`testdata/books/hostile`, written by `tools/gen_books.py`).
//!
//! Every file is opened the way the reader opens it and its events are pulled to the end, the
//! source paused every 97 events as between batches. It must end in an error or a book: no
//! panic, no endless stream, and within a time limit. Each book is read on its own thread, so a
//! source stuck inside one pull fails the test too.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use paperust_doc::Event;
use paperust_formats::{BookSource, FileKind, ZipArchive, ZipLimits, single_book};

/// Time for one book in a debug build; the slowest takes a few seconds.
const TIME_LIMIT: Duration = Duration::from_secs(60);
/// Events one hostile book may make; the largest makes a few million.
const MAX_EVENTS: usize = 50_000_000;

fn hostile_dir() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/books/hostile"))
}

/// What reading one file gave.
#[derive(Debug)]
enum Outcome {
    /// Not opened, or the source stopped with an error.
    Refused,
    /// A book of this many words.
    Words(usize),
    /// An archive shown as a folder.
    Folder,
}

fn pull(source: &BookSource, work: &Path) -> Outcome {
    let Ok(mut book) = paperust_formats::open(source, work, None, ZipLimits::DEFAULT) else { return Outcome::Refused };
    let (mut events, mut words) = (0, 0);
    loop {
        match book.events.next_event() {
            Ok(Some(located)) => {
                if let Event::Run { .. } | Event::Marker { .. } = located.event {
                    words += 1;
                }
            }
            Ok(None) => break,
            Err(_) => return Outcome::Refused,
        }
        events += 1;
        assert!(events <= MAX_EVENTS, "{}: more than {MAX_EVENTS} events", source.name());
        if events % 97 == 0 {
            book.events.pause();
        }
    }
    Outcome::Words(words)
}

/// Opens a file as the browser does: a book by its name, an archive as a single book or a folder.
fn read(path: &Path, work: &Path) -> Outcome {
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    match FileKind::of_name(&name) {
        Some(FileKind::Book(_)) => pull(&BookSource::file(path), work),
        Some(FileKind::ZippedBook(format)) => {
            let Ok(archive) = ZipArchive::open(path) else { return Outcome::Refused };
            match single_book(&archive, format) {
                Ok(Some(entry)) => pull(&BookSource::zip_entry(path, entry.name), work),
                Ok(None) => Outcome::Folder,
                Err(_) => Outcome::Refused,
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
    // Its only document is past the limit: the book opens without text.
    assert!(matches!(outcome("bomb.epub"), Outcome::Words(0)), "{:?}", outcome("bomb.epub"));
    assert!(matches!(outcome("many-entries.zip"), Outcome::Refused), "the directory lies about its size");
    // Text that survives the damage, or that limits cut short, is still read. Elements deeper
    // than 100 levels are skipped in FB2, as in C++, so nested.fb2.zip may be empty.
    for readable in [
        "bom.txt",
        "bom.md",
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
            matches!(outcome(readable), Outcome::Words(words) if *words > 0),
            "{readable}: {:?}",
            outcome(readable)
        );
    }
}
