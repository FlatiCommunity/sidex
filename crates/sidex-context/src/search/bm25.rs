use std::collections::HashMap;

use crate::chunker::{Chunk, ChunkKind};

/// BM25 parameters.
const K1: f64 = 1.2;
const B: f64 = 0.75;

/// Hard cap on total chunks to prevent unbounded memory growth.
const MAX_CHUNKS: usize = 50_000;

/// In-memory BM25 index for keyword search over chunks.
#[derive(Debug)]
pub struct Bm25Index {
    /// `chunk_id` → Chunk reference index
    chunks: Vec<Chunk>,
    /// term → list of (`chunk_index`, `term_frequency`)
    inverted: HashMap<String, Vec<(usize, f64)>>,
    /// Длины документов в тех же токенах, которые используются в postings.
    doc_lengths: Vec<usize>,
    /// Average document length (in tokens)
    avg_dl: f64,
    /// Number of documents
    n: usize,
}

impl Default for Bm25Index {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(clippy::cast_precision_loss)]
impl Bm25Index {
    pub fn new() -> Self {
        Self {
            chunks: Vec::new(),
            inverted: HashMap::new(),
            doc_lengths: Vec::new(),
            avg_dl: 0.0,
            n: 0,
        }
    }

    pub fn build(chunks: Vec<Chunk>) -> Self {
        let mut chunks = chunks;
        if chunks.len() > MAX_CHUNKS {
            chunks.truncate(MAX_CHUNKS);
        }
        let n = chunks.len();
        if n == 0 {
            return Self::new();
        }

        let mut inverted: HashMap<String, Vec<(usize, f64)>> = HashMap::new();
        let mut doc_lengths = Vec::with_capacity(n);

        for (idx, chunk) in chunks.iter().enumerate() {
            let tokens = tokenize(
                &chunk.content,
                chunk.name.as_deref(),
                &chunk.file_path,
                &chunk.kind,
            );
            let doc_len = tokens.len();
            let effective_len = if matches!(chunk.kind, ChunkKind::Module | ChunkKind::Import) {
                doc_len.max(30)
            } else {
                doc_len
            };
            doc_lengths.push(effective_len);

            let mut term_freq: HashMap<String, usize> = HashMap::new();
            for token in &tokens {
                *term_freq.entry(token.clone()).or_default() += 1;
            }

            for (term, count) in term_freq {
                inverted.entry(term).or_default().push((idx, count as f64));
            }
        }

        let avg_dl = doc_lengths.iter().sum::<usize>() as f64 / n as f64;

        Self {
            chunks,
            inverted,
            doc_lengths,
            avg_dl,
            n,
        }
    }

