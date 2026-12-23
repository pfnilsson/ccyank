//! Runs the binary against a synthetic transcript in a temporary config dir.
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};

struct Fixture(PathBuf);

impl Fixture {
    /// `sessions` are written oldest first, each a list of assistant content blocks.
    fn new(name: &str, sessions: &[Vec<Value>]) -> Self {
        let root = std::env::temp_dir().join(format!("ccyank-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        let root = root.canonicalize().unwrap(); // macOS: /var -> /private/var
        let slug: String = root
            .join("work")
            .to_str()
            .unwrap()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let dir = root.join("config/projects").join(slug);
        fs::create_dir_all(&dir).unwrap();
        for (i, blocks) in sessions.iter().enumerate() {
            let lines: String = blocks
                .iter()
                .map(|b| {
                    format!(
                        "{}\n",
                        json!({"type": "assistant", "message": {"content": [b]}})
                    )
                })
                .collect();
            let path = dir.join(format!("{i}.jsonl"));
            fs::write(&path, lines).unwrap();
            let age = std::time::Duration::from_secs(60 * (sessions.len() - i) as u64);
            let file = fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(std::time::SystemTime::now() - age)
                .unwrap();
        }
        Fixture(root)
    }

    fn yank(&self, sel: &str) -> Option<String> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ccyank"))
            .current_dir(self.0.join("work"))
            .env("CLAUDE_CONFIG_DIR", self.0.join("config"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(sel.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        out.status
            .success()
            .then(|| String::from_utf8(out.stdout).unwrap())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn text(s: &str) -> Value {
    json!({"type": "text", "text": s})
}

#[test]
fn joins_wrapped_prose() {
    let f = Fixture::new(
        "prose",
        &[vec![text("First paragraph that wraps.\n\nSecond one.")]],
    );
    assert_eq!(
        f.yank("● First paragraph\n  that wraps.\n\n  Second one.")
            .as_deref(),
        Some("First paragraph that wraps.\n\nSecond one.")
    );
}

#[test]
fn keeps_real_newlines_and_relative_indent() {
    let f = Fixture::new(
        "code",
        &[vec![text(
            "Run:\n\n    if a; then\n      b --flag\n    fi\n",
        )]],
    );
    assert_eq!(
        f.yank("      if a; then\n        b\n  --flag\n      fi")
            .as_deref(),
        Some("if a; then\n  b --flag\nfi")
    );
}

#[test]
fn finds_tool_input() {
    let block =
        json!({"type": "tool_use", "input": {"command": "cargo build --release 2>&1 | tail"}});
    let f = Fixture::new("tool", &[vec![block]]);
    assert_eq!(
        f.yank("cargo build\n      --release 2>&1 | tail")
            .as_deref(),
        Some("cargo build --release 2>&1 | tail")
    );
}

#[test]
fn finds_summary_with_and_without_its_tag() {
    let block = json!({"type": "thinking", "thinking": "The build is clean, so next I'll run it."});
    let f = Fixture::new("summary", &[vec![block]]);
    let want = Some("The build is clean, so next I'll run it.");
    assert_eq!(
        f.yank("● The build is clean, so\n  next I'll run it. ·\u{a0}summary")
            .as_deref(),
        want
    );
    assert_eq!(
        f.yank("The build is clean, so\n  next I'll run it.")
            .as_deref(),
        want
    );
}

#[test]
fn keeps_the_word_summary_in_ordinary_text() {
    let f = Fixture::new("word", &[vec![text("Here is a short summary")]]);
    assert_eq!(
        f.yank("Here is a\n  short summary").as_deref(),
        Some("Here is a short summary")
    );
}

#[test]
fn prefers_exact_punctuation_over_newer_fuzzy_match() {
    let f = Fixture::new(
        "exact",
        &[vec![text("run foo-bar now")], vec![text("run foo_bar now")]],
    );
    assert_eq!(
        f.yank("run foo-bar\n  now").as_deref(),
        Some("run foo-bar now")
    );
}

#[test]
fn fails_without_a_match() {
    let f = Fixture::new("none", &[vec![text("something else")]]);
    assert_eq!(f.yank("not in the transcript"), None);
    assert_eq!(f.yank("  ───  "), None);
}

#[test]
fn whitespace_within_a_line_must_match() {
    let f = Fixture::new(
        "space",
        &[vec![text("Please log in first"), text("The login page")]],
    );
    assert_eq!(f.yank("log in").as_deref(), Some("log in"));
    let f = Fixture::new("space2", &[vec![text("The login page, rm -rf ab")]]);
    assert_eq!(f.yank("log in"), None);
    assert_eq!(f.yank("rm -rf a b"), None);
    let f = Fixture::new("space3", &[vec![text("```\nrm a\nb\n```")]]);
    assert_eq!(f.yank("rm a b"), None);
}

#[test]
fn punctuation_must_match() {
    let f = Fixture::new(
        "punct",
        &[vec![text(
            "There are 15 files. Run `rm -rf /build` and rm *.o",
        )]],
    );
    for sel in [
        "1.5",
        "rm -rf ./build",
        "rm -rf build",
        "rm .o",
        "rm -rf /build/",
    ] {
        assert_eq!(f.yank(sel), None, "{sel}");
    }
}

#[test]
fn markdown_in_tool_input_is_not_hidden() {
    let block = json!({"type": "tool_use", "name": "Bash", "input": {"command": "echo *a* b"}});
    let f = Fixture::new("toolmd", &[vec![block]]);
    assert_eq!(f.yank("echo a b"), None);
    assert_eq!(f.yank("echo *a*\n  b").as_deref(), Some("echo *a* b"));
}

#[test]
fn does_not_match_inside_words() {
    let f = Fixture::new("words", &[vec![text("It took 2150 ms to concatenate")]]);
    for sel in ["15", "215", "150 ms", "cat"] {
        assert_eq!(f.yank(sel), None, "{sel}");
    }
    assert_eq!(f.yank("2150 ms").as_deref(), Some("2150 ms"));
}

#[test]
fn rejoins_split_words_only_as_a_last_resort() {
    let f = Fixture::new("split", &[vec![text("see log in"), text("see login")]]);
    assert_eq!(f.yank("see log\n  in").as_deref(), Some("see log in"));
    let f = Fixture::new("split2", &[vec![text("open /a/very/long/path now")]]);
    assert_eq!(
        f.yank("/a/very/lo\n  ng/path").as_deref(),
        Some("/a/very/long/path")
    );
    assert_eq!(f.yank("/a/very/lo\n\n  ng/path"), None);
}

#[test]
fn pairs_inline_markers() {
    let f = Fixture::new(
        "pairs",
        &[vec![text(
            "This is **bold** text, run `cargo test` now. A **big `x` deal** and ***both*** ok",
        )]],
    );
    for (sel, want) in [
        ("bold", "bold"),
        ("bold text", "**bold** text"),
        ("is bold", "is **bold**"),
        ("is bold text", "is **bold** text"),
        ("cargo test", "cargo test"),
        ("run cargo test", "run `cargo test`"),
        ("run cargo", "run cargo"),
        ("test now", "test now"),
        ("A big x", "A big `x`"),
        ("x deal and", "`x` deal and"),
        ("big x deal", "big `x` deal"),
        ("A big x deal", "A **big `x` deal**"),
        ("and both", "and ***both***"),
        ("both ok", "***both*** ok"),
    ] {
        assert_eq!(f.yank(sel).as_deref(), Some(want), "{sel}");
    }
}

#[test]
fn pairs_code_fences() {
    let f = Fixture::new(
        "fence",
        &[vec![text("Run:\n\n```sh\none\ntwo\n```\n\nDone.")]],
    );
    assert_eq!(f.yank("one\n  two").as_deref(), Some("one\ntwo"));
    assert_eq!(
        f.yank("Run:\n\n  one\n  two").as_deref(),
        Some("Run:\n\n```sh\none\ntwo\n```")
    );
    assert_eq!(f.yank("Run:\n\n  one").as_deref(), Some("Run:\n\none"));
}

#[test]
fn finds_links_with_and_without_url() {
    let f = Fixture::new("links", &[vec![text("see [the docs](http://x.y/z) now")]]);
    let all = Some("see [the docs](http://x.y/z) now");
    assert_eq!(f.yank("see the docs now").as_deref(), all);
    assert_eq!(f.yank("see the docs\n  (http://x.y/z) now").as_deref(), all);
    assert_eq!(
        f.yank("the docs (http://x.y/z)").as_deref(),
        Some("[the docs](http://x.y/z)")
    );
    assert_eq!(f.yank("http://x.y/z").as_deref(), Some("http://x.y/z"));
    assert_eq!(f.yank("see the").as_deref(), Some("see the"));
    assert_eq!(f.yank("docs now").as_deref(), Some("docs now"));
}

#[test]
fn finds_rendered_blocks() {
    let md = "## Title\n\n* one `x`\n* two\n\n1. a1\n   1. b1\n\n> quoted\n> more\n\n\
              | N | V |\n|---|---|\n| a | `b` |\n| c | d |\n\nA &amp; \\*b\\* ~~c~~";
    let f = Fixture::new("blocks", &[vec![text(md)]]);
    for (sel, want) in [
        ("● Title\n\n  - one x\n  - two", "Title\n\n* one `x`\n* two"),
        ("1. a1\n     a. b1", "1. a1\n   1. b1"),
        ("▎ quoted\n  ▎ more", "quoted\n> more"),
        (
            "  ┌───┬───┐\n  │ N │ V │\n  ├───┼───┤\n  │ a │ b │\n  ├───┼───┤\n  │ c │ d │\n  └───┴───┘",
            "| N | V |\n|---|---|\n| a | `b` |\n| c | d |",
        ),
        ("  │ a │ b │", "| a | `b` |"),
        ("A &amp; *b* ~~c~~", "A &amp; \\*b\\* ~~c~~"),
    ] {
        assert_eq!(f.yank(sel).as_deref(), Some(want), "{sel}");
    }
}

#[test]
fn finds_loose_and_deeply_nested_lists() {
    let md = "1. one `x`\n   1. a\n      1. b\n      2. c\n\n   ```sh\n   if a; then\n     b\n   fi\n   ```\n2. two";
    let f = Fixture::new("loose", &[vec![text(md)]]);
    assert_eq!(f.yank("  1. one x").as_deref(), Some("1. one `x`"));
    assert_eq!(f.yank("i. b\n        ii. c").as_deref(), Some("1. b\n2. c"));
    assert_eq!(
        f.yank("  if a; then\n    b").as_deref(),
        Some("if a; then\n  b")
    );
    assert_eq!(
        f.yank("ii. c\n\n  if a; then\n    b").as_deref(),
        Some("   2. c\n\nif a; then\n  b")
    );
}

#[test]
fn finds_wrapped_and_partial_table_rows() {
    let f = Fixture::new(
        "cells",
        &[vec![text(
            "| Key | Text |\n|---|---|\n| a | some long cell |\n| b | x |",
        )]],
    );
    let row = "│ a   │ some long │\n  │     │  cell     │";
    assert_eq!(f.yank(row).as_deref(), Some("| a | some long cell |"));
    assert_eq!(
        f.yank("cell │\n  ├─────┼────┤\n  │ b").as_deref(),
        Some("cell |\n| b")
    );
    // only a table may lose its bars
    let f = Fixture::new("bars", &[vec![text("run a b now")]]);
    assert_eq!(f.yank("a │ b"), None);
}
