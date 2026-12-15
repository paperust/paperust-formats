# paperust-formats

Streaming EPUB, FB2, HTML, Markdown and TXT parsers that turn books into pages in bounded memory.
Part of the [Paperust] firmware; the pages match the C++ reader of the [PapyriX] firmware page for
page.

## Features

- EPUB 2/3 (OPF, NCX and nav tables of contents, CSS, pictures), FB2 and zipped FB2, HTML with an
  HTML5 normalizer and named entities (`tools/gen_html_entities.py`, `just entities`), Markdown, TXT,
  ZIP archives with CRC-32 checks, cover extraction and home-screen thumbnails.
- Every buffer has a limit a damaged or hostile book cannot push past; every parser polls a
  cancellation callback.
- `testdata/books/hostile` holds damaged and malicious books every parser must survive
  (`tests/hostile.rs`); `just fuzz` runs the parsers on generated input (targets in `fuzz/`).

The crate builds on `std` and has no `unsafe` code (`unsafe_code = "forbid"`).

## Dependencies

Other Paperust repositories, as git dependencies (a tag or rev is pinned when they are published):
[paperust-text](https://github.com/paperust/paperust-text),
[paperust-fonts](https://github.com/paperust/paperust-fonts),
[paperust-hyphen](https://github.com/paperust/paperust-hyphen),
[paperust-layout](https://github.com/paperust/paperust-layout),
[paperust-image](https://github.com/paperust/paperust-image).

## Checked against PapyriX code

| Golden | Produced by | Compared in |
|---|---|---|
| `testdata/golden/pages/*.txt` | `reader-test` of papyrix-reader with the real image converters (`tools/oracle/reader`) on `testdata/books` | `tests/*.rs` here, `tests/pages.rs` of paperust-layout |

Goldens are generated, never edited by hand: `just oracle` builds the program in `tools/oracle`
against the C++ sources of [papyrix-reader][PapyriX] (next to this repository, or `PAPYRIX_CPP`) in
a Linux container (`docker/oracle.Dockerfile`) and rewrites them.

The reference books come from `tools/gen_books.py` (`just books`, byte-stable). Their text is
lorem ipsum in many scripts, from `tools/lorem.py` and `tools/prose.py` of the paperust-hyphen
checkout next to this one (or `PAPERUST_HYPHEN_DIR`), whose hyphenation word list is built from the
same sentences. `testdata/images` holds copies of five images of paperust-image's test set: the
reference books embed them and the cover tests read them. paperust-layout and paperust-app read the
books and the page goldens of this repository through `PAPERUST_FORMATS_DIR`.

## Development

To build against local checkouts, place the Paperust repositories side by side and put the shared
Cargo configuration in their parent directory. Cargo loads every patch, so every library repository
must be checked out:

```text
<root>/.cargo/config.toml   [patch."https://github.com/paperust/<repo>"] -> <root>/<repo>, [env] test-data dirs
<root>/paperust-formats/    this repository
<root>/paperust-*/          the other library repositories
<root>/papyrix-reader/      the C++ sources, for the oracle
```

The firmware repository ([paperust](https://github.com/paperust/paperust)) keeps that file in
`tools/siblings/config.toml` and installs it with `just siblings`; CI copies it from a checkout of
that repository. Until the repositories are published, `Cargo.lock` must hold the patched packages;
without it Cargo first tries to fetch the GitHub URLs.

```sh
nix develop -c just check    # fmt, clippy -D warnings, tests
nix develop -c just books    # regenerate testdata/books
nix develop -c just fuzz 60  # fuzz the parsers for 60 s each
just oracle                  # regenerate testdata/golden/pages (Docker)
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option. It contains code derived from the PapyriX firmware (MIT, Copyright (c) 2026 Pavel
Liashkov); see [NOTICE](NOTICE).

[PapyriX]: https://github.com/bigbag/papyrix-reader
[Paperust]: https://github.com/paperust/paperust
