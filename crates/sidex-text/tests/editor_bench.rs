use sidex_text::diff::{compute_line_diff, LineDiff};
use sidex_text::search::{find_all, SearchQuery};
use sidex_text::{Buffer, EditOperation, Position, Range, SearchOptions, TextSearchEngine};
use std::time::Instant;

fn sample_count() -> usize {
    std::env::var("SIDEX_BENCH_SAMPLES")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|count| (5..=101).contains(count))
        .unwrap_or(5)
}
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
    let count = sample_count();
    let mut samples = Vec::with_capacity(count);
    for iteration in 0..=count {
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
        "{label}: median={:?}, p95={:?}, min={:?}, max={:?}, samples={count}",
        samples[count / 2],
        samples[(count * 95).div_ceil(100) - 1],
        samples[0],
        samples[count - 1]
    );
}

fn large_document(lines: u32) -> String {
    format!("{LINE}\n").repeat(lines as usize)
}

#[test]
fn bench_large_unicode_buffer_load() {
    benchmark_buffer_load(LINE_COUNT);
}

fn benchmark_buffer_load(lines: u32) {
    let document = large_document(lines);
    let chars = document.chars().count();
    measure(
        &format!("buffer/load/{lines}-lines"),
        || (),
        |()| Buffer::from_str(&document),
        |buffer| {
            assert_eq!(buffer.len_bytes(), document.len());
            assert_eq!(buffer.len_chars(), chars);
            assert_eq!(buffer.len_lines(), lines as usize + 1);
            assert_eq!(buffer.line_content(lines as usize - 1), LINE);
            assert_eq!(buffer.text(), document);
        },
    );
}

#[test]
fn bench_batch_edits_preserve_snapshot() {
    benchmark_buffer_edits(LINE_COUNT);
}

fn benchmark_buffer_edits(lines: u32) {
    let document = large_document(lines);
    let step = lines as usize / 1_000;
    let edits: Vec<_> = (0..lines)
        .step_by(step)
        .map(|line| {
            EditOperation::replace(
                Range::new(Position::new(line, 0), Position::new(line, 6)),
                "updated".to_owned(),
            )
        })
        .collect();
    let edited_line = LINE.replacen("prefix", "updated", 1);
    measure(
        &format!("buffer/batch-edits/1000-of-{lines}-lines"),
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
            for line in (0..lines as usize).step_by(step) {
                assert_eq!(buffer.line_content(line), edited_line);
                assert_eq!(buffer.line_content(line + 1), LINE);
            }
        },
    );
}

#[test]
fn bench_unicode_literal_and_regex_search() {
    benchmark_search(5_000);
}

fn benchmark_search(match_count: usize) {
    let matching_line = "TODO caf\u{e9} 123 \u{1f680}\n";
    let document = format!("{matching_line}{}", "ordinary line\n".repeat(9)).repeat(match_count);
    let literal = SearchOptions::default();
    let regex = SearchOptions {
        regex: true,
        ..SearchOptions::default()
    };
    measure(
        &format!("search/literal/{match_count}-matches"),
        || (),
        |()| TextSearchEngine::find_all(&document, "caf\u{e9}", &literal),
        |matches| {
            assert_eq!(matches.len(), match_count);
            for hit in matches {
                assert_eq!(&document[hit.start..hit.end], "caf\u{e9}");
            }
        },
    );
    measure(
        &format!("search/regex/{match_count}-captures"),
        || (),
        |()| TextSearchEngine::find_all(&document, r"TODO\s+(caf\x{e9})\s+(\d+)", &regex),
        |matches| {
            assert_eq!(matches.len(), match_count);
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
        &format!("search/buffer/{match_count}-positioned-matches"),
        || (),
        |()| find_all(&buffer, &query),
        |matches| {
            assert_eq!(matches.len(), match_count);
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
    benchmark_sparse_diff(10_000);
}

fn benchmark_sparse_diff(lines: usize) {
    let original: Vec<_> = (0..lines).map(|line| format!("line {line}")).collect();
    let mut modified = original.clone();
    for line in (100..lines).step_by(500) {
        modified[line] = format!("updated {line}");
    }
    modified.remove(500);
    modified.insert(7_500, "inserted line".to_owned());
    let old: Vec<_> = original.iter().map(String::as_str).collect();
    let new: Vec<_> = modified.iter().map(String::as_str).collect();
    measure(
        &format!("diff/sparse/{lines}-lines"),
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

#[test]
#[ignore = "extended release performance profile"]
fn bench_extended_million_line_buffer() {
    benchmark_buffer_load(1_000_000);
    benchmark_buffer_edits(1_000_000);
}

#[test]
#[ignore = "extended release performance profile"]
fn bench_extended_search_10k_100k_1m() {
    for matches in [1_000, 10_000, 100_000] {
        benchmark_search(matches);
    }
}

#[test]
#[ignore = "extended release performance profile"]
fn bench_extended_diff_100k() {
    benchmark_sparse_diff(100_000);
    let old = vec!["old"; 4_096];
    let new = vec!["new"; 4_096];
    measure(
        "diff/dense/4096-lines",
        || (),
        |()| compute_line_diff(&old, &new),
        |diff| {
            assert_eq!(diff.len(), old.len());
            assert!(diff
                .iter()
                .all(|line| matches!(line, LineDiff::Modified(a, b) if a == "old" && b == "new")));
        },
    );
}
