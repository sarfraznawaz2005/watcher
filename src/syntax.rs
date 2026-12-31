//! Tiny line-based lexer. It keeps one byte of state per line, so only the lines
//! on screen are ever tokenised for colour, even in enormous files.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Class {
    Plain,
    Comment,
    Str,
    Num,
    Keyword,
    Type,
    Func,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Code,
    Data,
    Markdown,
    None,
}

pub struct Lang {
    kind: Kind,
    line_comments: &'static [&'static str],
    block: Option<(&'static str, &'static str)>,
    quotes: &'static str,
    backtick: bool,
    triple: bool,
    /// `'` may be a lifetime or an apostrophe rather than a string.
    loose_quote: bool,
    keywords: &'static str,
}

const NORMAL: u8 = 0;
const BLOCK: u8 = 1;
const BACKTICK: u8 = 2;
const TRIPLE_D: u8 = 3;
const TRIPLE_S: u8 = 4;
const FENCE: u8 = 5;

const fn code(
    line_comments: &'static [&'static str],
    block: Option<(&'static str, &'static str)>,
    quotes: &'static str,
    keywords: &'static str,
) -> Lang {
    Lang { kind: Kind::Code, line_comments, block, quotes, backtick: false, triple: false, loose_quote: false, keywords }
}

const C_BLOCK: Option<(&str, &str)> = Some(("/*", "*/"));

static PLAIN: Lang = Lang { kind: Kind::None, ..code(&[], None, "", "") };
static MARKDOWN: Lang = Lang { kind: Kind::Markdown, ..code(&[], None, "", "") };
static RUST: Lang = Lang { loose_quote: true, ..code(&["//"], C_BLOCK, "\"'", " as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait true type unsafe use where while ") };
static JS: Lang = Lang { backtick: true, ..code(&["//"], C_BLOCK, "\"'", " abstract any as async await boolean break case catch class const continue debugger declare default delete do else enum export extends false finally for from function get if implements import in instanceof interface is keyof let namespace never new null number of package private protected public readonly return satisfies set static string super switch this throw true try type typeof undefined unknown var void while with yield ") };
static PYTHON: Lang = Lang { triple: true, ..code(&["#"], None, "\"'", " False None True and as assert async await break case class continue def del elif else except finally for from global if import in is lambda match nonlocal not or pass raise return self try while with yield ") };
static GO: Lang = Lang { backtick: true, ..code(&["//"], C_BLOCK, "\"'", " any bool break byte case chan const continue default defer else error fallthrough false float32 float64 for func go goto if import int int32 int64 interface iota map nil package range return rune select string struct switch true type uint uint32 uint64 var ") };
static CLIKE: Lang = code(&["//"], C_BLOCK, "\"'", " #define #else #endif #if #ifdef #ifndef #include #pragma abstract as async auto await base bool boolean break byte case catch char class const constexpr continue data decimal default defer delegate delete do double else enum event explicit export extends extern false final finally float fn for foreach fun func function get goto guard if implements import in init inline int interface internal is lateinit let lock long match mut namespace new nil null nullptr object operator out override package params partial private protected public readonly record ref return sealed self set short signed sizeof static string struct super suspend switch template this throw throws trait true try type typedef typename union unsafe unsigned using val var virtual void volatile when where while yield ");
static PHP: Lang = code(&["//", "#"], C_BLOCK, "\"'", " abstract and array as bool break callable case catch class clone const continue declare default do echo else elseif empty enum extends false final finally fn for foreach function global if implements include include_once instanceof int interface isset match namespace new null or private protected public readonly require require_once return self static string switch this throw trait true try unset use var void while yield ");
static SHELL: Lang = Lang { loose_quote: true, ..code(&["#"], None, "\"'", " begin break case catch continue do done elif else elseif end esac exit export fi finally for foreach function if in local param process return set then throw trap try unset until while ") };
static RUBY: Lang = Lang { loose_quote: true, ..code(&["#"], None, "\"'", " alias and begin break case class def defmodule defp do else elsif end ensure false fn for if in module next nil not or raise redo require rescue retry return self super then true undef unless until use when while yield ") };
static SQL: Lang = code(&["--"], C_BLOCK, "'\"", " ADD ALL ALTER AND AS ASC BEGIN BY CASCADE CASE CHECK COMMIT CONSTRAINT CREATE CROSS DEFAULT DELETE DESC DISTINCT DROP ELSE END EXISTS FOREIGN FROM FULL FUNCTION GROUP HAVING IF IN INDEX INNER INSERT INTO IS JOIN KEY LEFT LIKE LIMIT NOT NULL ON OR ORDER OUTER PRIMARY REFERENCES RETURNING RIGHT ROLLBACK SELECT SET TABLE THEN TRIGGER UNION UNIQUE UPDATE USING VALUES VIEW WHEN WHERE WITH ");
static LUA: Lang = code(&["--"], None, "\"'", " and break do else elseif end false for function goto if in local nil not or repeat return then true until while ");
static CSS: Lang = code(&[], C_BLOCK, "\"'", " @apply @container @font-face @import @keyframes @layer @media @supports @tailwind @use @include @mixin !important ");
static HTML: Lang = Lang { loose_quote: true, ..code(&[], Some(("<!--", "-->")), "\"", " a body button class const div else export for form function h1 h2 h3 head html if import img input let li link meta p return script section span style svg table td template title tr ul var ") };
static JSON: Lang = Lang { kind: Kind::Data, ..code(&["//"], C_BLOCK, "\"", " true false null ") };
static CONF: Lang = Lang { kind: Kind::Data, triple: true, loose_quote: true, ..code(&["#", ";"], None, "\"'", " true false null yes no on off ") };
static YAML: Lang = Lang { kind: Kind::Data, loose_quote: true, ..code(&["#"], None, "\"'", " true false null yes no on off ") };

