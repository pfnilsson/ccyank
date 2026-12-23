//! ccyank: stdin = text yanked from the Claude Code TUI, stdout = the original.
//! Exits 1 if no match is found, so the caller can fall back.
mod render;

use render::{Gap, Glyph, Rendered};
use serde_json::Value;
use std::{env, fs, io, ops::Range, path::PathBuf, process::ExitCode, time::SystemTime};

const MAX_SESSIONS: usize = 3; // newest transcripts to search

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

/// Can whitespace in the selection stand for this whitespace in the source?
fn same_gap(sel: Gap, src: Gap) -> bool {
    match sel {
        Gap::None | Gap::Space => src == sel,
        Gap::Newline => true, // a wrap, possibly in the middle of a long word
        Gap::Blank => src >= Gap::Newline,
    }
}

/// Every place `sel` occurs in `text`, and whether that takes joining a split word.
fn matches<'a>(
    sel: &'a [Glyph],
    text: &'a [Glyph],
) -> impl Iterator<Item = (Range<usize>, bool)> + 'a {
    // is there a word running across the edge in front of `i`?
    let mid_word = |i: usize| {
        i > 0
            && text
                .get(i)
                .is_some_and(|g| g.gap == Gap::None && g.c.is_alphanumeric())
            && text[i - 1].c.is_alphanumeric()
    };
    text.windows(sel.len())
        .enumerate()
        .filter_map(move |(at, w)| {
            let same = sel
                .iter()
                .zip(w)
                .enumerate()
                .all(|(i, (s, t))| s.c == t.c && (i == 0 || same_gap(s.gap, t.gap)));
            let hit = at..at + sel.len();
            if !same || mid_word(hit.start) || mid_word(hit.end) {
                return None;
            }
            let joined = sel
                .iter()
                .zip(w)
                .skip(1)
                .any(|(s, t)| s.gap != Gap::None && t.gap == Gap::None);
            Some((hit, joined))
        })
}

/// The source of a match, with every marker in it paired: constructs that were selected
/// whole are completed, and markers of those cut in half are dropped.
fn extract(raw: &str, text: &Rendered, hit: Range<usize>) -> String {
    let mut start = text.glyphs[hit.start].src.start;
    let mut end = text.glyphs[hit.end - 1].src.end;
    let mut drop = Vec::new();
    for e in &text.elements {
        let g = &e.glyphs;
        if g.is_empty() || g.end <= hit.start || g.start >= hit.end {
            continue;
        }
        if hit.start <= g.start && g.end <= hit.end {
            if *g != hit || e.table {
                start = start.min(e.src.start);
                end = end.max(e.src.end);
            }
        } else if !e.table {
            // the other marker is outside the match already
            if hit.start > g.start {
                drop.push(e.close.clone());
            } else if hit.start < g.start {
                drop.push(e.open.clone());
            }
        }
    }
    // keep the first line's indentation so the block can be dedented as a whole
    let line = raw[..start].rfind('\n').map_or(0, |i| i + 1);
    if raw[line..start].trim().is_empty() {
        start = line;
    }
    let kept: String = raw[start..end]
        .char_indices()
        .filter(|(i, _)| !drop.iter().any(|d| d.contains(&(start + i))))
        .map(|(_, c)| c)
        .collect();
    dedent(kept.trim_end())
}

