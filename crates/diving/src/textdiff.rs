//! A unified diff of two small texts, line by line, for `diving setup
//! --dry-run`: what would change in a settings file.

/// The lines of `before` and `after` that differ, as a unified diff with
/// `context` unchanged lines around each change. Empty if they are equal.
/// Texts with more than [`MAX_LINES`] lines are not compared line by line:
/// all of `before` is shown removed and all of `after` added.
pub fn unified(before: &str, after: &str, label: &str, context: usize) -> String {
    if before == after {
        return String::new();
    }
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    let ops = if a.len() > MAX_LINES || b.len() > MAX_LINES {
        a.iter()
            .map(|_| Op::Del)
            .chain(b.iter().map(|_| Op::Add))
            .collect()
    } else {
        lcs_ops(&a, &b)
    };
    let mut out = format!("--- {label}\n+++ {label} (changed)\n");
    // Each op with the line numbers (0-based) it stands at in a and b.
    let mut at = Vec::with_capacity(ops.len());
    let (mut i, mut j) = (0, 0);
    for op in &ops {
        at.push((*op, i, j));
        match op {
            Op::Same => {
                i += 1;
                j += 1;
            }
            Op::Del => i += 1,
            Op::Add => j += 1,
        }
    }
    let changed: Vec<usize> = (0..at.len()).filter(|&k| at[k].0 != Op::Same).collect();
    let mut k = 0;
    while k < changed.len() {
        // A hunk: this change and the next ones within 2 * context lines.
        let start = changed[k].saturating_sub(context);
        let mut end = changed[k];
        while k + 1 < changed.len() && changed[k + 1] <= end + 2 * context + 1 {
            k += 1;
            end = changed[k];
        }
        let end = (end + context + 1).min(at.len());
        let hunk = &at[start..end];
        let a_len = hunk.iter().filter(|h| h.0 != Op::Add).count();
        let b_len = hunk.iter().filter(|h| h.0 != Op::Del).count();
        let (a0, b0) = (hunk[0].1, hunk[0].2);
        out.push_str(&format!(
            "@@ -{},{a_len} +{},{b_len} @@\n",
            if a_len == 0 { a0 } else { a0 + 1 },
            if b_len == 0 { b0 } else { b0 + 1 }
        ));
        for &(op, i, j) in hunk {
            match op {
                Op::Same => out.push_str(&format!(" {}\n", a[i])),
                Op::Del => out.push_str(&format!("-{}\n", a[i])),
                Op::Add => out.push_str(&format!("+{}\n", b[j])),
            }
        }
        k += 1;
    }
    out
}

/// Above this many lines, texts are not compared line by line (the table
/// grows with the product of the two lengths).
pub const MAX_LINES: usize = 4000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Same,
    Del,
    Add,
}

/// The edit from `a` to `b` that keeps a longest common subsequence.
fn lcs_ops(a: &[&str], b: &[&str]) -> Vec<Op> {
    let (n, m) = (a.len(), b.len());
    // lcs[i][j]: the LCS length of a[i..] and b[j..].
    let mut lcs = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let mut ops = Vec::with_capacity(n + m);
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            ops.push(Op::Same);
            i += 1;
            j += 1;
        } else if lcs[i + 1][j] >= lcs[i][j + 1] {
            ops.push(Op::Del);
            i += 1;
        } else {
            ops.push(Op::Add);
            j += 1;
        }
    }
    ops.extend(std::iter::repeat_n(Op::Del, n - i));
    ops.extend(std::iter::repeat_n(Op::Add, m - j));
    ops
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_texts_have_no_diff() {
        assert_eq!(unified("a\nb\n", "a\nb\n", "f", 2), "");
    }

    #[test]
    fn an_insertion_shows_with_its_context_and_line_numbers() {
        let before = "{\n  \"mcpServers\": {\n    \"other\": {}\n  }\n}\n";
        let after = "{\n  \"mcpServers\": {\n    \"diving\": {},\n    \"other\": {}\n  }\n}\n";
        let d = unified(before, after, "c.json", 1);
        assert_eq!(
            d,
            "--- c.json\n+++ c.json (changed)\n@@ -2,2 +2,3 @@\n   \"mcpServers\": {\n+    \"diving\": {},\n     \"other\": {}\n"
        );
    }

    #[test]
    fn far_apart_changes_make_separate_hunks() {
        let before: String = (1..=20).map(|i| format!("{i}\n")).collect();
        let after: String = (1..=20)
            .map(|i| match i {
                3 => "three\n".to_string(),
                18 => "eighteen\n".to_string(),
                _ => format!("{i}\n"),
            })
            .collect();
        let d = unified(&before, &after, "f", 1);
        assert_eq!(d.matches("@@ -").count(), 2, "{d}");
        assert!(d.contains("@@ -2,3 +2,3 @@\n 2\n-3\n+three\n 4\n"), "{d}");
        assert!(d.contains("-18\n+eighteen\n"), "{d}");
    }

    #[test]
    fn a_new_file_is_all_added() {
        let d = unified("", "{\n}\n", "new.json", 3);
        assert_eq!(
            d,
            "--- new.json\n+++ new.json (changed)\n@@ -0,0 +1,2 @@\n+{\n+}\n"
        );
    }

    #[test]
    fn the_ops_rebuild_both_texts() {
        let a = ["x", "a", "b", "c", "y"];
        let b = ["a", "q", "c", "y", "z"];
        let ops = lcs_ops(&a, &b);
        let (mut i, mut j) = (0, 0);
        let (mut ra, mut rb) = (Vec::new(), Vec::new());
        for op in ops {
            match op {
                Op::Same => {
                    assert_eq!(a[i], b[j]);
                    ra.push(a[i]);
                    rb.push(b[j]);
                    i += 1;
                    j += 1;
                }
                Op::Del => {
                    ra.push(a[i]);
                    i += 1;
                }
                Op::Add => {
                    rb.push(b[j]);
                    j += 1;
                }
            }
        }
        assert_eq!((ra.as_slice(), rb.as_slice()), (&a[..], &b[..]));
    }
}
