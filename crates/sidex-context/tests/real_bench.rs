use sidex_context::bm25::Bm25Index;
use sidex_context::{chunk_directory, Chunk, ChunkKind, IncrementalIndexer};
use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

#[test]
fn bench_chunk_sidex_agent_crate() {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("sidex-agent");

    assert!(
        crate_dir.is_dir(),
        "sidex-agent benchmark fixture is missing"
    );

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
    assert!(chunks.iter().any(|chunk| chunk.language == "rust"));
    // В debug-профиле проверяем корректность, а лимит времени применяем к release.
    if !cfg!(debug_assertions) {
        assert!(elapsed.as_millis() < 5000, "should complete in under 5s");
    }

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

    assert!(
        server_dir.is_dir(),
        "Go server benchmark fixture is missing"
    );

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
    assert!(chunks.iter().any(|chunk| chunk.language == "go"));
    for chunk in &chunks {
        assert!(!chunk.content.is_empty());
        assert!(!chunk.content_hash.is_empty());
        assert!(chunk.start_line <= chunk.end_line);
    }
    if !cfg!(debug_assertions) {
        assert!(elapsed.as_millis() < 10000, "should complete in under 10s");
    }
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

#[test]
fn bench_bm25_replace_file() {
    const FILES: usize = 128;
    const CHUNKS_PER_FILE: usize = 16;
    const REPLACED_FILE: usize = 73;
    const SAMPLES: usize = 5;

    // Синтетические чанки изолируют стоимость BM25 от парсинга и файловой системы.
    let make_chunks = |file: usize, marker: &str| {
        (0..CHUNKS_PER_FILE)
            .map(|symbol| {
                let name = format!("{marker}_{symbol:02}");
                let id = format!("{file:03}-{name}");
                Chunk {
                    id: id.clone(),
                    file_path: format!("module_{file:03}.rs"),
                    start_line: symbol + 1,
                    end_line: symbol + 1,
                    kind: ChunkKind::Function,
                    content: format!("pub fn {name}() -> usize {{ {file} + {symbol} }}"),
                    content_hash: id,
                    language: "rust".to_owned(),
                    name: Some(name),
                    parent_name: None,
                    signature: None,
                }
            })
            .collect::<Vec<_>>()
    };
    let original: Vec<_> = (0..FILES)
        .flat_map(|file| {
            let marker = if file == REPLACED_FILE {
                "staleprobe"
            } else {
                "recordprobe"
            };
            make_chunks(file, marker)
        })
        .collect();
    let replacement = make_chunks(REPLACED_FILE, "freshprobe");
    let file_path = format!("module_{REPLACED_FILE:03}.rs");
    let expected = Bm25Index::build(
        original
            .iter()
            .filter(|chunk| chunk.file_path != file_path)
            .chain(&replacement)
            .cloned()
            .collect(),
    );
    let mut removal_samples = Vec::with_capacity(SAMPLES);
    let mut addition_samples = Vec::with_capacity(SAMPLES);

    for sample in 0..=SAMPLES {
        let mut index = Bm25Index::build(original.clone());
        let new_chunks = replacement.clone();
        assert_eq!(
            index.search("staleprobe", CHUNKS_PER_FILE).len(),
            CHUNKS_PER_FILE
        );

        let start = Instant::now();
        index.remove_file(&file_path);
        let removal = start.elapsed();
        assert_eq!(index.chunk_count(), (FILES - 1) * CHUNKS_PER_FILE);
        assert!(index.search("staleprobe", CHUNKS_PER_FILE).is_empty());

        let start = Instant::now();
        index.add_chunks(new_chunks);
        let addition = start.elapsed();
        assert_eq!(index.chunk_count(), FILES * CHUNKS_PER_FILE);
        assert!(index.search("staleprobe", CHUNKS_PER_FILE).is_empty());
        let fresh = index.search("freshprobe", CHUNKS_PER_FILE + 1);
        assert_eq!(fresh.len(), CHUNKS_PER_FILE);
        assert!(fresh.iter().all(|(chunk, score)| {
            chunk.file_path == file_path && score.is_finite() && *score > 0.0
        }));

        // Результаты и оценки после обновления должны совпадать с полной перестройкой.
        for query in ["freshprobe", "recordprobe", "module_073", "absentprobe"] {
            let actual: Vec<_> = index
                .search(query, 32)
                .into_iter()
                .map(|(chunk, score)| (&chunk.id, score))
                .collect();
            let reference: Vec<_> = expected
                .search(query, 32)
                .into_iter()
                .map(|(chunk, score)| (&chunk.id, score))
                .collect();
            assert_eq!(actual, reference, "query: {query}");
        }

        if sample != 0 {
            removal_samples.push(removal);
            addition_samples.push(addition);
        }
    }

    for (name, mut samples) in [
        ("bm25/remove-file/2048-chunks", removal_samples),
        ("bm25/add-file/16-chunks", addition_samples),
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