    /// Search the index with a query string, returning (chunk, score) pairs
    /// sorted by relevance (highest first).
    pub fn search(&self, query: &str, limit: usize) -> Vec<(&Chunk, f64)> {
        if self.n == 0 || limit == 0 {
            return vec![];
        }

        let query_tokens = tokenize_query(query);
        let mut scores: HashMap<usize, f64> = HashMap::new();

        for token in &query_tokens {
            let Some(postings) = self.inverted.get(token) else {
                continue;
            };

            let df = postings.len() as f64;
            let idf = ((self.n as f64 - df + 0.5) / (df + 0.5) + 1.0).ln();

            for &(chunk_idx, tf) in postings {
                let doc_len = self.doc_lengths[chunk_idx] as f64;
                let numerator = tf * (K1 + 1.0);
                let denominator = tf + K1 * (1.0 - B + B * doc_len / self.avg_dl);
                let score = idf * numerator / denominator;

                *scores.entry(chunk_idx).or_default() += score;
            }
        }

        let mut results: Vec<(usize, f64)> = scores.into_iter().collect();
        let compare =
            |a: &(usize, f64), b: &(usize, f64)| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0));
        if results.len() > limit {
            results.select_nth_unstable_by(limit, compare);
            results.truncate(limit);
        }
        results.sort_unstable_by(compare);

        results
            .into_iter()
            .map(|(idx, score)| (&self.chunks[idx], score))
            .collect()
    }

    pub fn chunk_count(&self) -> usize {
        self.n
    }

    pub fn chunks(&self) -> &[Chunk] {
        &self.chunks
    }

    /// Remove all chunks for a given file and remap surviving postings.
    pub fn remove_file(&mut self, file_path: &str) {
        let had_any = self.chunks.iter().any(|c| c.file_path == file_path);
        if !had_any {
            return;
        }
        // Сохраняем порядок чанков и уже вычисленные частоты терминов.
        let mut remap = Vec::with_capacity(self.n);
        let mut next = 0;
        self.chunks.retain(|chunk| {
            let keep = chunk.file_path != file_path;
            remap.push(if keep {
                let index = next;
                next += 1;
                Some(index)
            } else {
                None
            });
            keep
        });
        let mut old_index = 0;
        self.doc_lengths.retain(|_| {
            let keep = remap[old_index].is_some();
            old_index += 1;
            keep
        });
        self.inverted.retain(|_, postings| {
            postings.retain_mut(|(index, _)| {
                if let Some(new_index) = remap[*index] {
                    *index = new_index;
                    true
                } else {
                    false
                }
            });
            !postings.is_empty()
        });
        self.n = self.chunks.len();
        self.avg_dl = if self.n == 0 {
            0.0
        } else {
            self.doc_lengths.iter().sum::<usize>() as f64 / self.n as f64
        };
    }

    /// Add new chunks incrementally without a full index rebuild.
    pub fn add_chunks(&mut self, new_chunks: Vec<Chunk>) {
        if new_chunks.is_empty() {
            return;
        }

        // Enforce cap
        let room = MAX_CHUNKS.saturating_sub(self.chunks.len());
        if room == 0 {
            return;
        }
        let new_chunks: Vec<Chunk> = if new_chunks.len() > room {
            new_chunks.into_iter().take(room).collect()
        } else {
            new_chunks
        };

        let base = self.chunks.len();

        for (offset, chunk) in new_chunks.iter().enumerate() {
            let idx = base + offset;
            let tokens = tokenize(
                &chunk.content,
                chunk.name.as_deref(),
                &chunk.file_path,
                &chunk.kind,
            );
            let doc_len = tokens.len();
            let effective_len = if matches!(chunk.kind, ChunkKind::Module | ChunkKind::Import) {
                doc_len.max(30)
            } else {
                doc_len
            };
            self.doc_lengths.push(effective_len);

            let mut term_freq: HashMap<String, usize> = HashMap::new();
            for token in &tokens {
                *term_freq.entry(token.clone()).or_default() += 1;
            }

            for (term, count) in term_freq {
                self.inverted
                    .entry(term)
                    .or_default()
                    .push((idx, count as f64));
            }
        }

        self.chunks.extend(new_chunks);
        self.n = self.chunks.len();
        if self.n > 0 {
            let total_len: usize = self.doc_lengths.iter().sum();
            self.avg_dl = total_len as f64 / self.n as f64;
        }
    }
}

fn tokenize(content: &str, name: Option<&str>, file_path: &str, kind: &ChunkKind) -> Vec<String> {
    let mut tokens = Vec::new();

    for word in content.split(|c: char| !c.is_alphanumeric() && c != '_') {
        if word.len() >= 2 {
            tokens.push(word.to_lowercase());
            split_camel_snake(word, &mut tokens);
        }
    }

    let is_definition = !matches!(kind, ChunkKind::Module | ChunkKind::Import);

    if is_definition {
        if let Some(name) = name {
            let n = name.to_lowercase();
            split_camel_snake(name, &mut tokens);
            tokens.push(n.clone());
            tokens.push(n.clone());
            tokens.push(n);
        }
    }

    if is_definition {
        for part in file_path.split(['/', '\\']) {
            // Имя файла тоже несёт смысл: git.rs и shell.rs должны участвовать в поиске.
            let stem = part.rsplit_once('.').map_or(part, |(stem, _)| stem);
            if stem.len() >= 2 {
                tokens.push(stem.to_lowercase());
                split_camel_snake(stem, &mut tokens);
                if stem != part {
                    // Имя файла, как и имя символа, является сильным сигналом релевантности.
                    tokens.push(stem.to_lowercase());
                    tokens.push(stem.to_lowercase());
                }
            }
        }
    }

    tokens
}

fn tokenize_query(query: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for word in query.split(|c: char| !c.is_alphanumeric() && c != '_') {
        let w = word.to_lowercase();
        if w.len() >= 2 {
            tokens.push(w.clone());
            split_camel_snake(word, &mut tokens);
        }
    }
    tokens
}