pub fn for_path(path: &str) -> &'static Lang {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_ascii_lowercase();
    let ext = name.rsplit('.').next().unwrap_or("");
    match ext {
        "rs" => &RUST,
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts" => &JS,
        "py" | "pyi" | "pyw" => &PYTHON,
        "go" => &GO,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "cs" | "java" | "kt" | "kts" | "swift" | "scala" | "dart"
        | "zig" | "m" | "mm" | "glsl" | "hlsl" | "wgsl" | "proto" | "groovy" | "gradle" | "blood" => &CLIKE,
        "php" => &PHP,
        "sh" | "bash" | "zsh" | "fish" | "ps1" | "psm1" | "nix" | "pl" | "r" => &SHELL,
        "rb" | "ex" | "exs" | "cr" => &RUBY,
        "sql" => &SQL,
        "lua" => &LUA,
        "css" | "scss" | "less" | "sass" => &CSS,
        "html" | "htm" | "xml" | "svg" | "vue" | "svelte" | "astro" | "xaml" | "csproj" | "props" | "plist" => &HTML,
        "json" | "jsonc" | "json5" | "webmanifest" => &JSON,
        "yaml" | "yml" => &YAML,
        "toml" | "ini" | "cfg" | "conf" | "env" | "properties" | "editorconfig" | "gitignore" | "lock" => &CONF,
        "md" | "mdx" | "markdown" => &MARKDOWN,
        _ => match name.as_str() {
            "dockerfile" | "makefile" | "justfile" => &SHELL,
            _ => &PLAIN,
        },
    }
}

