use crate::syntax::{self, Lang};
use imara_diff::{Algorithm, Diff, InternedInput};
use std::hash::{Hash, Hasher};
use std::ops::Range;

pub const NONE: u32 = u32::MAX;
/// Files above this are not diffed; nobody reads a 100 MB text diff.
pub const MAX_TEXT: u64 = 100 << 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DocKind {
    Text,
    Binary,
    TooLarge,
    Missing,
    Directory,
}

pub struct Doc {
    pub kind: DocKind,
    pub size: u64,
    pub text: String,
    starts: Vec<u32>,
    states: Vec<u8>,
    pub lang: &'static Lang,
    pub max_cols: u32,
}

pub fn is_binary(bytes: &[u8]) -> bool {
    let utf16 = bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]);
    !utf16 && bytes[..bytes.len().min(8000)].contains(&0)
}

pub fn decode(bytes: Vec<u8>) -> String {
    let utf16 = |f: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| f([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    };
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return utf16(u16::from_le_bytes);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return utf16(u16::from_be_bytes);
    }
    let mut s = String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    if s.starts_with('\u{feff}') {
        s.drain(..3);
    }
    s
}

impl Doc {
    pub fn empty(kind: DocKind, size: u64) -> Doc {
        Doc { kind, size, text: String::new(), starts: vec![0], states: vec![], lang: syntax::for_path(""), max_cols: 0 }
    }

    pub fn new(bytes: Vec<u8>, path: &str) -> Doc {
        let size = bytes.len() as u64;
        if size > MAX_TEXT {
            return Doc::empty(DocKind::TooLarge, size);
        }
        if is_binary(&bytes) {
            return Doc::empty(DocKind::Binary, size);
        }
        let text = decode(bytes);
        let lang = syntax::for_path(path);
        let mut starts = vec![0u32];
        let mut states = vec![];
        let (mut state, mut max) = (0, 0);
        for l in text.split_inclusive('\n') {
            starts.push(starts.last().unwrap() + l.len() as u32);
            states.push(state);
            let l = strip_eol(l);
            state = syntax::next_state(lang, clip(l), state);
            let tabs = l.bytes().take(200).filter(|b| *b == b'\t').count();
            max = max.max(l.len() + tabs * 3);
        }
        starts.shrink_to_fit();
        states.shrink_to_fit();
        Doc { kind: DocKind::Text, size, text, starts, states, lang, max_cols: max.min(MAX_LINE) as u32 }
    }

    pub fn len(&self) -> u32 {
        self.starts.len() as u32 - 1
    }

    pub fn line(&self, i: u32) -> &str {
        match (self.starts.get(i as usize), self.starts.get(i as usize + 1)) {
            (Some(&a), Some(&b)) => strip_eol(&self.text[a as usize..b as usize]),
            _ => "",
        }
    }

    pub fn state(&self, i: u32) -> u8 {
        self.states.get(i as usize).copied().unwrap_or(0)
    }
}

/// Longest part of a single line that is ever displayed (minified bundles).
pub const MAX_LINE: usize = 20_000;

pub fn clip(l: &str) -> &str {
    if l.len() <= MAX_LINE {
        return l;
    }
    let mut e = MAX_LINE;
    while !l.is_char_boundary(e) {
        e -= 1;
    }
    &l[..e]
}

fn strip_eol(l: &str) -> &str {
    let l = l.strip_suffix('\n').unwrap_or(l);
    l.strip_suffix('\r').unwrap_or(l)
}

struct Line<'a> {
    s: &'a str,
    ignore_ws: bool,
}

