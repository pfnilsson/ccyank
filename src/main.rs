//! ccyank: stdin = text yanked from the Claude Code TUI, stdout = the original.
//! Exits 1 if no match is found, so the caller can fall back.
use serde_json::Value;
use std::{env, fs, io::Read, path::PathBuf, process::exit, time::SystemTime};

const MAX_SESSIONS: usize = 3; // newest transcripts to search

/// Letters and digits only, plus the byte offset of each skeleton byte in `s`.
/// Wraps, indents, bullets and markdown markers all disappear.
fn skeleton(s: &str) -> (String, Vec<usize>) {
    let (mut out, mut map) = (String::new(), Vec::new());
    for (i, c) in s.char_indices().filter(|(_, c)| c.is_alphanumeric()) {
        out.push(c);
        map.resize(out.len(), i);
    }
    (out, map)
}

fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Project transcripts, newest first.
fn transcripts() -> Option<Vec<PathBuf>> {
    let base = env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(".claude")))?;
    let cwd = env::current_dir().ok()?;
    let slug: String = cwd
        .to_str()?
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let mut files: Vec<(SystemTime, PathBuf)> = fs::read_dir(base.join("projects").join(slug))
        .ok()?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    Some(files.into_iter().take(MAX_SESSIONS).map(|f| f.1).collect())
}

/// Every string in a tool call's input (commands, file contents, ...).
fn strings<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
    match v {
        Value::String(s) => out.push(s),
        Value::Array(a) => a.iter().for_each(|v| strings(v, out)),
        Value::Object(o) => o.values().for_each(|v| strings(v, out)),
        _ => {}
    }
}

/// Grow the match over the punctuation at the selection's edges.
fn widen(raw: &str, mut start: usize, mut end: usize, sel: &str) -> (usize, usize) {
    let head = sel.chars().take_while(|c| !c.is_alphanumeric()).filter(|c| !c.is_whitespace());
    for want in head.collect::<Vec<_>>().into_iter().rev() {
        let before = raw[..start].trim_end();
        if !before.ends_with(want) { break; }
        start = before.len() - want.len_utf8();
    }
    let tail = sel.chars().rev().take_while(|c| !c.is_alphanumeric()).filter(|c| !c.is_whitespace());
    for want in tail.collect::<Vec<_>>().into_iter().rev() {
        let after = raw[end..].trim_start();
        if !after.starts_with(want) { break; }
        end = raw.len() - after.len() + want.len_utf8();
    }
    // keep the first line's indentation so the block can be dedented as a whole
    let line = raw[..start].rfind('\n').map_or(0, |i| i + 1);
    if raw[line..start].trim().is_empty() { start = line; }
    (start, end)
}

fn dedent(s: &str) -> String {
    let indent = |l: &str| l.len() - l.trim_start_matches(' ').len();
    let n = s.lines().filter(|l| !l.trim().is_empty()).map(indent).min().unwrap_or(0);
    s.lines().map(|l| l.get(n..).unwrap_or("")).collect::<Vec<_>>().join("\n")
}

/// Drop the "· summary" tag the TUI appends to summarized messages.
fn untag(sel: &str) -> &str {
    let sel = sel.trim_end();
    sel.strip_suffix("summary")
        .and_then(|s| s.trim_end().strip_suffix('·'))
        .unwrap_or(sel)
}

fn find(sel: &str) -> Option<String> {
    let sel = untag(sel);
    let (needle, _) = skeleton(sel);
    if needle.is_empty() { return None; }
    let sel = sel.trim().trim_start_matches(['⏺', '●']);
    let exact = squash(sel);
    let mut fuzzy = None;
    for path in transcripts()? {
        let Ok(data) = fs::read_to_string(path) else { continue };
        for line in data.lines().rev() {
            if !line.contains("\"assistant\"") { continue; } // skip parsing big tool results
            let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
            if v["type"] != "assistant" { continue; }
            let mut texts = Vec::new();
            for block in v["message"]["content"].as_array().into_iter().flatten() {
                match block["type"].as_str() {
                    Some("text") => strings(&block["text"], &mut texts),
                    // the TUI shows these too, tagged "· summary"
                    Some("thinking") => strings(&block["thinking"], &mut texts),
                    Some("tool_use") => strings(&block["input"], &mut texts),
                    _ => {}
                }
            }
            for raw in texts {
                let (hay, map) = skeleton(raw);
                for (at, _) in hay.match_indices(&needle) {
                    let last = map[at + needle.len() - 1];
                    let end = last + raw[last..].chars().next()?.len_utf8();
                    let (s, e) = widen(raw, map[at], end, sel);
                    let hit = dedent(&raw[s..e]);
                    // same punctuation too: certain. Otherwise keep the newest.
                    if squash(&hit) == exact { return Some(hit); }
                    fuzzy.get_or_insert(hit);
                }
            }
        }
    }
    fuzzy
}

fn main() {
    let mut sel = String::new();
    if std::io::stdin().read_to_string(&mut sel).is_err() { exit(1) }
    match find(&sel) {
        Some(text) => print!("{text}"),
        None => exit(1),
    }
}
