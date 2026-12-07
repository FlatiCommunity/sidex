use sidex_text::diff::{compute_line_diff, LineDiff};
use sidex_text::search::{find_all, SearchQuery};
use sidex_text::{Buffer, EditOperation, Position, Range, SearchOptions, TextSearchEngine};
use std::time::Instant;

const SAMPLES: usize = 5;
const LINE_COUNT: u32 = 100_000;
const LINE: &str = "prefix \u{1f680} caf\u{e9} payload";

// Прогрев и подготовка фикстуры не входят в замеры. Проверка результата выполняется
// для каждого образца, включая прогрев, без порогов времени, зависящих от машины.
fn measure<S, T>(
    label: &str,
    mut setup: impl FnMut() -> S,
    mut run: impl FnMut(S) -> T,
    mut verify: impl FnMut(&T),
) {
    let mut samples = Vec::with_capacity(SAMPLES);
    for iteration in 0..=SAMPLES {
        let input = setup();
        let start = Instant::now();
        let result = run(input);
        let elapsed = start.elapsed();
        verify(&result);
        if iteration != 0 {
            samples.push(elapsed);
        }
    }
    samples.sort_unstable();
    eprintln!(
        "{label}: median={:?}, min={:?}, max={:?}, samples={SAMPLES}",
        samples[SAMPLES / 2],
        samples[0],
        samples[SAMPLES - 1]
    );
}

fn large_document() -> String {
    format!("{LINE}\n").repeat(LINE_COUNT as usize)
}

#[test]
fn bench_large_unicode_buffer_load() {
    let document = large_document();
    let chars = document.chars().count();
    measure(
        "buffer/load/100000-lines",
        || (),
        |()| Buffer::from_str(&document),
        |buffer| {
            assert_eq!(buffer.len_bytes(), document.len());
            assert_eq!(buffer.len_chars(), chars);
            assert_eq!(buffer.len_lines(), LINE_COUNT as usize + 1);
            assert_eq!(buffer.line_content(LINE_COUNT as usize - 1), LINE);
            assert_eq!(buffer.text(), document);
        },
    );
}

#[test]
fn bench_batch_edits_preserve_snapshot() {
    let document = large_document();
    let edits: Vec<_> = (0..LINE_COUNT)
        .step_by(100)
        .map(|line| {
            EditOperation::replace(
                Range::new(Position::new(line, 0), Position::new(line, 6)),
                "updated".to_owned(),
            )
        })
        .collect();
    let edited_line = LINE.replacen("prefix", "updated", 1);
    measure(
        "buffer/batch-edits/1000-of-100000-lines",
        || {
            let buffer = Buffer::from_str(&document);
            let snapshot = buffer.snapshot();
            (buffer, snapshot)
        },
        |(mut buffer, snapshot)| {
            let changes = buffer.apply_edits(&edits);
            (buffer, snapshot, changes)
        },
        |(buffer, snapshot, changes)| {
            assert_eq!(changes.len(), edits.len());
            assert_eq!(buffer.len_chars(), snapshot.len_chars() + edits.len());
            assert_eq!(snapshot.text(), document);
            assert_eq!(buffer.len_lines(), snapshot.len_lines());
            for line in (0..LINE_COUNT as usize).step_by(100) {
                assert_eq!(buffer.line_content(line), edited_line);
                assert_eq!(buffer.line_content(line + 1), LINE);
            }
        },
    );
}

#[test]
fn bench_unicode_literal_and_regex_search() {
    let matching_line = "TODO caf\u{e9} 123 \u{1f680}\n";
    let document = format!("{matching_line}{}", "ordinary line\n".repeat(9)).repeat(5_000);
    let literal = SearchOptions::default();
    let regex = SearchOptions {
        regex: true,
        ..SearchOptions::default()
    };
    measure(
        "search/literal/5000-matches",
        || (),
        |()| TextSearchEngine::find_all(&document, "caf\u{e9}", &literal),
        |matches| {
            assert_eq!(matches.len(), 5_000);
            for hit in matches {
                assert_eq!(&document[hit.start..hit.end], "caf\u{e9}");
            }
        },
    );
    measure(
        "search/regex/5000-captures",
        || (),
        |()| TextSearchEngine::find_all(&document, r"TODO\s+(caf\x{e9})\s+(\d+)", &regex),
        |matches| {
            assert_eq!(matches.len(), 5_000);
            for hit in matches {
                assert_eq!(hit.captures.len(), 3);
                let (start, end) = hit.captures[1];
                assert_eq!(&document[start..end], "caf\u{e9}");
                let (start, end) = hit.captures[2];
                assert_eq!(&document[start..end], "123");
            }
        },
    );
    let buffer = Buffer::from_str(&document);
    let query = SearchQuery::literal("caf\u{e9}");
    measure(
        "search/buffer/5000-positioned-matches",
        || (),
        |()| find_all(&buffer, &query),
        |matches| {
            assert_eq!(matches.len(), 5_000);
            for (index, hit) in (0u32..).zip(matches) {
                assert_eq!(
                    hit.range,
                    Range::new(Position::new(index * 10, 5), Position::new(index * 10, 9))
                );
                assert_eq!(hit.text, "caf\u{e9}");
            }
        },
    );
}

#[test]
fn bench_sparse_line_diff() {
    let original: Vec<_> = (0..10_000).map(|line| format!("line {line}")).collect();
    let mut modified = original.clone();
    for line in (100..10_000).step_by(500) {
        modified[line] = format!("updated {line}");
    }
    modified.remove(500);
    modified.insert(7_500, "inserted line".to_owned());
    let old: Vec<_> = original.iter().map(String::as_str).collect();
    let new: Vec<_> = modified.iter().map(String::as_str).collect();
    measure(
        "diff/sparse/10000-lines",
        || (),
        |()| compute_line_diff(&old, &new),
        |changes| {
            let mut reconstructed_old = Vec::new();
            let mut reconstructed_new = Vec::new();
            for change in changes {
                match change {
                    LineDiff::Equal(line) => {
                        reconstructed_old.push(line.as_str());
                        reconstructed_new.push(line.as_str());
                    }
                    LineDiff::Added(line) => reconstructed_new.push(line.as_str()),
                    LineDiff::Removed(line) => reconstructed_old.push(line.as_str()),
                    LineDiff::Modified(before, after) => {
                        reconstructed_old.push(before.as_str());
                        reconstructed_new.push(after.as_str());
                    }
                }
            }
            assert_eq!(reconstructed_old, old);
            assert_eq!(reconstructed_new, new);
            assert!(changes
                .iter()
                .any(|change| !matches!(change, LineDiff::Equal(_))));
        },
    );
}
