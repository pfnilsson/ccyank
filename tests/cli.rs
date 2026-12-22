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
                .map(|b| format!("{}\n", json!({"type": "assistant", "message": {"content": [b]}})))
                .collect();
            let path = dir.join(format!("{i}.jsonl"));
            fs::write(&path, lines).unwrap();
            let age = std::time::Duration::from_secs(60 * (sessions.len() - i) as u64);
            let file = fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(std::time::SystemTime::now() - age).unwrap();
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
        child.stdin.take().unwrap().write_all(sel.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        out.status.success().then(|| String::from_utf8(out.stdout).unwrap())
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
    let f = Fixture::new("prose", &[vec![text("First paragraph that wraps.\n\nSecond one.")]]);
    assert_eq!(
        f.yank("● First paragraph\n  that wraps.\n\n  Second one.").as_deref(),
        Some("First paragraph that wraps.\n\nSecond one.")
    );
}

#[test]
fn keeps_real_newlines_and_relative_indent() {
    let f = Fixture::new("code", &[vec![text("Run:\n\n    if a; then\n      b --flag\n    fi\n")]]);
    assert_eq!(
        f.yank("      if a; then\n        b\n  --flag\n      fi").as_deref(),
        Some("if a; then\n  b --flag\nfi")
    );
}

#[test]
fn finds_tool_input() {
    let block = json!({"type": "tool_use", "input": {"command": "cargo build --release 2>&1 | tail"}});
    let f = Fixture::new("tool", &[vec![block]]);
    assert_eq!(
        f.yank("cargo build\n      --release 2>&1 | tail").as_deref(),
        Some("cargo build --release 2>&1 | tail")
    );
}

#[test]
fn finds_summary_with_and_without_its_tag() {
    let block = json!({"type": "thinking", "thinking": "The build is clean, so next I'll run it."});
    let f = Fixture::new("summary", &[vec![block]]);
    let want = Some("The build is clean, so next I'll run it.");
    assert_eq!(f.yank("● The build is clean, so\n  next I'll run it. ·\u{a0}summary").as_deref(), want);
    assert_eq!(f.yank("The build is clean, so\n  next I'll run it.").as_deref(), want);
}

#[test]
fn keeps_the_word_summary_in_ordinary_text() {
    let f = Fixture::new("word", &[vec![text("Here is a short summary")]]);
    assert_eq!(f.yank("Here is a\n  short summary").as_deref(), Some("Here is a short summary"));
}

#[test]
fn prefers_exact_punctuation_over_newer_fuzzy_match() {
    let f = Fixture::new("exact", &[vec![text("run foo-bar now")], vec![text("run foo_bar now")]]);
    assert_eq!(f.yank("run foo-bar\n  now").as_deref(), Some("run foo-bar now"));
}

#[test]
fn fails_without_a_match() {
    let f = Fixture::new("none", &[vec![text("something else")]]);
    assert_eq!(f.yank("not in the transcript"), None);
    assert_eq!(f.yank("  ───  "), None);
}
