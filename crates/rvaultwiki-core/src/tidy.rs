//! Offline, deterministic "Tidy": clean up stream-of-thought text.
//!
//! * trims trailing spaces and collapses runs of 3+ blank lines to one
//! * normalises `•`, `–`, `—`, `*` bullets to `- `
//! * turns tab-separated blocks into Markdown tables
//! * pretty-prints standalone JSON into a ```json block
//! * folds long log / stack-trace runs into a collapsible `<details>` block
//!
//! Existing fenced code, `<details>` blocks, `[[links]]` and
//! `[[secret:…]]` placeholders are never changed. Running it twice gives the
//! same result as running it once.

use std::sync::OnceLock;

use regex::Regex;

/// Minimum consecutive log-like lines before they are folded away.
pub const MIN_LOG_LINES: usize = 10;

/// A line of output plus whether tidy must leave it alone.
type Out = Vec<(String, bool)>;

/// Tidy `text`. Returns the input unchanged (modulo line endings) when there
/// is nothing to do.
pub fn tidy(text: &str) -> String {
    let ended_with_newline = text.ends_with('\n');
    let normalised = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalised.split('\n').collect();

    let mut out: Out = Vec::new();
    let mut i = 0;
    let mut loose: Vec<String> = Vec::new();
    while i < lines.len() {
        let line = lines[i];
        let t = line.trim_start();
        if let Some(fence) = fence_open(t) {
            flush_loose(&mut loose, &mut out);
            let mut j = i + 1;
            out.push((line.trim_end().to_string(), true));
            while j < lines.len() {
                let closes = fence_closes(lines[j].trim_start(), fence);
                out.push((lines[j].to_string(), true));
                j += 1;
                if closes {
                    break;
                }
            }
            i = j;
        } else if t.starts_with("<details") {
            flush_loose(&mut loose, &mut out);
            let mut j = i;
            while j < lines.len() {
                out.push((lines[j].to_string(), true));
                j += 1;
                if lines[j - 1].contains("</details>") {
                    break;
                }
            }
            i = j;
        } else {
            loose.push(line.to_string());
            i += 1;
        }
    }
    flush_loose(&mut loose, &mut out);

    // Collapse 3+ blank (non-verbatim) lines into one; drop trailing blanks.
    let mut result: Vec<String> = Vec::with_capacity(out.len());
    let mut idx = 0;
    while idx < out.len() {
        if !out[idx].1 && out[idx].0.is_empty() {
            let mut j = idx;
            while j < out.len() && !out[j].1 && out[j].0.is_empty() {
                j += 1;
            }
            let run = j - idx;
            let keep = if run >= 3 { 1 } else { run };
            for _ in 0..keep {
                result.push(String::new());
            }
            idx = j;
        } else {
            result.push(out[idx].0.clone());
            idx += 1;
        }
    }
    while result.last().is_some_and(|l| l.is_empty()) {
        result.pop();
    }
    let mut s = result.join("\n");
    if ended_with_newline && !s.is_empty() {
        s.push('\n');
    }
    s
}

