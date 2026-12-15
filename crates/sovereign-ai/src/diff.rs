// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Unified diffs of text (what a Tier-2/3 approval shows).

/// Most lines on either side diffed line by line; larger files get a
/// summary.
pub const MAX_LINES: usize = 5000;
/// Context lines around a change.
const CONTEXT: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Same,
    Del,
    Add,
}

/// Myers' O(ND) shortest edit script: the operations in order.
fn script(a: &[&str], b: &[&str]) -> Vec<Op> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max = (n + m) as usize;
    let off = max as isize;
    let mut v = vec![0isize; 2 * max + 2];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    'outer: for d in 0..=max as isize {
        trace.push(v.clone());
        let mut k = -d;
        while k <= d {
            let i = (k + off) as usize;
            let mut x = if k == -d || (k != d && v[i - 1] < v[i + 1]) { v[i + 1] } else { v[i - 1] + 1 };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[i] = x;
            if x >= n && y >= m {
                break 'outer;
            }
            k += 2;
        }
    }
    // Walk back through the saved frontiers.
    let mut ops = Vec::new();
    let (mut x, mut y) = (n, m);
    for (d, v) in trace.iter().enumerate().rev() {
        let d = d as isize;
        let k = x - y;
        let i = (k + off) as usize;
        let prev_k = if k == -d || (k != d && v[i - 1] < v[i + 1]) { k + 1 } else { k - 1 };
        let prev_x = v[(prev_k + off) as usize];
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            ops.push(Op::Same);
            x -= 1;
            y -= 1;
        }
        if d > 0 {
            ops.push(if x == prev_x { Op::Add } else { Op::Del });
        }
        x = prev_x;
        y = prev_y;
    }
    ops.reverse();
    ops
}

/// A unified diff from `old` to `new` of the file `path` (empty when they
/// are equal). `old` is `None` for a file that does not exist yet.
pub fn unified(path: &str, old: Option<&str>, new: Option<&str>) -> String {
    if old == new {
        return String::new();
    }
    let a: Vec<&str> = old.map(|t| t.lines().collect()).unwrap_or_default();
    let b: Vec<&str> = new.map(|t| t.lines().collect()).unwrap_or_default();
    let from = if old.is_some() { format!("a{path}") } else { "/dev/null".into() };
    let to = if new.is_some() { format!("b{path}") } else { "/dev/null".into() };
    let mut out = format!("--- {from}\n+++ {to}\n");
    if a.len() > MAX_LINES || b.len() > MAX_LINES {
        out.push_str(&format!(
            "@@ too large to show: {} lines ({} bytes) -> {} lines ({} bytes) @@\n",
            a.len(),
            old.map_or(0, str::len),
            b.len(),
            new.map_or(0, str::len)
        ));
        return out;
    }
    let ops = script(&a, &b);
    // Line numbers before each op.
    let mut pos = Vec::with_capacity(ops.len() + 1);
    let (mut i, mut j) = (0usize, 0usize);
    for op in &ops {
        pos.push((i, j));
        match op {
            Op::Same => {
                i += 1;
                j += 1;
            }
            Op::Del => i += 1,
            Op::Add => j += 1,
        }
    }
    pos.push((i, j));
    let changed: Vec<usize> = (0..ops.len()).filter(|&k| ops[k] != Op::Same).collect();
    let mut k = 0;
    while k < changed.len() {
        let start = changed[k].saturating_sub(CONTEXT);
        let mut end = changed[k];
        while k + 1 < changed.len() && changed[k + 1] <= end + 2 * CONTEXT + 1 {
            k += 1;
            end = changed[k];
        }
        let end = (end + CONTEXT + 1).min(ops.len());
        let (a0, b0) = pos[start];
        let (a1, b1) = pos[end];
        let (la, lb) = (a1 - a0, b1 - b0);
        out.push_str(&format!(
            "@@ -{},{la} +{},{lb} @@\n",
            if la == 0 { a0 } else { a0 + 1 },
            if lb == 0 { b0 } else { b0 + 1 }
        ));
        for idx in start..end {
            let (x, y) = pos[idx];
            match ops[idx] {
                Op::Same => out.push_str(&format!(" {}\n", a[x])),
                Op::Del => out.push_str(&format!("-{}\n", a[x])),
                Op::Add => out.push_str(&format!("+{}\n", b[y])),
            }
        }
        k += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diffs() {
        assert_eq!(unified("/x", Some("a\n"), Some("a\n")), "");
        assert_eq!(
            unified("/tmp/n", None, Some("hello\nworld\n")),
            "--- /dev/null\n+++ b/tmp/n\n@@ -0,0 +1,2 @@\n+hello\n+world\n"
        );
        assert_eq!(unified("/tmp/n", Some("bye\n"), None), "--- a/tmp/n\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-bye\n");
        let old = (1..=20).map(|i| format!("line {i}\n")).collect::<String>();
        let new = old.replace("line 10\n", "line ten\n").replace("line 20\n", "");
        let d = unified("/etc/f", Some(&old), Some(&new));
        assert_eq!(
            d,
            "--- a/etc/f\n+++ b/etc/f\n@@ -7,7 +7,7 @@\n line 7\n line 8\n line 9\n-line 10\n+line ten\n line 11\n line 12\n line 13\n@@ -17,4 +17,3 @@\n line 17\n line 18\n line 19\n-line 20\n"
        );
        let big = "x\n".repeat(MAX_LINES + 1);
        assert!(unified("/b", Some(&big), Some("y\n")).contains("too large to show"));
    }
}