fn find(hay: &[u8], from: usize, needle: &str) -> Option<usize> {
    let n = needle.as_bytes();
    (from..=hay.len().checked_sub(n.len())?).find(|&i| hay[i..].starts_with(n))
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

/// The state after a line, without the cost of classifying words.
pub fn next_state(lang: &Lang, line: &str, state: u8) -> u8 {
    if state == NORMAL && matches!(lang.kind, Kind::Code | Kind::Data) {
        // Only these can leave a line in a different state than it began.
        let opens = |b: u8| (lang.backtick && b == b'`') || (lang.triple && (b == b'"' || b == b'\'')) || lang.block.is_some_and(|x| x.0.as_bytes()[0] == b);
        if !line.bytes().any(opens) {
            return NORMAL;
        }
    }
    scan::<false>(lang, line, state, |_, _, _| {})
}

/// Tokenises one line, reporting `(start, end, class)` for non-plain spans, and
/// returns the state the next line starts in. Offsets are always char boundaries.
pub fn lex(lang: &Lang, line: &str, state: u8, emit: impl FnMut(usize, usize, Class)) -> u8 {
    scan::<true>(lang, line, state, emit)
}

fn scan<const COLOR: bool>(lang: &Lang, line: &str, state: u8, mut emit: impl FnMut(usize, usize, Class)) -> u8 {
    let b = line.as_bytes();
    let len = b.len();
    match lang.kind {
        Kind::None => return NORMAL,
        Kind::Markdown => {
            let t = line.trim_start();
            if t.starts_with("```") || t.starts_with("~~~") {
                emit(0, len, Class::Comment);
                return if state == FENCE { NORMAL } else { FENCE };
            }
            if state == FENCE {
                emit(0, len, Class::Str);
                return FENCE;
            }
            if t.starts_with('#') {
                emit(0, len, Class::Keyword);
            } else if t.starts_with('>') {
                emit(0, len, Class::Comment);
            } else {
                let mut i = 0;
                while let Some(a) = find(b, i, "`") {
                    let Some(e) = find(b, a + 1, "`") else { break };
                    emit(a, e + 1, Class::Str);
                    i = e + 1;
                }
            }
            return NORMAL;
        }
        _ => {}
    }

    let mut i = 0;
    let closer = match state {
        BLOCK => lang.block.map(|b| (b.1, Class::Comment)),
        BACKTICK => Some(("`", Class::Str)),
        TRIPLE_D => Some(("\"\"\"", Class::Str)),
        TRIPLE_S => Some(("'''", Class::Str)),
        _ => None,
    };
    if let Some((close, class)) = closer {
        match find(b, 0, close) {
            Some(p) => {
                i = p + close.len();
                emit(0, i, class);
            }
            None => {
                emit(0, len, class);
                return state;
            }
        }
    }

    let mut seen_key = false;
    while i < len {
        let c = b[i];
        if c == b' ' || c == b'\t' {
            i += 1;
            continue;
        }
        let rest = &b[i..];
        if let Some((open, close)) = lang.block
            && rest.starts_with(open.as_bytes())
        {
            match find(b, i + open.len(), close) {
                Some(p) => {
                    emit(i, p + close.len(), Class::Comment);
                    i = p + close.len();
                    continue;
                }
                None => {
                    emit(i, len, Class::Comment);
                    return BLOCK;
                }
            }
        }
        // `#` and `;` only open a comment at a word boundary (`$#`, `a#b`, `x;`).
        if lang.line_comments.iter().any(|lc| {
            rest.starts_with(lc.as_bytes()) && (lc.len() > 1 || i == 0 || (b[i - 1] <= b' ' && *lc != ";"))
        }) {
            emit(i, len, Class::Comment);
            return NORMAL;
        }
        if lang.triple && (rest.starts_with(b"\"\"\"") || rest.starts_with(b"'''")) {
            let (q, st) = if c == b'"' { ("\"\"\"", TRIPLE_D) } else { ("'''", TRIPLE_S) };
            match find(b, i + 3, q) {
                Some(p) => {
                    emit(i, p + 3, Class::Str);
                    i = p + 3;
                    continue;
                }
                None => {
                    emit(i, len, Class::Str);
                    return st;
                }
            }
        }
        if (lang.backtick && c == b'`') || lang.quotes.as_bytes().contains(&c) {
            let mut j = i + 1;
            while j < len && b[j] != c {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            let closed = j < len;
            if !closed && c == b'`' {
                emit(i, len, Class::Str);
                return BACKTICK;
            }
            if c == b'\'' && lang.loose_quote {
                let lifetime = std::ptr::eq(lang, &RUST) && (!closed || (j - i > 2 && b[i + 1] != b'\\' && b[i + 1] < 0x80));
                if lifetime || !closed || (i > 0 && b[i - 1].is_ascii_alphanumeric()) {
                    i += 1;
                    continue;
                }
            }
            let mut end = (j + 1).min(len);
            while !line.is_char_boundary(end) {
                end += 1;
            }
            let key = lang.kind == Kind::Data && line[end..].trim_start().starts_with(':');
            emit(i, end, if key { Class::Type } else { Class::Str });
            i = end;
            continue;
        }
        if c.is_ascii_digit() {
            let mut j = i + 1;
            while j < len && (b[j].is_ascii_alphanumeric() || b[j] == b'_' || (b[j] == b'.' && b.get(j + 1).is_some_and(u8::is_ascii_digit))) {
                j += 1;
            }
            emit(i, j, Class::Num);
            i = j;
            continue;
        }
        if is_word(c) || matches!(c, b'#' | b'@' | b'!') {
            let mut j = i + 1;
            let dashes = lang.kind == Kind::Data || std::ptr::eq(lang, &CSS);
            while j < len && (is_word(b[j]) || (dashes && matches!(b[j], b'-' | b'.'))) {
                j += 1;
            }
            if !COLOR {
                i = j;
                continue;
            }
            let word = &line[i..j];
            let next = b.get(j).copied().unwrap_or(0);
            let class = if lang.kind == Kind::Data && !seen_key && matches!(line[j..].trim_start().as_bytes().first(), Some(b':' | b'=')) {
                seen_key = true;
                Class::Type
            } else if is_keyword(lang, word) {
                Class::Keyword
            } else if next == b'(' || (next == b'!' && std::ptr::eq(lang, &RUST)) {
                Class::Func
            } else if lang.kind == Kind::Code && c.is_ascii_uppercase() {
                Class::Type
            } else {
                Class::Plain
            };
            if class != Class::Plain {
                emit(i, j, class);
            }
            i = j;
            continue;
        }
        i += 1;
    }
    NORMAL
}

fn is_keyword(lang: &Lang, word: &str) -> bool {
    if word.len() > 16 {
        return false;
    }
    let mut buf = [b' '; 18];
    buf[1..=word.len()].copy_from_slice(word.as_bytes());
    if std::ptr::eq(lang, &SQL) {
        buf.make_ascii_uppercase();
    }
    let needle = &buf[..word.len() + 2];
    lang.keywords.as_bytes().windows(needle.len()).any(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spans(path: &str, line: &str, st: u8) -> (Vec<(String, Class)>, u8) {
        let mut v = vec![];
        let s = lex(for_path(path), line, st, |a, b, c| v.push((line[a..b].to_string(), c)));
        (v, s)
    }

    #[test]
    fn rust_lifetimes_are_not_strings() {
        let (v, s) = spans("a.rs", "fn f<'a>(x: &'a str) -> char { 'x' }", 0);
        assert_eq!(s, NORMAL);
        assert_eq!(v.iter().filter(|x| x.1 == Class::Str).map(|x| x.0.as_str()).collect::<Vec<_>>(), ["'x'"]);
    }

    #[test]
    fn multi_line_state() {
        assert_eq!(spans("a.ts", "let a = `hello", 0).1, BACKTICK);
        assert_eq!(spans("a.ts", "x` + 1", BACKTICK).1, NORMAL);
        assert_eq!(spans("a.py", "\"\"\"doc", 0).1, TRIPLE_D);
        assert_eq!(spans("a.c", "/* x", 0).1, BLOCK);
        for (p, l) in [("a.ts", "let a = `x"), ("a.py", "x = '''"), ("a.c", "a /* b"), ("a.c", "\"/*\""), ("a.rs", "let a = 1;"), ("a.md", "```rust"), ("a.html", "<!-- x")] {
            assert_eq!(next_state(for_path(p), l, 0), spans(p, l, 0).1, "{l}");
        }
    }

    #[test]
    fn unicode_and_dangling_escapes_do_not_panic() {
        for p in ["a.rs", "a.js", "a.py", "a.yml", "a.md", "a.html", "a.sql", "a.toml", "a.sh"] {
            for l in ["\"héllo\\", "'\\é", "'é", "`日本", "é日本 'x' \"\\日\"", "\\", "\"\\", "#é", "🦀'🦀"] {
                spans(p, l, 0);
            }
        }
    }
}
