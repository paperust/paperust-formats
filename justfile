# paperust-formats: EPUB, FB2, HTML, Markdown and TXT parsers.
# Host recipes run inside `nix develop`.

# The directory that holds this checkout and the other Paperust repositories (see README.md).
siblings := env("PAPERUST_SIBLINGS", parent_directory(justfile_directory()))

default:
    @just --list

# Format, lint and test.
check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test --workspace

test:
    cargo test --workspace

# Regenerate the reference books in testdata/books (byte-stable: CI can diff them). The lorem ipsum
# generator and the sentences come from the paperust-hyphen checkout (tools/lorem.py, tools/prose.py).
books:
    PAPERUST_HYPHEN_DIR="{{siblings}}/paperust-hyphen" python3 tools/gen_books.py

fuzz_targets := "zip fb2 markdown txt html_normalizer html opf toc css css_book epub"

# cargo-fuzz wants nightly; RUSTC_BOOTSTRAP lets the stable rustc of the dev shell take its flags.
# Without a sanitizer: the crates have no unsafe code, the fuzzer looks for panics, hangs and
# memory growth (rss_limit_mb; libFuzzer checks single allocations only under a sanitizer).
# Findings land in fuzz/artifacts/<target>, logs in fuzz/logs.
# Fuzz the parsers: every target for SECONDS in parallel, or only the named ones (`just fuzz 60 zip`).
fuzz seconds="300" *targets=fuzz_targets:
    #!/usr/bin/env sh
    set -e
    cd fuzz
    mkdir -p logs
    for target in {{targets}}; do
      mkdir -p corpus/$target
      # The test books (with hostile/, read recursively), the books of seeds/ (tables) and the
      # images seed every target; new inputs go to corpus/<target>.
      RUSTC_BOOTSTRAP=1 cargo fuzz run -s none $target corpus/$target ../testdata/books seeds ../testdata/images -- \
        -max_total_time={{seconds}} -rss_limit_mb=256 -timeout=10 > logs/$target.log 2>&1 &
    done
    status=0
    for job in $(jobs -p); do wait $job || status=1; done
    for target in {{targets}}; do printf '%-16s %s\n' $target "$(grep -E '^Done|^SUMMARY|panicked' logs/$target.log | head -1)"; done
    exit $status


# Every fuzz target for SECONDS, as the CI runs them with a short budget (`just fuzz-all 60`).
fuzz-all seconds="120": (fuzz seconds fuzz_targets)