fn flush_loose(loose: &mut Vec<String>, out: &mut Out) {
    if loose.is_empty() {
        return;
    }
    let lines = std::mem::take(loose);
    for item in split_logs(&lines) {
        match item {
            Item::Raw(l) => out.extend(l.into_iter().map(|x| (x, true))),
            Item::Lines(l) => {
                for item in split_json(&l) {
                    match item {
                        Item::Raw(l) => out.extend(l.into_iter().map(|x| (x, true))),
                        Item::Lines(l) => {
                            for item in split_tables(&l) {
                                match item {
                                    Item::Raw(l) => out.extend(l.into_iter().map(|x| (x, true))),
                                    Item::Lines(l) => {
                                        out.extend(l.iter().map(|x| (clean_line(x), false)))
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

enum Item {
    /// Still to be tidied.
    Lines(Vec<String>),
    /// Final output; must not be touched again.
    Raw(Vec<String>),
}

// ---------------------------------------------------------------- fences

/// `(char, length)` of an opening code fence.
fn fence_open(t: &str) -> Option<(char, usize)> {
    let c = t.chars().next()?;
    if c != '`' && c != '~' {
        return None;
    }
    let n = t.chars().take_while(|x| *x == c).count();
    (n >= 3).then_some((c, n))
}

fn fence_closes(t: &str, (c, n): (char, usize)) -> bool {
    let k = t.chars().take_while(|x| *x == c).count();
    k >= n && t[k * c.len_utf8()..].trim().is_empty()
}

// ---------------------------------------------------------------- logs

fn log_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?x)
            \b\d{4}-\d{2}-\d{2}[T\x20]\d{2}:\d{2}      # ISO-ish timestamp
            | \b\d{1,2}:\d{2}:\d{2}\b                  # clock time
            | \b(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)\x20+\d{1,2}\x20\d{2}:\d{2}:\d{2}
            | \b(?:TRACE|DEBUG|INFO|NOTICE|WARN|WARNING|ERROR|FATAL|CRITICAL|SEVERE)\b
            | ^\s*at\s+[\w$.<>\[\]/:()-]+ 
            | ^\s*File\x20\x22.*\x22,\x20line\x20\d+
            | ^\s*Traceback\x20\(most\x20recent
            | ^\s*Caused\x20by:
            | ^\s*\#\d+\s+0x[0-9a-fA-F]+
            | ^\s*\.\.\.\x20\d+\x20(?:more|common)
            | ^\s*(?:thread\x20'[^']*'\x20panicked|stack\x20backtrace:)
            ",
        )
        .expect("valid regex")
    })
}

fn is_log_line(l: &str) -> bool {
    !l.trim().is_empty() && log_re().is_match(l)
}

/// Fold runs of ≥ [`MIN_LOG_LINES`] consecutive log-like lines (indented
/// continuation lines may sit between them).
fn split_logs(lines: &[String]) -> Vec<Item> {
    let mut items = Vec::new();
    let mut plain: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if is_log_line(&lines[i]) {
            let mut end = i; // last log-like line of the run
            let mut j = i + 1;
            while j < lines.len() {
                if is_log_line(&lines[j]) {
                    end = j;
                    j += 1;
                } else if !lines[j].trim().is_empty() && lines[j].starts_with(char::is_whitespace) {
                    j += 1;
                } else {
                    break;
                }
            }
            let run = &lines[i..=end];
            if run.len() >= MIN_LOG_LINES {
                if !plain.is_empty() {
                    items.push(Item::Lines(std::mem::take(&mut plain)));
                }
                items.push(Item::Raw(log_block(run)));
                i = end + 1;
                continue;
            }
        }
        plain.push(lines[i].clone());
        i += 1;
    }
    if !plain.is_empty() {
        items.push(Item::Lines(plain));
    }
    items
}

fn fence_for(content: &[String]) -> String {
    let longest = content
        .iter()
        .map(|l| {
            let mut best = 0;
            let mut cur = 0;
            for c in l.chars() {
                if c == '`' {
                    cur += 1;
                    best = best.max(cur);
                } else {
                    cur = 0;
                }
            }
            best
        })
        .max()
        .unwrap_or(0);
    "`".repeat(longest.max(2) + 1)
}

fn log_block(run: &[String]) -> Vec<String> {
    let body: Vec<String> = run.iter().map(|l| l.trim_end().to_string()).collect();
    let fence = fence_for(&body);
    let mut out = vec![
        format!(
            "<details><summary>Log output ({} lines)</summary>",
            body.len()
        ),
        String::new(),
        fence.clone(),
    ];
    out.extend(body);
    out.push(fence);
    out.push(String::new());
    out.push("</details>".to_string());
    out
}

// ---------------------------------------------------------------- json

fn split_json(lines: &[String]) -> Vec<Item> {
    let mut items = Vec::new();
    let mut plain: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim().is_empty() {
            plain.push(lines[i].clone());
            i += 1;
            continue;
        }
        // paragraph = consecutive non-blank lines
        let mut j = i;
        while j < lines.len() && !lines[j].trim().is_empty() {
            j += 1;
        }
        let para = &lines[i..j];
        if let Some(pretty) = pretty_json(para) {
            if !plain.is_empty() {
                items.push(Item::Lines(std::mem::take(&mut plain)));
            }
            let mut block = vec!["```json".to_string()];
            block.extend(pretty.lines().map(str::to_string));
            block.push("```".to_string());
            items.push(Item::Raw(block));
        } else {
            plain.extend(para.iter().cloned());
        }
        i = j;
    }
    if !plain.is_empty() {
        items.push(Item::Lines(plain));
    }
    items
}

fn pretty_json(para: &[String]) -> Option<String> {
    let text = para.join("\n");
    let t = text.trim();
    let first = t.chars().next()?;
    if first != '{' && first != '[' {
        return None;
    }
    // `[[Wiki Link]]` style text and footnote-like `[1]` are not JSON.
    if t.starts_with("[[") && para.len() == 1 {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(t).ok()?;
    let worthwhile = match &v {
        serde_json::Value::Object(m) => !m.is_empty(),
        serde_json::Value::Array(a) => a.len() >= 2 || a.iter().any(|x| x.is_object()),
        _ => false,
    };
    worthwhile
        .then(|| serde_json::to_string_pretty(&v).ok())
        .flatten()
}

// ---------------------------------------------------------------- tables

fn tab_cells(l: &str) -> Option<Vec<String>> {
    // Leading tabs are indentation, a trailing tab is an empty last cell.
    let t = l.trim_start_matches([' ', '\t']).trim_end_matches(' ');
    if !t.contains('\t') {
        return None;
    }
    let cells: Vec<String> = t.split('\t').map(|c| c.trim().to_string()).collect();
    (cells.len() >= 2).then_some(cells)
}

fn split_tables(lines: &[String]) -> Vec<Item> {
    let mut items = Vec::new();
    let mut plain: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if let Some(first) = tab_cells(&lines[i]) {
            let width = first.len();
            let mut rows = vec![first];
            let mut j = i + 1;
            while j < lines.len() {
                match tab_cells(&lines[j]) {
                    Some(c) if c.len() == width => {
                        rows.push(c);
                        j += 1;
                    }
                    _ => break,
                }
            }
            if rows.len() >= 2 {
                if !plain.is_empty() {
                    items.push(Item::Lines(std::mem::take(&mut plain)));
                }
                items.push(Item::Raw(markdown_table(&rows)));
                i = j;
                continue;
            }
        }
        plain.push(lines[i].clone());
        i += 1;
    }
    if !plain.is_empty() {
        items.push(Item::Lines(plain));
    }
    items
}

/// Escape `|` in a cell, except inside `[[…]]` (wiki links / secret chips).
fn escape_cell(c: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    let b: Vec<char> = c.chars().collect();
    let mut i = 0;
    while i < b.len() {
        if b[i] == '[' && b.get(i + 1) == Some(&'[') {
            depth += 1;
            out.push_str("[[");
            i += 2;
        } else if b[i] == ']' && b.get(i + 1) == Some(&']') && depth > 0 {
            depth -= 1;
            out.push_str("]]");
            i += 2;
        } else if b[i] == '|' && depth == 0 {
            out.push_str("\\|");
            i += 1;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

fn markdown_table(rows: &[Vec<String>]) -> Vec<String> {
    let row = |r: &Vec<String>| {
        format!(
            "| {} |",
            r.iter()
                .map(|c| escape_cell(c))
                .collect::<Vec<_>>()
                .join(" | ")
        )
    };
    let mut out = vec![row(&rows[0])];
    out.push(format!("|{}|", vec![" --- "; rows[0].len()].join("|")));
    out.extend(rows[1..].iter().map(row));
    out
}

// ---------------------------------------------------------------- lines

fn bullet_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(\s*)[•◦▪●·–—*]\s+(\S.*)$").expect("valid regex"))
}

fn hr_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s*(\*\s*){3,}$").expect("valid regex"))
}

/// Trim trailing whitespace and normalise the bullet prefix.
fn clean_line(l: &str) -> String {
    let l = l.trim_end();
    if hr_re().is_match(l) {
        return l.to_string();
    }
    match bullet_re().captures(l) {
        Some(c) => format!("{}- {}", &c[1], &c[2]),
        None => l.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_and_collapses_blank_lines() {
        let t = tidy("hello   \nworld\t \n\n\n\n\nnext\n\n\nkeep two\n");
        assert_eq!(t, "hello\nworld\n\nnext\n\n\nkeep two\n");
    }

    #[test]
    fn normalises_bullets() {
        let t =
            tidy("• one\n– two\n— three\n* four\n  ◦ nested\n-already\n- fine\n**bold** text\n");
        assert_eq!(
            t,
            "- one\n- two\n- three\n- four\n  - nested\n-already\n- fine\n**bold** text\n"
        );
        assert_eq!(tidy("* * *\n"), "* * *\n", "horizontal rule untouched");
        assert_eq!(tidy("–5 degrees"), "–5 degrees", "no space → not a bullet");
    }

    #[test]
    fn tab_blocks_become_tables() {
        let t = tidy("Name\tRole\nAda\tEngineer\nBob\t\n\nafter\n");
        assert_eq!(
            t,
            "| Name | Role |\n| --- | --- |\n| Ada | Engineer |\n| Bob |  |\n\nafter\n"
        );
    }

    #[test]
    fn single_tab_line_or_ragged_rows_are_left_alone() {
        assert_eq!(tidy("a\tb\n"), "a\tb\n");
        assert_eq!(tidy("\tindented\n\tmore\n"), "\tindented\n\tmore\n");
        assert_eq!(tidy("a\tb\nc\td\te\n"), "a\tb\nc\td\te\n");
    }

    #[test]
    fn table_cells_keep_wiki_and_secret_pipes() {
        let t = tidy("Key\tValue\nx|y\t[[secret:123|DB pw]]\n");
        assert!(t.contains("| x\\|y | [[secret:123|DB pw]] |"), "{t}");
    }

    #[test]
    fn json_objects_are_pretty_printed_in_order() {
        let t = tidy("notes\n\n{\"zeta\":1,\"alpha\":{\"b\":[1,2]}}\n\nmore\n");
        assert_eq!(
            t,
            "notes\n\n```json\n{\n  \"zeta\": 1,\n  \"alpha\": {\n    \"b\": [\n      1,\n      2\n    ]\n  }\n}\n```\n\nmore\n"
        );
    }

    #[test]
    fn multi_line_json_arrays_and_non_json() {
        let t = tidy("[\n{\"a\":1},\n{\"a\":2}\n]\n");
        assert!(t.starts_with("```json\n[\n  {"), "{t}");
        // not JSON / not standalone: left as is
        assert_eq!(tidy("{not json}\n"), "{not json}\n");
        assert_eq!(tidy("[[Home Page]]\n"), "[[Home Page]]\n");
        assert_eq!(tidy("[1]\n"), "[1]\n");
        assert_eq!(tidy("{}\n"), "{}\n");
        assert_eq!(tidy("see {\"a\":1} inline\n"), "see {\"a\":1} inline\n");
    }

    fn log_lines(n: usize) -> String {
        (0..n)
            .map(|i| format!("2026-12-11 10:00:{i:02} INFO service started step {i}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn long_log_runs_are_folded() {
        let t = tidy(&format!("before\n{}\nafter\n", log_lines(10)));
        assert!(t.starts_with("before\n<details><summary>Log output (10 lines)</summary>\n\n```\n2026-12-11 10:00:00 INFO"), "{t}");
        assert!(t.ends_with("```\n\n</details>\nafter\n"), "{t}");
    }

    #[test]
    fn short_log_runs_are_left_alone() {
        let s = format!("{}\n", log_lines(9));
        assert_eq!(tidy(&s), s);
    }

    #[test]
    fn stack_traces_are_folded() {
        let mut s =
            String::from("Exception in thread main java.lang.IllegalStateException: boom ERROR\n");
        for i in 0..10 {
            s.push_str(&format!(
                "    at com.example.Thing.run{i}(Thing.java:{i})\n"
            ));
        }
        s.push_str("Caused by: java.io.IOException\n");
        let t = tidy(&s);
        assert!(t.contains("Log output (12 lines)"), "{t}");
    }

    #[test]
    fn log_fence_grows_when_content_has_backticks() {
        let mut lines: Vec<String> = (0..10).map(|i| format!("INFO line {i}")).collect();
        lines[3] = "INFO ``` inside".to_string();
        let t = tidy(&lines.join("\n"));
        assert!(t.contains("\n````\nINFO line 0"), "{t}");
        assert!(t.contains("INFO line 9\n````\n\n</details>"), "{t}");
    }

    #[test]
    fn existing_fences_details_links_and_secrets_are_untouched() {
        let src = "```\n• keep   \n\n\n\n\t\ta\tb\n```\n<details>\n<summary>x</summary>\n\n\n\n* keep\n</details>\nsee [[My  Page]] and [[secret:abc|API key]]   \n";
        let t = tidy(src);
        assert_eq!(
            t,
            "```\n• keep   \n\n\n\n\t\ta\tb\n```\n<details>\n<summary>x</summary>\n\n\n\n* keep\n</details>\nsee [[My  Page]] and [[secret:abc|API key]]\n"
        );
    }

    #[test]
    fn unclosed_fence_is_verbatim_to_the_end() {
        let src = "~~~\n* a   \n\n\n\n\nb";
        assert_eq!(tidy(src), src);
    }

    #[test]
    fn crlf_and_trailing_newline() {
        assert_eq!(tidy("a  \r\nb\r\n"), "a\nb\n");
        assert_eq!(tidy("a\n\n\n"), "a\n");
        assert_eq!(tidy("a"), "a");
        assert_eq!(tidy(""), "");
    }

    #[test]
    fn idempotent() {
        let src = format!(
            "• a  \n– b\n\n\n\n\nName\tRole\nAda\tEng\n\n{{\"k\":[1,2]}}\n\n{}\n```\n* x\n```\n",
            log_lines(12)
        );
        let once = tidy(&src);
        assert_ne!(once, src);
        assert_eq!(tidy(&once), once);
    }
}