fn dedent(s: &str) -> String {
    let indent = |l: &str| l.len() - l.trim_start_matches(' ').len();
    let n = s
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(indent)
        .min()
        .unwrap_or(0);
    s.lines()
        .map(|l| l.get(n..).unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The TUI ends some messages with "· summary", which is not in the transcript.
fn strip_summary_tag(selection: &str) -> &str {
    let selection = selection.trim_end();
    selection
        .strip_suffix("summary")
        .and_then(|rest| rest.trim_end().strip_suffix('·'))
        .unwrap_or(selection)
}

/// Drop what the TUI draws in front of text: message bullets and quote bars.
fn undecorate(sel: &str) -> String {
    let lines = sel.trim().trim_start_matches(['⏺', '●']).lines();
    lines
        .map(|l| l.trim_start().strip_prefix('▎').unwrap_or(l))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The same with table borders dropped and cells that were wrapped put back together.
fn untable(sel: &str) -> String {
    let border = |c: char| ('\u{2500}'..='\u{257f}').contains(&c);
    let mut out: Vec<String> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    for line in sel.lines() {
        if line.contains('│') {
            for (i, cell) in line.split('│').enumerate() {
                if i == row.len() {
                    row.push(String::new());
                }
                if !cell.trim().is_empty() {
                    if !row[i].is_empty() {
                        row[i].push('\n');
                    }
                    row[i].push_str(cell.trim());
                }
            }
            continue;
        }
        if !row.is_empty() {
            out.push(std::mem::take(&mut row).join(" "));
        }
        // a border must not count as a blank line
        if line.trim().is_empty() || !line.trim().chars().all(border) {
            out.push(line.into());
        }
    }
    out.push(row.join(" "));
    out.join("\n")
}

fn find(sel: &str) -> Option<String> {
    let sel = strip_summary_tag(sel);
    if !sel.contains(char::is_alphanumeric) {
        return None;
    }
    let sel = undecorate(sel);
    let mut sels = vec![(Rendered::literal(&sel), false)];
    if sel.contains(['│', '─']) {
        sels.push((Rendered::literal(&untable(&sel)), true));
    }
    let mut joined_hit = None;
    for path in transcripts()? {
        let Ok(data) = fs::read_to_string(path) else {
            continue;
        };
        for line in data.lines().rev() {
            if !line.contains("\"assistant\"") {
                continue;
            } // skip parsing big tool results
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if v["type"] != "assistant" {
                continue;
            }
            for block in v["message"]["content"].as_array().into_iter().flatten() {
                let mut texts = Vec::new();
                let markdown = match block["type"].as_str() {
                    Some("text") => {
                        strings(&block["text"], &mut texts);
                        true
                    }
                    // the TUI shows these too, tagged "· summary"
                    Some("thinking") => {
                        strings(&block["thinking"], &mut texts);
                        true
                    }
                    Some("tool_use") => {
                        strings(&block["input"], &mut texts);
                        block["name"] == "ExitPlanMode" // plans are rendered
                    }
                    _ => false,
                };
                for raw in texts {
                    let mut views = Vec::new();
                    if markdown {
                        views.extend([
                            Rendered::markdown(raw, true),
                            Rendered::markdown(raw, false),
                        ]);
                    }
                    views.push(Rendered::literal(raw));
                    for (view, (sel, table)) in
                        views.iter().flat_map(|v| sels.iter().map(move |s| (v, s)))
                    {
                        for (hit, joined) in matches(&sel.glyphs, &view.glyphs) {
                            if *table && !view.has_table(&hit) {
                                continue;
                            }
                            // a newline that was no whitespace at all is only a guess,
                            // so keep looking for a match that does not need it
                            if !joined {
                                return Some(extract(raw, view, hit));
                            }
                            joined_hit.get_or_insert_with(|| extract(raw, view, hit));
                        }
                    }
                }
            }
        }
    }
    joined_hit
}

fn main() -> ExitCode {
    let Ok(selection) = io::read_to_string(io::stdin()) else {
        return ExitCode::FAILURE;
    };

    let Some(original) = find(&selection) else {
        return ExitCode::FAILURE;
    };

    print!("{original}");
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_only_a_whole_summary_tag() {
        for (selection, want) in [
            ("I'll run it. · summary", "I'll run it. "),
            ("I'll run it. ·\u{a0}summary\n", "I'll run it. "),
            ("I'll run it. ·\n  summary", "I'll run it. "),
            ("a short summary", "a short summary"),
            ("· summary of changes", "· summary of changes"),
            ("", ""),
        ] {
            assert_eq!(strip_summary_tag(selection), want, "{selection:?}");
        }
    }
}