impl Line<'_> {
    fn solid(&self) -> impl Iterator<Item = u8> + '_ {
        self.s.bytes().filter(|b| !b.is_ascii_whitespace())
    }
}
impl AsRef<[u8]> for Line<'_> {
    fn as_ref(&self) -> &[u8] {
        self.s.as_bytes()
    }
}
impl PartialEq for Line<'_> {
    fn eq(&self, o: &Self) -> bool {
        if self.ignore_ws { self.solid().eq(o.solid()) } else { self.s == o.s }
    }
}
impl Eq for Line<'_> {}
impl Hash for Line<'_> {
    fn hash<H: Hasher>(&self, h: &mut H) {
        if self.ignore_ws {
            self.solid().for_each(|b| h.write_u8(b));
        } else {
            self.s.hash(h);
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hunk {
    pub old: Range<u32>,
    pub new: Range<u32>,
}

fn lines(text: &str, ignore_ws: bool) -> impl Iterator<Item = Line<'_>> {
    text.split_inclusive('\n').map(move |l| Line { s: strip_eol(l), ignore_ws })
}

/// Line diff. Line endings never count as a difference, because git stores LF
/// while Windows working copies are usually CRLF.
pub fn compute(old: &str, new: &str, ignore_ws: bool) -> Vec<Hunk> {
    // Most edits touch a small part of a file, so skip the identical ends. A few
    // equal lines are kept on each side: they help place insertions sensibly.
    const KEEP: usize = 64;
    let same = |x: &&str, y: &&str| strip_eol(x) == strip_eol(y);
    let mut kept = [(0, 0); KEEP];
    let (mut o, mut n, mut skipped) = (0, 0, 0usize);
    for (x, y) in old.split_inclusive('\n').zip(new.split_inclusive('\n')).take_while(|(x, y)| same(x, y)) {
        kept[skipped % KEEP] = (o, n);
        (o, n, skipped) = (o + x.len(), n + y.len(), skipped + 1);
    }
    let first = skipped.saturating_sub(KEEP);
    if skipped > 0 {
        (o, n) = kept[first % KEEP];
    }
    let (old, new) = (&old[o..], &new[n..]);

    let mut kept = [(0, 0); KEEP];
    let (mut o, mut n, mut skipped) = (old.len(), new.len(), 0usize);
    for (x, y) in old.split_inclusive('\n').rev().zip(new.split_inclusive('\n').rev()).take_while(|(x, y)| same(x, y)) {
        kept[skipped % KEEP] = (o, n);
        (o, n, skipped) = (o - x.len(), n - y.len(), skipped + 1);
    }
    if skipped > 0 {
        (o, n) = kept[skipped.saturating_sub(KEEP) % KEEP];
    }
    let (old, new) = (&old[..o], &new[..n]);

    let mut input: InternedInput<Line> = InternedInput { before: vec![], after: vec![], interner: imara_diff::Interner::new(1024) };
    input.update_before(lines(old, ignore_ws));
    input.update_after(lines(new, ignore_ws));
    let mut d = Diff::compute(Algorithm::Histogram, &input);
    d.postprocess_lines(&input);
    let f = first as u32;
    d.hunks().map(|h| Hunk { old: h.before.start + f..h.before.end + f, new: h.after.start + f..h.after.end + f }).collect()
}

pub fn totals(hunks: &[Hunk]) -> (u32, u32) {
    hunks.iter().fold((0, 0), |(a, d), h| (a + h.new.len() as u32, d + h.old.len() as u32))
}

/// Where line `l` of the old text ended up in the new text.
pub fn remap(hunks: &[Hunk], l: u32) -> u32 {
    let mut shift = 0i64;
    for h in hunks {
        if h.old.start > l {
            break;
        }
        if h.old.contains(&l) {
            return h.new.start + (l - h.old.start).min((h.new.len() as u32).saturating_sub(1));
        }
        shift = h.new.end as i64 - h.old.end as i64;
    }
    (l as i64 + shift).max(0) as u32
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Mode {
    Split,
    Unified,
    File,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RowKind {
    Same,
    Add,
    Del,
    /// Split view only: old and new line shown side by side.
    Mod,
    /// `old`/`new` are the first hidden lines, `extra` the number hidden.
    Fold,
}

#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub old: u32,
    pub new: u32,
    pub kind: RowKind,
    /// Unified: the counterpart line for word highlights. File view: 1 when
    /// lines were deleted just above. Fold: hidden line count.
    pub extra: u32,
}

pub fn build_rows(hunks: &[Hunk], old_len: u32, new_len: u32, mode: Mode, context: u32, expanded: &std::collections::HashSet<u32>) -> Vec<Row> {
    let mut rows = Vec::new();
    if mode == Mode::File {
        // A deleted file has no new side, so show what was deleted.
        if new_len == 0 {
            return (0..old_len).map(|i| Row { old: i, new: NONE, kind: RowKind::Del, extra: NONE }).collect();
        }
        rows.reserve_exact(new_len as usize);
        let mut hs = hunks.iter().peekable();
        for i in 0..new_len {
            while hs.peek().is_some_and(|h| h.new.end <= i && !(h.new.is_empty() && h.new.start == i)) {
                hs.next();
            }
            let (mut kind, mut extra) = (RowKind::Same, 0);
            if let Some(h) = hs.peek() {
                if h.new.contains(&i) {
                    kind = RowKind::Add;
                }
                if h.new.start == i && !h.old.is_empty() {
                    extra = 1;
                }
            }
            rows.push(Row { old: NONE, new: i, kind, extra });
        }
        return rows;
    }

    let gap = |rows: &mut Vec<Row>, idx: u32, o: u32, n: u32, count: u32| {
        let first = idx == 0;
        let last = idx as usize == hunks.len();
        let head = if first { 0 } else { context };
        let tail = if last { 0 } else { context };
        let same = |k: u32| Row { old: o + k, new: n + k, kind: RowKind::Same, extra: NONE };
        if hunks.is_empty() || expanded.contains(&idx) || count <= head.saturating_add(tail).saturating_add(1) {
            rows.extend((0..count).map(same));
        } else {
            rows.extend((0..head).map(same));
            rows.push(Row { old: o + head, new: n + head, kind: RowKind::Fold, extra: count - head - tail });
            rows.extend((count - tail..count).map(same));
        }
    };
    let (mut o, mut n) = (0, 0);
    for (i, h) in hunks.iter().enumerate() {
        gap(&mut rows, i as u32, o, n, h.old.start - o);
        let (dels, adds) = (h.old.len() as u32, h.new.len() as u32);
        let both = dels.min(adds);
        if mode == Mode::Split {
            rows.extend((0..both).map(|k| Row { old: h.old.start + k, new: h.new.start + k, kind: RowKind::Mod, extra: NONE }));
            rows.extend((both..dels).map(|k| Row { old: h.old.start + k, new: NONE, kind: RowKind::Del, extra: NONE }));
            rows.extend((both..adds).map(|k| Row { old: NONE, new: h.new.start + k, kind: RowKind::Add, extra: NONE }));
        } else {
            let pair = |k: u32, base: u32| if k < both { base + k } else { NONE };
            rows.extend((0..dels).map(|k| Row { old: h.old.start + k, new: NONE, kind: RowKind::Del, extra: pair(k, h.new.start) }));
            rows.extend((0..adds).map(|k| Row { old: NONE, new: h.new.start + k, kind: RowKind::Add, extra: pair(k, h.old.start) }));
        }
        (o, n) = (h.old.end, h.new.end);
    }
    gap(&mut rows, hunks.len() as u32, o, n, old_len - o);
    rows
}

pub type Spans = Vec<Range<usize>>;

#[derive(Default)]
pub struct Inline {
    pub old: Spans,
    pub new: Spans,
    /// Bytes to leave out at the start, so that a change deep inside a very
    /// long line (a minified bundle) is on screen.
    pub skip: usize,
}

const LONG: usize = 4000;

pub fn inline_pair(a: &str, b: &str) -> Inline {
    if a.len() <= LONG && b.len() <= LONG {
        let (old, new) = inline(a, b);
        return Inline { old, new, skip: 0 };
    }
    let floor = |mut i: usize| {
        while !(a.is_char_boundary(i) && b.is_char_boundary(i)) {
            i -= 1;
        }
        i
    };
    let pre = floor(a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count());
    let most = a.len().min(b.len()) - pre;
    let mut suf = a.bytes().rev().zip(b.bytes().rev()).take(most).take_while(|(x, y)| x == y).count();
    while !(a.is_char_boundary(a.len() - suf) && b.is_char_boundary(b.len() - suf)) {
        suf -= 1;
    }
    Inline { old: vec![pre..a.len() - suf], new: vec![pre..b.len() - suf], skip: if pre > 200 { floor(pre - 24) } else { 0 } }
}

fn words(s: &str) -> Vec<Range<usize>> {
    let class = |c: char| if c.is_alphanumeric() || c == '_' { 1 } else if c.is_whitespace() { 2 } else { 0 };
    let mut out: Vec<Range<usize>> = vec![];
    let mut prev = 0;
    for (i, c) in s.char_indices() {
        let k = class(c);
        match out.last_mut() {
            Some(r) if k != 0 && k == prev => r.end = i + c.len_utf8(),
            _ => out.push(i..i + c.len_utf8()),
        }
        prev = k;
    }
    out
}

/// Word-level differences between two versions of a line. Returns nothing when
/// the lines have too little in common for highlights to be helpful.
pub fn inline(a: &str, b: &str) -> (Spans, Spans) {
    let nothing = (vec![], vec![]);
    let (wa, wb) = (words(a), words(b));
    let (na, nb) = (wa.len(), wb.len());
    let eq = |i: usize, j: usize| a[wa[i].clone()] == b[wb[j].clone()];
    let pre = (0..na.min(nb)).take_while(|&i| eq(i, i)).count();
    let suf = (0..na.min(nb) - pre).take_while(|&i| eq(na - 1 - i, nb - 1 - i)).count();
    let (ma, mb) = (na - pre - suf, nb - pre - suf);
    let mut keep_a = vec![false; ma];
    let mut keep_b = vec![false; mb];
    if ma * mb <= 60_000 {
        let w = mb + 1;
        let mut t = vec![0u16; (ma + 1) * w];
        for i in (0..ma).rev() {
            for j in (0..mb).rev() {
                t[i * w + j] = if eq(pre + i, pre + j) { t[(i + 1) * w + j + 1] + 1 } else { t[(i + 1) * w + j].max(t[i * w + j + 1]) };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < ma && j < mb {
            if eq(pre + i, pre + j) {
                (keep_a[i], keep_b[j]) = (true, true);
                (i, j) = (i + 1, j + 1);
            } else if t[(i + 1) * w + j] >= t[i * w + j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    let collect = |s: &str, w: &[Range<usize>], keep: &[bool]| {
        let mut out: Spans = vec![];
        let mut changed = 0;
        for (r, k) in w[pre..].iter().zip(keep) {
            if *k {
                continue;
            }
            changed += s[r.clone()].trim().len();
            match out.last_mut() {
                Some(l) if l.end == r.start => l.end = r.end,
                _ => out.push(r.clone()),
            }
        }
        (out, changed)
    };
    let ((sa, ca), (sb, cb)) = (collect(a, &wa, &keep_a), collect(b, &wb, &keep_b));
    let solid = |s: &str| s.split_whitespace().map(str::len).sum::<usize>();
    let total = solid(a) + solid(b);
    if total == 0 || (ca + cb) * 10 > total * 7 { nothing } else { (sa, sb) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crlf_is_not_a_change() {
        assert!(compute("a\nb\n", "a\r\nb\r\n", false).is_empty());
        assert_eq!(compute("a\nb\n", "a\r\nc\r\n", false), [Hunk { old: 1..2, new: 1..2 }]);
    }

    #[test]
    fn whitespace_option() {
        assert_eq!(compute("a b\n", "a  b\n", false).len(), 1);
        assert!(compute("a b\n", "  a  b\n", true).is_empty());
    }

    #[test]
    fn rows_cover_every_line_once() {
        let old: String = (0..200).map(|i| format!("l{i}\n")).collect();
        let new = old.replace("l50\n", "X\nY\n").replace("l120\n", "").replace("l0\n", "zero\n");
        let h = compute(&old, &new, false);
        assert_eq!(totals(&h), (3, 3));
        for mode in [Mode::Split, Mode::Unified] {
            for ctx in [0, 3, u32::MAX] {
                let rows = build_rows(&h, 200, 200, mode, ctx, &Default::default());
                let count = |f: fn(&Row) -> u32| rows.iter().map(|r| if r.kind == RowKind::Fold { r.extra } else { (f(r) != NONE) as u32 }).sum::<u32>();
                assert_eq!((count(|r| r.old), count(|r| r.new)), (200, 200), "{mode:?} {ctx}");
            }
        }
        let file = build_rows(&h, 200, 200, Mode::File, 3, &Default::default());
        assert_eq!(file.len(), 200);
        assert_eq!(file.iter().filter(|r| r.kind == RowKind::Add).count(), 3);
        assert_eq!(file.iter().filter(|r| r.extra == 1).count(), 3);
    }

    #[test]
    fn hunks_turn_old_into_new() {
        let mut x = 7u64;
        let mut rnd = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        for round in 0..300 {
            let old: Vec<String> = (0..rnd(400)).map(|_| format!("line {}", rnd(30))).collect();
            let mut new = old.clone();
            for _ in 0..rnd(5) {
                let i = rnd(new.len() as u64 + 1) as usize;
                match rnd(3) {
                    0 => new.insert(i, format!("line {}", rnd(40))),
                    1 if i < new.len() => drop(new.remove(i)),
                    _ if i < new.len() => new[i] = "changed".into(),
                    _ => {}
                }
            }
            let (eol_a, eol_b) = if round % 2 == 0 { ("\n", "\r\n") } else { ("\n", "\n") };
            let (a, mut b) = (old.join(eol_a), new.join(eol_b));
            if round % 3 == 0 {
                b += eol_b;
            }
            let (a, b) = (Doc::new(a.into(), ""), Doc::new(b.into(), ""));
            let h = compute(&a.text, &b.text, false);
            let mut built = vec![];
            let mut o = 0;
            for k in &h {
                built.extend((o..k.old.start).map(|i| a.line(i)));
                assert_eq!(built.len() as u32, k.new.start);
                built.extend(k.new.clone().map(|i| b.line(i)));
                o = k.old.end;
            }
            built.extend((o..a.len()).map(|i| a.line(i)));
            assert_eq!(built, (0..b.len()).map(|i| b.line(i)).collect::<Vec<_>>(), "round {round}");
        }
    }

    #[test]
    fn inline_words() {
        let (a, b) = inline("let x = foo(1);", "let x = bar(1);");
        assert_eq!((a, b), (vec![8..11], vec![8..11]));
        assert_eq!(inline("abc def", "xyz 123 q"), (vec![], vec![]));
        inline("é日本", "é本日x");
    }

    #[test]
    fn long_lines_skip_to_the_change() {
        let a = "é".repeat(5000) + "old" + &"z".repeat(5000);
        let b = "é".repeat(5000) + "newer" + &"z".repeat(5000);
        let i = inline_pair(&a, &b);
        assert_eq!((&a[i.old[0].clone()], &b[i.new[0].clone()]), ("old", "newer"));
        assert!(i.skip > 9000 && a.is_char_boundary(i.skip));
        inline_pair(&a, "");
    }

    #[test]
    #[ignore = "prints timings; run with --release"]
    fn timings() {
        let old: String = (0..300_000).map(|i| format!("  record_{i}: {{ id: {i}, name: \"item {i}\", value: 0.{i} }},\n")).collect();
        let new: String = old.lines().enumerate().map(|(i, l)| if i % 3000 == 7 { "  changed\n".into() } else { format!("{l}\n") }).collect();
        let mb = old.len() >> 20;
        let t = std::time::Instant::now();
        let (a, b) = (Doc::new(old.into_bytes(), "x.js"), Doc::new(new.into_bytes(), "x.js"));
        let docs = t.elapsed();
        let t = std::time::Instant::now();
        let h = compute(&a.text, &b.text, false);
        let diff = t.elapsed();
        let t = std::time::Instant::now();
        let one = a.text.replacen("record_150000:", "record_x:", 1);
        let copy = t.elapsed();
        assert_eq!(compute(&a.text, &one, false).len(), 1);
        println!("19 MB, single edit: diff {:?}", t.elapsed() - copy);
        let t = std::time::Instant::now();
        let rows = build_rows(&h, a.len(), b.len(), Mode::Split, u32::MAX, &Default::default());
        println!("{mb} MB, 300k lines: parse both {docs:?}, diff {diff:?} ({} hunks), rows {:?} ({})", h.len(), t.elapsed(), rows.len());
    }

    #[test]
    fn remap_lines() {
        let h = compute("a\nb\nc\n", "x\ny\na\nb\nc\n", false);
        assert_eq!(remap(&h, 1), 3);
    }

    #[test]
    fn decode_variants() {
        assert_eq!(decode(vec![0xFF, 0xFE, b'a', 0]), "a");
        assert_eq!(decode("\u{feff}hi".into()), "hi");
        assert_eq!(Doc::new(vec![0, 1, 2], "x").kind, DocKind::Binary);
        let d = Doc::new(b"a\r\nb".to_vec(), "x");
        assert_eq!((d.len(), d.line(0), d.line(1), d.line(9)), (2, "a", "b", ""));
        assert_eq!(Doc::new(vec![], "x").len(), 0);
    }
}
