//! Recognises files renamed without `git mv`. Git itself only reports the old
//! name as deleted and the new one as untracked, so compare what is in them.

use crate::store;
use std::collections::HashMap;

/// Files above this only count as renamed when nothing in them changed.
const MAX: usize = 1 << 20;
/// Git uses the same share of common lines.
const ALIKE: f32 = 0.5;

/// What is needed to compare a file with others, without keeping its text.
pub struct Print {
    whole: u64,
    lines: Vec<u64>,
    empty: bool,
}

impl Print {
    pub fn of(bytes: &[u8]) -> Print {
        // Git may store other line endings than the working copy has.
        let trim = |l: &[u8]| store::hash(l.strip_suffix(b"\r").unwrap_or(l));
        let mut lines: Vec<u64> = bytes.split(|b| *b == b'\n').map(trim).collect();
        let whole = store::hash(&lines.iter().flat_map(|l| l.to_le_bytes()).collect::<Vec<u8>>());
        if bytes.len() > MAX || bytes[..bytes.len().min(8000)].contains(&0) {
            lines.clear();
        }
        lines.sort_unstable();
        Print { whole, lines, empty: bytes.iter().all(u8::is_ascii_whitespace) }
    }

    fn likeness(&self, o: &Print) -> f32 {
        if self.empty || o.empty {
            return 0.0;
        }
        if self.whole == o.whole {
            return 1.0;
        }
        let (a, b) = (&self.lines, &o.lines);
        let most = a.len().max(b.len());
        // A few shared lines say nothing about very short files.
        if most < 5 || (a.len().min(b.len()) as f32) < most as f32 * ALIKE {
            return 0.0;
        }
        let (mut i, mut j, mut same) = (0, 0, 0);
        while i < a.len() && j < b.len() {
            match a[i].cmp(&b[j]) {
                std::cmp::Ordering::Less => i += 1,
                std::cmp::Ordering::Greater => j += 1,
                std::cmp::Ordering::Equal => (i, j, same) = (i + 1, j + 1, same + 1),
            }
        }
        same as f32 / most as f32
    }
}

fn name(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// Matches each new file with the missing one it came from, best match first.
/// Returns (new, old) positions.
pub fn find(gone: &[(&str, &Print)], new: &[(&str, &Print)]) -> Vec<(usize, usize)> {
    let mut all: Vec<(f32, usize, usize)> = vec![];
    if gone.len() * new.len() > 40_000 {
        // Too many to compare each with each, so only exact copies.
        let by: HashMap<u64, usize> = gone.iter().enumerate().filter(|(_, g)| !g.1.empty).map(|(i, g)| (g.1.whole, i)).collect();
        all.extend(new.iter().enumerate().filter_map(|(n, p)| Some((1.0, n, *by.get(&p.1.whole)?))));
    } else {
        for (n, (np, a)) in new.iter().enumerate() {
            for (g, (gp, b)) in gone.iter().enumerate() {
                let l = a.likeness(b);
                if l >= ALIKE {
                    all.push((l + if name(np) == name(gp) { 0.2 } else { 0.0 }, n, g));
                }
            }
        }
    }
    all.sort_by(|a, b| b.0.total_cmp(&a.0));
    let (mut n_used, mut g_used) = (vec![false; new.len()], vec![false; gone.len()]);
    all.retain(|&(_, n, g)| {
        let free = !n_used[n] && !g_used[g];
        if free {
            (n_used[n], g_used[g]) = (true, true);
        }
        free
    });
    all.into_iter().map(|(_, n, g)| (n, g)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_by_content() {
        let p = |s: &str| Print::of(s.as_bytes());
        let (a, b) = (p("1\n2\n3\n4\n5\n6\n"), p("x\ny\nz\nw\nv\nu\n"));
        let (a2, other, empty) = (p("1\r\n2\r\n3\r\n4\r\nfive\r\n6\r\n"), p("q\nr\ns\nt\nu\nv2\n"), p("\n"));
        let gone = [("a", &a), ("b", &b), ("e", &empty)];
        assert_eq!(find(&gone, &[("n1", &other), ("n2", &a2), ("n3", &empty)]), [(1, 0)]);
        assert_eq!(find(&gone, &[("dir/b", &b), ("dir/a", &a)]).len(), 2);
        // Two equal copies: the one that kept its name wins.
        assert_eq!(find(&[("x/one", &a), ("x/two", &a)], &[("y/two", &a)]), [(0, 1)]);
    }
}
