use sidex_context::{chunk_directory, ChunkKind, IncrementalIndexer};
use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

#[test]
fn bench_chunk_sidex_agent_crate() {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("sidex-agent");

    if !crate_dir.exists() {
        eprintln!("sidex-agent crate not found, skipping");
        return;
    }

    let start = Instant::now();
    let chunks = chunk_directory(&crate_dir, &crate_dir).unwrap();
    let elapsed = start.elapsed();

    let mut kind_counts: HashMap<ChunkKind, usize> = HashMap::new();
    let mut lang_counts: HashMap<String, usize> = HashMap::new();
    let mut total_lines = 0usize;

    for c in &chunks {
        *kind_counts.entry(c.kind.clone()).or_default() += 1;
        *lang_counts.entry(c.language.clone()).or_default() += 1;
        total_lines += c.end_line - c.start_line + 1;
    }

    eprintln!("=== sidex-agent benchmark ===");
    eprintln!("  Time:       {elapsed:?}");
    eprintln!("  Chunks:     {}", chunks.len());
    eprintln!("  Total lines covered: {total_lines}");
    eprintln!("  Languages:  {lang_counts:?}");
    eprintln!("  Kinds:      {kind_counts:?}");
    eprintln!(
        "  Files:      {}",
        chunks
            .iter()
            .map(|c| &c.file_path)
            .collect::<std::collections::HashSet<_>>()
            .len()
    );

    assert!(!chunks.is_empty(), "should find chunks in sidex-agent");
    assert!(elapsed.as_millis() < 5000, "should complete in under 5s");

    for chunk in &chunks {
        assert!(!chunk.content.is_empty());
        assert!(!chunk.content_hash.is_empty());
        assert!(chunk.start_line <= chunk.end_line);
    }
}

#[test]
fn bench_chunk_go_server() {
    let server_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("sidexai/sidex-server");

    if !server_dir.exists() {
        eprintln!("go server not found, skipping");
        return;
    }

    let start = Instant::now();
    let chunks = chunk_directory(&server_dir, &server_dir).unwrap();
    let elapsed = start.elapsed();

    let mut kind_counts: HashMap<ChunkKind, usize> = HashMap::new();
    for c in &chunks {
        *kind_counts.entry(c.kind.clone()).or_default() += 1;
    }

    eprintln!("=== Go server benchmark ===");
    eprintln!("  Time:       {elapsed:?}");
    eprintln!("  Chunks:     {}", chunks.len());
    eprintln!("  Kinds:      {kind_counts:?}");
    eprintln!(
        "  Files:      {}",
        chunks
            .iter()
            .map(|c| &c.file_path)
            .collect::<std::collections::HashSet<_>>()
            .len()
    );

    assert!(!chunks.is_empty(), "should find chunks in Go server");
    assert!(elapsed.as_millis() < 10000, "should complete in under 10s");
}

#[test]
fn bench_index_and_search_generated_workspace() {
    const FILES: usize = 128;
    const SAMPLES: usize = 5;
    let workspace = tempfile::tempdir().unwrap();
    for file in 0..FILES {
        let symbol = if file == 73 {
            "sentinelprobe"
        } else {
            "record"
        };
        let source = format!(
            "pub fn {symbol}() -> usize {{ {file} }}\npub fn helper() -> usize {{ {file} + 1 }}\n"
        );
        std::fs::write(workspace.path().join(format!("file_{file:03}.rs")), source).unwrap();
    }

    let mut index_samples = Vec::with_capacity(SAMPLES);
    let mut search_samples = Vec::with_capacity(SAMPLES);
    for sample in 0..=SAMPLES {
        let mut index = IncrementalIndexer::new(workspace.path());
        let start = Instant::now();
        let stats = index.full_index().unwrap();
        let index_elapsed = start.elapsed();
        assert_eq!(stats.files_indexed, FILES);
        assert!(stats.chunks_indexed >= FILES * 2);
        assert_eq!(index.chunk_count(), stats.chunks_indexed);

        let start = Instant::now();
        let hits = index.search("sentinelprobe", 10);
        let search_elapsed = start.elapsed();
        assert!(!hits.is_empty());
        assert_eq!(hits[0].0.name.as_deref(), Some("sentinelprobe"));
        assert!(hits.iter().all(|(chunk, score)| {
            chunk.file_path == "file_073.rs" && score.is_finite() && *score > 0.0
        }));
        let common = index.search("record", 10);
        assert_eq!(common.len(), 10);
        assert!(common.windows(2).all(|pair| pair[0].1 >= pair[1].1));
        assert!(index.search("absenttoken", 10).is_empty());

        if sample != 0 {
            index_samples.push(index_elapsed);
            search_samples.push(search_elapsed);
        }
    }

    // Первый прогон служит прогревом. Временные показатели информационные.
    for (name, mut samples) in [
        ("index/128-files", index_samples),
        ("bm25/rare-symbol", search_samples),
    ] {
        samples.sort_unstable();
        eprintln!(
            "{name}: median={:?}, min={:?}, max={:?}, samples={SAMPLES}",
            samples[SAMPLES / 2],
            samples[0],
            samples[SAMPLES - 1]
        );
    }
}
