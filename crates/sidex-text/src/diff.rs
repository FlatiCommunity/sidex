//! Text diff algorithms (Myers-style) for computing minimal edit distances.
//!
//! Provides both character-level (`compute_diff`) and line-level
//! (`compute_line_diff`) diff operations, similar to the diff engine backing
//! Monaco's inline-diff and merge-editor views.

use serde::{Deserialize, Serialize};
use similar::algorithms::{myers, Capture, Replace};
use similar::DiffTag;

/// A contiguous block of changes between two texts.
///
/// Describes that `original[original_start .. original_start + original_length]`
/// should be replaced by `modified[modified_start .. modified_start + modified_length]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffChange {
    /// Start index in the original text (line or char, depending on context).
    pub original_start: usize,
    /// Number of elements removed from the original.
    pub original_length: usize,
    /// Start index in the modified text.
    pub modified_start: usize,
    /// Number of elements inserted into the modified text.
    pub modified_length: usize,
}

/// A single line-level diff entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LineDiff {
    /// The line is unchanged.
    Equal(String),
    /// The line was added in the modified version.
    Added(String),
    /// The line was removed from the original.
    Removed(String),
    /// The line was modified (old, new).
    Modified(String, String),
}

/// Native diff algorithm; `advanced` is the existing Monaco settings value.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffAlgorithm {
    Legacy,
    #[default]
    #[serde(alias = "advanced")]
    Optimized,
}

/// The legacy trace is deliberately bounded to avoid exhausting editor memory.
const LEGACY_WORKING_MEMORY_LIMIT: usize = 64 * 1024 * 1024;

fn legacy_myers_diff<T: PartialEq>(old: &[T], new: &[T]) -> Result<Vec<DiffChange>, &'static str> {
    let (n, m) = (old.len(), new.len());
    let max = n.checked_add(m).ok_or("legacy diff size overflow")?;
    if max == 0 {
        return Ok(Vec::new());
    }
    let width = max
        .checked_mul(2)
        .and_then(|v| v.checked_add(1))
        .ok_or("legacy diff size overflow")?;
    let row_bytes = width
        .checked_mul(std::mem::size_of::<usize>())
        .ok_or("legacy diff size overflow")?;
    let max_rows = LEGACY_WORKING_MEMORY_LIMIT / row_bytes;
    if max_rows < 2 {
        return Err("legacy diff memory limit exceeded; use the advanced algorithm");
    }
    let mut v = vec![0usize; width];
    let mut trace = Vec::new();
    let offset = isize::try_from(max).map_err(|_| "legacy diff size overflow")?;

    'search: for d in 0..=offset {
        if trace.len() + 1 >= max_rows {
            return Err("legacy diff memory limit exceeded; use the advanced algorithm");
        }
        trace.push(v.clone());
        for k in (-d..=d).step_by(2) {
            let idx = usize::try_from(k + offset).unwrap();
            let mut x = if k == -d || (k != d && v[idx - 1] < v[idx + 1]) {
                v[idx + 1]
            } else {
                v[idx - 1] + 1
            };
            let mut y = usize::try_from(isize::try_from(x).unwrap() - k).unwrap();
            while x < n && y < m && old[x] == new[y] {
                x += 1;
                y += 1;
            }
            v[idx] = x;
            if x >= n && y >= m {
                break 'search;
            }
        }
    }

    let mut changes = Vec::new();
    let (mut x, mut y) = (n, m);
    for (d, row) in trace.iter().enumerate().skip(1).rev() {
        let d = isize::try_from(d).unwrap();
        let k = isize::try_from(x).unwrap() - isize::try_from(y).unwrap();
        let idx = usize::try_from(k + offset).unwrap();
        let prev_k = if k == -d || (k != d && row[idx - 1] < row[idx + 1]) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = row[usize::try_from(prev_k + offset).unwrap()];
        let prev_y = usize::try_from(isize::try_from(prev_x).unwrap() - prev_k).unwrap();
        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
        }
        changes.push(DiffChange {
            original_start: prev_x,
            original_length: x - prev_x,
            modified_start: prev_y,
            modified_length: y - prev_y,
        });
        (x, y) = (prev_x, prev_y);
    }
    changes.reverse();
    Ok(merge_adjacent_changes(&changes))
}

fn diff_with_algorithm<T: PartialEq>(
    old: &[T],
    new: &[T],
    algorithm: DiffAlgorithm,
) -> Result<Vec<DiffChange>, &'static str> {
    match algorithm {
        DiffAlgorithm::Legacy => legacy_myers_diff(old, new),
        DiffAlgorithm::Optimized => Ok(myers_diff(old, new)),
    }
}