fn split_camel_snake(word: &str, out: &mut Vec<String>) {
    for part in word.split('_') {
        if part != word && part.len() >= 2 {
            out.push(part.to_lowercase());
        }
        if !part.bytes().any(|b| b.is_ascii_uppercase()) {
            continue;
        }
        let mut chars = part.char_indices().peekable();
        let Some((_, mut previous)) = chars.next() else {
            continue;
        };
        let mut start = 0;
        while let Some((index, current)) = chars.next() {
            // HTTPServer → HTTP + Server; getHTTPServer → get + HTTP + Server.
            let acronym_end = previous.is_ascii_uppercase()
                && chars
                    .peek()
                    .is_some_and(|(_, next)| next.is_ascii_lowercase());
            if current.is_ascii_uppercase() && (!previous.is_ascii_uppercase() || acronym_end) {
                let token = &part[start..index];
                if token.len() >= 2 {
                    out.push(token.to_lowercase());
                }
                start = index;
            }
            previous = current;
        }
        if start > 0 && part.len() - start >= 2 {
            out.push(part[start..].to_lowercase());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunker::{Chunk, ChunkKind};

    fn make_chunk(name: &str, content: &str, file: &str) -> Chunk {
        Chunk {
            id: format!("id-{name}"),
            file_path: file.to_string(),
            start_line: 1,
            end_line: content.lines().count(),
            kind: ChunkKind::Function,
            name: Some(name.to_string()),
            language: "rust".to_string(),
            content: content.to_string(),
            content_hash: format!("hash-{name}"),
            parent_name: None,
            signature: Some(format!("fn {name}()")),
        }
    }

    #[test]
    fn test_basic_search() {
        let chunks = vec![
            make_chunk(
                "parse_json",
                "fn parse_json(data: &str) -> Value { serde_json::from_str(data) }",
                "src/parser.rs",
            ),
            make_chunk(
                "render_html",
                "fn render_html(template: &str) -> String { format!(\"<div>{}</div>\", template) }",
                "src/renderer.rs",
            ),
            make_chunk(
                "connect_database",
                "fn connect_database(url: &str) -> Connection { Database::connect(url) }",
                "src/db.rs",
            ),
        ];

        let index = Bm25Index::build(chunks);
        let results = index.search("parse json data", 10);

        assert!(!results.is_empty());
        assert_eq!(results[0].0.name.as_deref(), Some("parse_json"));
    }

    #[test]
    fn test_camel_case_search() {
        let chunks = vec![
            make_chunk("getUserById", "function getUserById(id) { return db.query('SELECT * FROM users WHERE id = ?', id) }", "src/users.js"),
            make_chunk("createOrder", "function createOrder(items) { return db.insert('orders', items) }", "src/orders.js"),
        ];

        let index = Bm25Index::build(chunks);
        let results = index.search("user id", 10);
        assert!(!results.is_empty());
        assert_eq!(results[0].0.name.as_deref(), Some("getUserById"));
    }

    #[test]
    fn test_empty_index() {
        let index = Bm25Index::new();
        let results = index.search("anything", 10);
        assert!(results.is_empty());
    }

    #[test]
    fn test_file_path_boosts() {
        let chunks = vec![
            make_chunk(
                "handler",
                "fn handler() { process_auth() }",
                "src/auth/handler.rs",
            ),
            make_chunk(
                "handler2",
                "fn handler2() { process_payment() }",
                "src/payment/handler.rs",
            ),
        ];

        let index = Bm25Index::build(chunks);
        let results = index.search("auth handler", 10);
        assert!(!results.is_empty());
        assert!(results[0].0.file_path.contains("auth"));
    }

    #[test]
    fn test_path_tokens_are_platform_independent() {
        let unix = tokenize(
            "fn run() {}",
            Some("run"),
            "src/tools/git.rs",
            &ChunkKind::Function,
        );
        let windows = tokenize(
            "fn run() {}",
            Some("run"),
            r"src\tools\git.rs",
            &ChunkKind::Function,
        );
        assert_eq!(unix, windows);
        assert!(unix.contains(&"tools".to_string()));
        assert!(unix.contains(&"git".to_string()));
    }

    #[test]
    fn test_incremental_scores_match_full_build() {
        let chunks = vec![
            make_chunk("parse_json", "fn parse_json() {}", "src/parser.rs"),
            make_chunk(
                "render",
                "fn render() { parse_json(); }",
                r"src\renderer.rs",
            ),
            make_chunk("parse_csv", "fn parse_csv() {}", "src/parser.rs"),
        ];
        let full = Bm25Index::build(chunks.clone());
        let mut incremental = Bm25Index::build(vec![chunks[0].clone()]);
        incremental.add_chunks(chunks[1..].to_vec());
        for query in ["parse", "json", "parser", "render"] {
            let expected: Vec<_> = full
                .search(query, 10)
                .into_iter()
                .map(|(c, s)| (&c.id, s))
                .collect();
            let actual: Vec<_> = incremental
                .search(query, 10)
                .into_iter()
                .map(|(c, s)| (&c.id, s))
                .collect();
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn test_remove_and_add() {
        let chunks = vec![
            make_chunk("foo", "fn foo() {}", "a.rs"),
            make_chunk("bar", "fn bar() {}", "b.rs"),
        ];

        let mut index = Bm25Index::build(chunks);
        assert_eq!(index.chunk_count(), 2);

        index.remove_file("a.rs");
        assert_eq!(index.chunk_count(), 1);

        let results = index.search("foo", 10);
        assert!(results.is_empty());

        index.add_chunks(vec![make_chunk("baz", "fn baz() {}", "c.rs")]);
        assert_eq!(index.chunk_count(), 2);
    }

    #[test]
    fn test_removal_and_top_k_match_rebuild() {
        let chunks = vec![
            make_chunk("first", "fn first() { shared(); }", "a.rs"),
            make_chunk("second", "fn second() { shared(); }", "b.rs"),
            make_chunk("third", "fn third() { shared(); shared(); }", "a.rs"),
            make_chunk("fourth", "fn fourth() { shared(); }", "c.rs"),
        ];
        let mut index = Bm25Index::build(chunks.clone());
        index.remove_file("a.rs");
        index.remove_file("missing.rs");
        let full = Bm25Index::build(vec![chunks[1].clone(), chunks[3].clone()]);
        for limit in 0..=3 {
            let actual: Vec<_> = index
                .search("shared", limit)
                .into_iter()
                .map(|(chunk, score)| (&chunk.id, score))
                .collect();
            let expected: Vec<_> = full
                .search("shared", limit)
                .into_iter()
                .map(|(chunk, score)| (&chunk.id, score))
                .collect();
            assert_eq!(actual, expected);
        }
        assert!(index.search("first third", 10).is_empty());
        index.remove_file("b.rs");
        index.remove_file("c.rs");
        assert_eq!(index.chunk_count(), 0);
        index.add_chunks(vec![chunks[0].clone()]);
        assert_eq!(index.search("first", 1).len(), 1);
    }

    #[test]
    fn test_identifier_query_tokenization_normalizes_case_and_splits_acronyms() {
        assert_eq!(tokenize_query("getUser"), vec!["getuser", "get", "user"]);
        assert_eq!(
            tokenize_query("HTTP_SERVER"),
            vec!["http_server", "http", "server"]
        );
        let index = Bm25Index::build(vec![make_chunk("HTTP_SERVER", "", "src/lib.rs")]);
        assert_eq!(index.search("server", 1).len(), 1);
        assert_eq!(
            tokenize_query("getHTTPServer"),
            vec!["gethttpserver", "get", "http", "server"]
        );
        assert_eq!(
            tokenize_query("getUser_ID"),
            vec!["getuser_id", "getuser", "get", "user", "id"]
        );
        assert_eq!(
            tokenize_query("HTTPServer"),
            vec!["httpserver", "http", "server"]
        );
        let index = Bm25Index::build(vec![
            make_chunk("getHTTPServer", "fn getHTTPServer() {}", "src/network.rs"),
            make_chunk("unrelated", "fn unrelated() { server(); }", "src/lib.rs"),
        ]);
        assert_eq!(
            index.search("http server", 1)[0].0.name.as_deref(),
            Some("getHTTPServer")
        );
    }

    #[test]
    fn top_k_is_the_prefix_of_complete_ranked_results() {
        let chunks = (0..100)
            .map(|i| {
                make_chunk(
                    &format!("entry{i}"),
                    &"shared ".repeat(i % 7 + 1),
                    "src/lib.rs",
                )
            })
            .collect();
        let index = Bm25Index::build(chunks);
        let full = index.search("shared", usize::MAX);
        for limit in [0, 1, 2, 10, 25, 99, 100, 101] {
            let actual: Vec<_> = index
                .search("shared", limit)
                .into_iter()
                .map(|(chunk, score)| (&chunk.id, score))
                .collect();
            let expected: Vec<_> = full
                .iter()
                .take(limit)
                .map(|(chunk, score)| (&chunk.id, *score))
                .collect();
            assert_eq!(actual, expected);
        }
    }
}
