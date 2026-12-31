//! Spots changes that deserve a second look. Hints only: nothing is blocked,
//! and everything here errs on the side of staying quiet.

/// Content checks are skipped above this size.
const MAX: usize = 2 << 20;

/// Files that usually hold passwords or keys, judging by their name.
pub fn secret(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    let name = p.rsplit('/').next().unwrap_or(&p);
    let sample = ["example", "sample", "template", "dist"].iter().any(|s| name.ends_with(s));
    let env = name == ".env" || name.starts_with(".env.");
    let exact = ["credentials", "credentials.json", "secrets.json", "secrets.yml", "secrets.yaml", "secrets.toml", ".npmrc", ".pypirc", ".netrc", "id_rsa", "id_ed25519", "id_ecdsa"];
    let ends = [".pem", ".key", ".pfx", ".p12", ".jks", ".keystore", ".kdbx"];
    !sample && (env || exact.contains(&name) || ends.iter().any(|e| name.ends_with(e)))
}

fn test_file(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    let (dir, name) = p.rsplit_once('/').unwrap_or(("", &p));
    dir.split('/').any(|d| matches!(d, "test" | "tests" | "__tests__" | "spec" | "specs"))
        || name.starts_with("test_")
        || ["_test.", ".test.", ".spec.", "_spec.", "tests."].iter().any(|t| name.contains(t))
}

fn build_steps(path: &str) -> bool {
    path.starts_with(".github/workflows/") || matches!(path, ".gitlab-ci.yml" | "Jenkinsfile" | "azure-pipelines.yml" | ".circleci/config.yml")
}

const TESTS: &[&str] = &["#[test]", "#[tokio::test", "def test_", "async def test_", "func Test", "@Test", "[Fact]", "[Theory]", "[Test]", "[TestMethod]"];
/// Too common elsewhere to count outside test files.
const JS_TESTS: &[&str] = &["it(", "test("];
const SKIPS: &[&str] = &["#[ignore", "@pytest.mark.skip", "@unittest.skip", "it.skip(", "test.skip(", "describe.skip(", "xit(", "xdescribe(", "t.Skip(", "@Disabled", "@Ignore"];

fn lines_starting(text: &str, marks: &[&str]) -> usize {
    text.lines().filter(|l| marks.iter().any(|m| l.trim_start().starts_with(m))).count()
}

/// How many things in the text look like real access keys.
fn keys(text: &str) -> usize {
    const KINDS: &[(&str, usize)] = &[("AKIA", 16), ("ghp_", 36), ("github_pat_", 40), ("sk-ant-", 40), ("sk_live_", 20), ("xoxb-", 24), ("glpat-", 20), ("AIza", 35)];
    let tokens = KINDS.iter().map(|(start, n)| {
        let long = |i: usize| text[i + start.len()..].bytes().take(*n).filter(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')).count() == *n;
        text.match_indices(start).filter(|(i, _)| long(*i)).count()
    });
    let private = text.lines().filter(|l| l.trim_start().starts_with("-----BEGIN") && l.contains("PRIVATE KEY")).count();
    tokens.sum::<usize>() + private
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// Plain sentences about what is unusual in this change, most serious first.
pub fn look(path: &str, status: char, old: &str, new: &str, adds: u32, dels: u32) -> Vec<String> {
    let mut out = vec![];
    let fits = old.len() <= MAX && new.len() <= MAX;
    if fits && keys(new) > keys(old) {
        out.push("Adds what looks like a secret key".to_string());
    }
    if secret(path) {
        out.push(format!("{} a file that may hold passwords or keys", if status == 'D' { "Deletes" } else { "Changes" }));
    }
    if test_file(path) && status == 'D' {
        out.push("Deletes a test file".into());
    } else if fits {
        let count = |t: &str| lines_starting(t, TESTS) + if test_file(path) { lines_starting(t, JS_TESTS) } else { 0 };
        let (a, b) = (count(old), count(new));
        if b < a {
            out.push(format!("Removes {} test{}", a - b, plural(a - b)));
        }
        let (a, b) = (lines_starting(old, SKIPS), lines_starting(new, SKIPS));
        if b > a {
            out.push(format!("Turns off {} test{}", b - a, plural(b - a)));
        }
    }
    if status == 'D' && dels >= 200 {
        out.push(format!("Deletes a file of {dels} lines"));
    } else if status != 'D' && dels >= 100 && dels > adds.saturating_mul(3) {
        out.push(format!("Removes {dels} lines and adds only {adds}"));
    }
    if build_steps(path) {
        out.push("Changes the automatic build steps".into());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for p in [".env", "app/.env.production", "certs/server.PEM", ".npmrc"] {
            assert!(secret(p), "{p}");
        }
        for p in [".env.example", "src/environment.rs", "keyboard.rs", "src/key.rs"] {
            assert!(!secret(p), "{p}");
        }
        assert!(test_file("tests/a.py") && test_file("src/a.test.ts") && test_file("test_a.py"));
        assert!(!test_file("src/latest.rs") && !test_file("src/contest/a.rs"));
    }

    #[test]
    fn changes() {
        let look = |p, s, a: &str, b: &str, x, y| look(p, s, a, b, x, y);
        assert_eq!(look("src/a.rs", 'M', "#[test]\nfn a(){}\n#[test]\nfn b(){}\n", "#[test]\nfn a(){}\n", 0, 2), ["Removes 1 test"]);
        assert_eq!(look("a.test.ts", 'M', "it('a')\n", "it.skip('a')\n", 1, 1), ["Removes 1 test", "Turns off 1 test"]);
        assert_eq!(look("tests/a.py", 'D', "def test_a(): pass\n", "", 0, 1), ["Deletes a test file"]);
        assert_eq!(look("a.rs", 'M', "", "", 3, 400), ["Removes 400 lines and adds only 3"]);
        // Built at run time so this file doesn't look like it holds a key.
        let key = format!("k = \"{}{}\"\n", "AKIA", "Z".repeat(16));
        assert_eq!(look("a.py", 'M', "", &key, 1, 0), ["Adds what looks like a secret key"]);
        assert!(look("a.py", 'M', &key, &key, 1, 0).is_empty(), "it was already there");
        assert!(look("src/a.rs", 'M', "submit(1)\n", "", 0, 1).is_empty());
        assert!(look("src/a.rs", 'M', "a\n", "b\n", 1, 1).is_empty());
    }
}