// ── Myers diff on generic slices ─────────────────────────────────────

/// Core Myers diff on slices of equatable items.
///
/// Returns a list of `DiffChange` blocks. Equal runs are not represented
/// explicitly — only the changed regions are returned.
fn myers_diff<T: PartialEq>(old: &[T], new: &[T]) -> Vec<DiffChange> {
    // Divide-and-conquer Myers сохраняет линейный объём рабочих векторов,
    // исключая накопление полной истории диагоналей при больших изменениях.
    let mut capture = Replace::new(Capture::new());
    myers::diff(&mut capture, old, 0..old.len(), new, 0..new.len())
        .expect("infallible diff capture");
    let changes: Vec<_> = capture
        .into_inner()
        .into_ops()
        .iter()
        .filter_map(|op| {
            let (tag, old, new) = op.as_tag_tuple();
            (tag != DiffTag::Equal).then_some(DiffChange {
                original_start: old.start,
                original_length: old.len(),
                modified_start: new.start,
                modified_length: new.len(),
            })
        })
        .collect();
    merge_adjacent_changes(&changes)
}

/// Merge adjacent/overlapping diff changes into combined blocks.
fn merge_adjacent_changes(changes: &[DiffChange]) -> Vec<DiffChange> {
    if changes.is_empty() {
        return Vec::new();
    }

    let mut merged = Vec::new();
    let mut current = changes[0].clone();

    for c in &changes[1..] {
        let current_orig_end = current.original_start + current.original_length;
        let current_mod_end = current.modified_start + current.modified_length;

        if c.original_start <= current_orig_end && c.modified_start <= current_mod_end {
            let new_orig_end = (c.original_start + c.original_length).max(current_orig_end);
            let new_mod_end = (c.modified_start + c.modified_length).max(current_mod_end);
            current.original_length = new_orig_end - current.original_start;
            current.modified_length = new_mod_end - current.modified_start;
        } else {
            merged.push(current);
            current = c.clone();
        }
    }
    merged.push(current);
    merged
}

// ── Public API ───────────────────────────────────────────────────────

/// Computes character-level diff changes between two strings using the
/// Myers diff algorithm.
pub fn compute_diff(original: &str, modified: &str) -> Vec<DiffChange> {
    let old_chars: Vec<char> = original.chars().collect();
    let new_chars: Vec<char> = modified.chars().collect();
    myers_diff(&old_chars, &new_chars)
}

pub fn compute_diff_with_algorithm(
    original: &str,
    modified: &str,
    algorithm: DiffAlgorithm,
) -> Result<Vec<DiffChange>, &'static str> {
    let old: Vec<char> = original.chars().collect();
    let new: Vec<char> = modified.chars().collect();
    diff_with_algorithm(&old, &new, algorithm)
}

/// Computes line-level diff changes between two sets of lines.
pub fn compute_line_diff(original: &[&str], modified: &[&str]) -> Vec<LineDiff> {
    line_diff_from_changes(original, modified, &myers_diff(original, modified))
}

pub fn compute_line_diff_with_algorithm(
    original: &[&str],
    modified: &[&str],
    algorithm: DiffAlgorithm,
) -> Result<Vec<LineDiff>, &'static str> {
    let changes = diff_with_algorithm(original, modified, algorithm)?;
    Ok(line_diff_from_changes(original, modified, &changes))
}

fn line_diff_from_changes(
    original: &[&str],
    modified: &[&str],
    changes: &[DiffChange],
) -> Vec<LineDiff> {
    let mut result = Vec::new();
    let mut orig_idx: usize = 0;
    let mut mod_idx: usize = 0;

    for change in changes {
        // Equal lines before this change
        while orig_idx < change.original_start && mod_idx < change.modified_start {
            result.push(LineDiff::Equal(original[orig_idx].to_string()));
            orig_idx += 1;
            mod_idx += 1;
        }

        let removed = change.original_length;
        let added = change.modified_length;
        let common = removed.min(added);

        for i in 0..common {
            result.push(LineDiff::Modified(
                original[change.original_start + i].to_string(),
                modified[change.modified_start + i].to_string(),
            ));
        }
        for i in common..removed {
            result.push(LineDiff::Removed(
                original[change.original_start + i].to_string(),
            ));
        }
        for i in common..added {
            result.push(LineDiff::Added(
                modified[change.modified_start + i].to_string(),
            ));
        }

        orig_idx = change.original_start + removed;
        mod_idx = change.modified_start + added;
    }

    // Trailing equal lines
    while orig_idx < original.len() && mod_idx < modified.len() {
        result.push(LineDiff::Equal(original[orig_idx].to_string()));
        orig_idx += 1;
        mod_idx += 1;
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── compute_diff (character-level) ───────────────────────────────

    #[test]
    fn diff_identical() {
        let changes = compute_diff("hello", "hello");
        assert!(changes.is_empty());
    }

    #[test]
    fn diff_empty_to_text() {
        let changes = compute_diff("", "hello");
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].original_start, 0);
        assert_eq!(changes[0].original_length, 0);
        assert_eq!(changes[0].modified_start, 0);
        assert_eq!(changes[0].modified_length, 5);
    }

    #[test]
    fn diff_text_to_empty() {
        let changes = compute_diff("hello", "");
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].original_start, 0);
        assert_eq!(changes[0].original_length, 5);
        assert_eq!(changes[0].modified_length, 0);
    }

    #[test]
    fn diff_insertion() {
        let changes = compute_diff("ac", "abc");
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].original_start, 1);
        assert_eq!(changes[0].original_length, 0);
        assert_eq!(changes[0].modified_start, 1);
        assert_eq!(changes[0].modified_length, 1);
    }

    #[test]
    fn diff_deletion() {
        let changes = compute_diff("abc", "ac");
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].original_start, 1);
        assert_eq!(changes[0].original_length, 1);
        assert_eq!(changes[0].modified_start, 1);
        assert_eq!(changes[0].modified_length, 0);
    }

    #[test]
    fn diff_replacement() {
        let changes = compute_diff("abc", "aXc");
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].original_start, 1);
        assert_eq!(changes[0].original_length, 1);
        assert_eq!(changes[0].modified_start, 1);
        assert_eq!(changes[0].modified_length, 1);
    }

    #[test]
    fn diff_both_empty() {
        let changes = compute_diff("", "");
        assert!(changes.is_empty());
    }

    #[test]
    fn diff_complex() {
        let changes = compute_diff("abcdef", "abXdeYf");
        // c→X and insert Y after e
        assert!(!changes.is_empty());
        // Just verify the total edit distance is reasonable
        let total_orig: usize = changes.iter().map(|c| c.original_length).sum();
        let total_mod: usize = changes.iter().map(|c| c.modified_length).sum();
        assert!(total_orig <= 3);
        assert!(total_mod <= 3);
    }

    // ── compute_line_diff ────────────────────────────────────────────

    #[test]
    fn line_diff_identical() {
        let orig = vec!["a", "b", "c"];
        let modi = vec!["a", "b", "c"];
        let diff = compute_line_diff(&orig, &modi);
        assert_eq!(diff.len(), 3);
        assert!(diff.iter().all(|d| matches!(d, LineDiff::Equal(_))));
    }

    #[test]
    fn line_diff_added() {
        let orig: Vec<&str> = vec!["a", "c"];
        let modi: Vec<&str> = vec!["a", "b", "c"];
        let diff = compute_line_diff(&orig, &modi);
        assert!(diff.contains(&LineDiff::Equal("a".into())));
        assert!(diff.contains(&LineDiff::Equal("c".into())));
        let has_added = diff
            .iter()
            .any(|d| matches!(d, LineDiff::Added(s) if s == "b"));
        assert!(has_added);
    }

    #[test]
    fn line_diff_removed() {
        let orig: Vec<&str> = vec!["a", "b", "c"];
        let modi: Vec<&str> = vec!["a", "c"];
        let diff = compute_line_diff(&orig, &modi);
        let has_removed = diff
            .iter()
            .any(|d| matches!(d, LineDiff::Removed(s) if s == "b"));
        assert!(has_removed);
    }

    #[test]
    fn line_diff_modified() {
        let orig: Vec<&str> = vec!["a", "b", "c"];
        let modi: Vec<&str> = vec!["a", "B", "c"];
        let diff = compute_line_diff(&orig, &modi);
        let has_modified = diff
            .iter()
            .any(|d| matches!(d, LineDiff::Modified(old, new) if old == "b" && new == "B"));
        assert!(has_modified);
    }

    #[test]
    fn line_diff_empty_to_lines() {
        let orig: Vec<&str> = vec![];
        let modi: Vec<&str> = vec!["a", "b"];
        let diff = compute_line_diff(&orig, &modi);
        assert_eq!(diff.len(), 2);
        assert!(diff.iter().all(|d| matches!(d, LineDiff::Added(_))));
    }

    #[test]
    fn line_diff_lines_to_empty() {
        let orig: Vec<&str> = vec!["a", "b"];
        let modi: Vec<&str> = vec![];
        let diff = compute_line_diff(&orig, &modi);
        assert_eq!(diff.len(), 2);
        assert!(diff.iter().all(|d| matches!(d, LineDiff::Removed(_))));
    }

    #[test]
    fn line_diff_complete_replacement() {
        let orig: Vec<&str> = vec!["a", "b"];
        let modi: Vec<&str> = vec!["x", "y"];
        let diff = compute_line_diff(&orig, &modi);
        assert_eq!(diff.len(), 2);
        assert!(diff.iter().all(|d| matches!(d, LineDiff::Modified(_, _))));
    }

    #[test]
    fn line_diff_large_complete_replacement() {
        let old = vec!["old"; 4_096];
        let new = vec!["new"; 4_096];
        let diff = compute_line_diff(&old, &new);
        assert_eq!(diff.len(), old.len());
        assert!(diff.iter().all(|entry| {
            matches!(entry, LineDiff::Modified(before, after) if before == "old" && after == "new")
        }));
    }

    #[test]
    fn legacy_budget_and_algorithm_selection() {
        let old = vec!["old"; 4_096];
        let new = vec!["new"; 4_096];
        assert!(compute_line_diff_with_algorithm(&old, &new, DiffAlgorithm::Legacy).is_err());
        assert_eq!(
            compute_line_diff_with_algorithm(&old, &new, DiffAlgorithm::Optimized)
                .unwrap()
                .len(),
            old.len()
        );
        assert_eq!(
            serde_json::from_str::<DiffAlgorithm>("\"advanced\"").unwrap(),
            DiffAlgorithm::Optimized
        );
        assert_eq!(
            serde_json::from_str::<DiffAlgorithm>("\"legacy\"").unwrap(),
            DiffAlgorithm::Legacy
        );
    }

    #[test]
    fn diff_reconstructs_small_sequences_with_minimal_edit_distance() {
        let inputs: Vec<Vec<char>> = (0..=5)
            .flat_map(|len| {
                (0..(1 << len)).map(move |bits| {
                    (0..len)
                        .map(|index| {
                            if bits & (1 << index) == 0 {
                                'a'
                            } else {
                                '\u{03b2}'
                            }
                        })
                        .collect()
                })
            })
            .collect();
        for old in &inputs {
            for new in &inputs {
                for algorithm in [DiffAlgorithm::Legacy, DiffAlgorithm::Optimized] {
                    let changes = diff_with_algorithm(old, new, algorithm).unwrap();
                    let mut reconstructed = Vec::new();
                    let mut old_pos = 0;
                    let mut new_pos = 0;
                    let mut distance = 0;
                    for change in changes {
                        assert_eq!(
                            &old[old_pos..change.original_start],
                            &new[new_pos..change.modified_start],
                            "old={old:?}, new={new:?}, change={change:?}"
                        );
                        reconstructed.extend_from_slice(&old[old_pos..change.original_start]);
                        new_pos = change.modified_start + change.modified_length;
                        old_pos = change.original_start + change.original_length;
                        reconstructed.extend_from_slice(&new[change.modified_start..new_pos]);
                        distance += change.original_length + change.modified_length;
                    }
                    reconstructed.extend_from_slice(&old[old_pos..]);
                    assert_eq!(&reconstructed, new);

                    // Независимое динамическое программирование для расстояния insert/delete.
                    let mut row: Vec<usize> = (0..=new.len()).collect();
                    for (i, a) in old.iter().enumerate() {
                        let mut diagonal = row[0];
                        row[0] = i + 1;
                        for (j, b) in new.iter().enumerate() {
                            let above = row[j + 1];
                            row[j + 1] = if a == b {
                                diagonal
                            } else {
                                1 + above.min(row[j])
                            };
                            diagonal = above;
                        }
                    }
                    assert_eq!(
                        distance,
                        row[new.len()],
                        "old={old:?}, new={new:?}, algorithm={algorithm:?}"
                    );
                }
            }
        }
    }

    // ── merge_adjacent_changes ───────────────────────────────────────

    #[test]
    fn merge_adjacent() {
        let changes = vec![
            DiffChange {
                original_start: 0,
                original_length: 1,
                modified_start: 0,
                modified_length: 0,
            },
            DiffChange {
                original_start: 1,
                original_length: 1,
                modified_start: 0,
                modified_length: 0,
            },
        ];
        let merged = merge_adjacent_changes(&changes);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].original_start, 0);
        assert_eq!(merged[0].original_length, 2);
    }

    #[test]
    fn merge_non_adjacent() {
        let changes = vec![
            DiffChange {
                original_start: 0,
                original_length: 1,
                modified_start: 0,
                modified_length: 1,
            },
            DiffChange {
                original_start: 5,
                original_length: 1,
                modified_start: 5,
                modified_length: 1,
            },
        ];
        let merged = merge_adjacent_changes(&changes);
        assert_eq!(merged.len(), 2);
    }
}
