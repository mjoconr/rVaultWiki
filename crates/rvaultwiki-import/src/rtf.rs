//! Small, dependency-free RTF → Markdown converter for the RTF that Cocoa
//! (TextEdit / VoodooPad) writes.
//!
//! Handles Unicode (`\uN` with `\ucN` fallback skipping, surrogate pairs),
//! hex escapes (`\'xx`) in Windows-1252 or MacRoman, paragraphs, line
//! breaks, tabs, bold / italic, large-font headings, `HYPERLINK` fields,
//! list markers (`\listtext`), simple tables (`\cell` / `\row`) and
//! `\NeXTGraphic` attachment references, while skipping font / colour /
//! style tables, document info, headers / footers, pictures and every
//! ignorable `\*` destination.

/// Result of a conversion.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RtfMarkdown {
    pub markdown: String,
    /// File names referenced by `\NeXTGraphic` attachments, in order. Each
    /// appears in the Markdown as `![name](<attachment:name>)`.
    pub attachments: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dest {
    Normal,
    Skip,
    FldInst,
    FldRslt,
    ListText,
    Graphic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Codepage {
    Windows1252,
    MacRoman,
}

#[derive(Debug, Clone)]
struct State {
    dest: Dest,
    /// This group started `dest` (so it finalises it on close).
    dest_owner: bool,
    field_owner: bool,
    bold: bool,
    italic: bool,
    fs: i32,
    uc: usize,
}

impl Default for State {
    fn default() -> Self {
        Self {
            dest: Dest::Normal,
            dest_owner: false,
            field_owner: false,
            bold: false,
            italic: false,
            fs: 24,
            uc: 1,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Run {
    text: String,
    bold: bool,
    italic: bool,
    link: Option<String>,
    fs: i32,
}

#[derive(Debug, Default)]
struct Field {
    inst: String,
    result: Vec<Run>,
}

const SKIP_DESTINATIONS: &[&str] = &[
    "fonttbl",
    "colortbl",
    "expandedcolortbl",
    "stylesheet",
    "info",
    "header",
    "headerl",
    "headerr",
    "headerf",
    "footer",
    "footerl",
    "footerr",
    "footerf",
    "pict",
    "listtable",
    "listoverridetable",
    "themedata",
    "colorschememapping",
    "latentstyles",
    "datastore",
    "xmlnstbl",
    "rsidtbl",
    "generator",
    "mmathPr",
    "pgdsctbl",
    "revtbl",
    "filetbl",
    "pn",
    "footnote",
    "annotation",
    "atnid",
    "atnauthor",
    "bkmkstart",
    "bkmkend",
    "objdata",
    "shpinst",
    "nonshppict",
    "blipuid",
    "NeXTHelpMarker",
    "NeXTHelpLink",
    "fldtype",
    "userprops",
    "docvar",
    "template",
    "operator",
    "author",
    "title",
    "company",
];

struct Converter {
    stack: Vec<State>,
    st: State,
    codepage: Codepage,
    out: String,
    line: Vec<Run>,
    line_prefix: String,
    ilvl: usize,
    intbl: bool,
    cells: Vec<String>,
    table_header_done: bool,
    fields: Vec<Field>,
    listtext: String,
    graphic: String,
    attachments: Vec<String>,
    skip_chars: usize,
    pending_high: Option<u16>,
    ignorable_next: bool,
    drop_next_attachment_char: bool,
}

fn decode_byte(b: u8, cp: Codepage) -> char {
    if b < 0x80 {
        return char::from(b);
    }
    match cp {
        Codepage::Windows1252 => {
            const W: [char; 32] = [
                '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}',
                'Ž', '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›',
                'œ', '\u{9d}', 'ž', 'Ÿ',
            ];
            if b < 0xA0 {
                W[usize::from(b - 0x80)]
            } else {
                char::from(b)
            }
        }
        Codepage::MacRoman => {
            const M: [char; 128] = [
                'Ä', 'Å', 'Ç', 'É', 'Ñ', 'Ö', 'Ü', 'á', 'à', 'â', 'ä', 'ã', 'å', 'ç', 'é', 'è',
                'ê', 'ë', 'í', 'ì', 'î', 'ï', 'ñ', 'ó', 'ò', 'ô', 'ö', 'õ', 'ú', 'ù', 'û', 'ü',
                '†', '°', '¢', '£', '§', '•', '¶', 'ß', '®', '©', '™', '´', '¨', '≠', 'Æ', 'Ø',
                '∞', '±', '≤', '≥', '¥', 'µ', '∂', '∑', '∏', 'π', '∫', 'ª', 'º', 'Ω', 'æ', 'ø',
                '¿', '¡', '¬', '√', 'ƒ', '≈', '∆', '«', '»', '…', '\u{a0}', 'À', 'Ã', 'Õ', 'Œ',
                'œ', '–', '—', '“', '”', '‘', '’', '÷', '◊', 'ÿ', 'Ÿ', '⁄', '€', '‹', '›', 'ﬁ',
                'ﬂ', '‡', '·', '‚', '„', '‰', 'Â', 'Ê', 'Á', 'Ë', 'È', 'Í', 'Î', 'Ï', 'Ì', 'Ó',
                'Ô', '\u{f8ff}', 'Ò', 'Ú', 'Û', 'Ù', 'ı', 'ˆ', '˜', '¯', '˘', '˙', '˚', '¸', '˝',
                '˛', 'ˇ',
            ];
            M[usize::from(b - 0x80)]
        }
    }
}

impl Converter {
    fn new() -> Self {
        Self {
            stack: Vec::new(),
            st: State::default(),
            codepage: Codepage::Windows1252,
            out: String::new(),
            line: Vec::new(),
            line_prefix: String::new(),
            ilvl: 0,
            intbl: false,
            cells: Vec::new(),
            table_header_done: false,
            fields: Vec::new(),
            listtext: String::new(),
            graphic: String::new(),
            attachments: Vec::new(),
            skip_chars: 0,
            pending_high: None,
            ignorable_next: false,
            drop_next_attachment_char: false,
        }
    }

    fn set_dest(&mut self, d: Dest) {
        self.st.dest = d;
        self.st.dest_owner = true;
    }

    /// Emit one decoded character (after `\uc` skipping).
    fn emit_char(&mut self, c: char) {
        if self.skip_chars > 0 {
            self.skip_chars -= 1;
            return;
        }
        self.emit_raw(c);
    }

    fn emit_raw(&mut self, c: char) {
        if c == '\u{fffc}' {
            return;
        }
        if self.drop_next_attachment_char {
            self.drop_next_attachment_char = false;
            if c == '¬' {
                return;
            }
        }
        let c = match c {
            '\u{a0}' => ' ',
            '\u{2028}' | '\u{2029}' => {
                self.end_line();
                return;
            }
            c => c,
        };
        match self.st.dest {
            Dest::Skip => {}
            Dest::FldInst => self.push_inst(c),
            Dest::ListText => self.listtext.push(c),
            Dest::Graphic => self.graphic.push(c),
            Dest::FldRslt | Dest::Normal => self.push_text(&c.to_string()),
        }
    }

    fn push_inst(&mut self, c: char) {
        if let Some(f) = self.fields.last_mut() {
            f.inst.push(c);
        }
    }

    fn push_text(&mut self, s: &str) {
        let run = Run {
            text: s.to_string(),
            bold: self.st.bold,
            italic: self.st.italic,
            link: None,
            fs: self.st.fs,
        };
        let target = if self.st.dest == Dest::FldRslt {
            match self.fields.last_mut() {
                Some(f) => &mut f.result,
                None => &mut self.line,
            }
        } else {
            &mut self.line
        };
        push_run(target, run);
    }

    fn end_line(&mut self) {
        if matches!(
            self.st.dest,
            Dest::Skip | Dest::FldInst | Dest::ListText | Dest::Graphic
        ) {
            return;
        }
        if self.st.dest == Dest::FldRslt {
            self.push_text("\n");
            return;
        }
        if self.intbl {
            // Paragraph break inside a table cell.
            self.push_text("<br>");
            return;
        }
        let rendered = render_line(&self.line);
        if !self.cells.is_empty() {
            self.cells.clear();
        }
        self.table_header_done = false;
        self.out.push_str(&self.line_prefix);
        self.out.push_str(&rendered);
        self.out.push('\n');
        self.line.clear();
        self.line_prefix.clear();
    }

    fn end_cell(&mut self) {
        let rendered = render_line(&self.line).replace('|', "\\|");
        self.cells.push(rendered.trim().to_string());
        self.line.clear();
    }

    fn end_row(&mut self) {
        if !self.line.is_empty() {
            self.end_cell();
        }
        if self.cells.is_empty() {
            return;
        }
        self.out.push_str("| ");
        self.out.push_str(&self.cells.join(" | "));
        self.out.push_str(" |\n");
        if !self.table_header_done {
            self.out.push('|');
            for _ in &self.cells {
                self.out.push_str(" --- |");
            }
            self.out.push('\n');
            self.table_header_done = true;
        }
        self.cells.clear();
        self.intbl = false;
    }

    fn open_group(&mut self) {
        self.stack.push(self.st.clone());
        self.st.dest_owner = false;
        self.st.field_owner = false;
    }

    fn close_group(&mut self) {
        let closing = self.st.clone();
        if closing.dest_owner {
            match closing.dest {
                Dest::ListText => {
                    let marker = self.listtext.trim().to_string();
                    self.listtext.clear();
                    let indent = "  ".repeat(self.ilvl);
                    let m = if marker.is_empty() {
                        String::new()
                    } else if matches!(
                        marker.as_str(),
                        "•" | "◦" | "▪" | "‣" | "⁃" | "–" | "-" | "*" | "·" | ""
                    ) {
                        "- ".to_string()
                    } else if marker
                        .trim_end_matches(['.', ')'])
                        .chars()
                        .all(|c| c.is_ascii_digit())
                    {
                        format!("{}. ", marker.trim_end_matches(['.', ')']))
                    } else {
                        format!("{marker} ")
                    };
                    self.line_prefix = format!("{indent}{m}");
                }
                Dest::Graphic => {
                    let name = self
                        .graphic
                        .split('\u{0}')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    self.graphic.clear();
                    if let Some(prev) = self.stack.last() {
                        // Emit into the parent destination.
                        let saved = self.st.dest;
                        self.st.dest = prev.dest;
                        if !name.is_empty() && matches!(prev.dest, Dest::Normal | Dest::FldRslt) {
                            self.push_text(&format!("![{name}](<attachment:{name}>)"));
                            self.attachments.push(name);
                        }
                        self.st.dest = saved;
                    }
                    self.drop_next_attachment_char = true;
                }
                _ => {}
            }
        }
        if closing.field_owner {
            if let Some(f) = self.fields.pop() {
                let inst = f.inst.trim().to_string();
                let text: String = f.result.iter().map(|r| r.text.as_str()).collect();
                let url = hyperlink_target(&inst);
                let parent_is_rslt = self.stack.last().is_some_and(|s| s.dest == Dest::FldRslt);
                let target = if parent_is_rslt {
                    match self.fields.last_mut() {
                        Some(pf) => &mut pf.result,
                        None => &mut self.line,
                    }
                } else {
                    &mut self.line
                };
                match url {
                    Some(url) => push_run(
                        target,
                        Run {
                            text: if text.trim().is_empty() {
                                url.clone()
                            } else {
                                text
                            },
                            bold: false,
                            italic: false,
                            link: Some(url),
                            fs: 24,
                        },
                    ),
                    None => {
                        for r in f.result {
                            push_run(target, r);
                        }
                    }
                }
            }
        }
        self.st = self.stack.pop().unwrap_or_default();
    }

    fn control_word(&mut self, word: &str, param: Option<i32>) {
        let ignorable = std::mem::take(&mut self.ignorable_next);
        // Destinations.
        match word {
            "fldinst" => {
                self.set_dest(Dest::FldInst);
                return;
            }
            "fldrslt" => {
                self.set_dest(Dest::FldRslt);
                return;
            }
            "field" => {
                self.fields.push(Field::default());
                self.st.field_owner = true;
                return;
            }
            "listtext" | "pntext" => {
                self.listtext.clear();
                self.set_dest(Dest::ListText);
                return;
            }
            "NeXTGraphic" => {
                self.graphic.clear();
                self.set_dest(Dest::Graphic);
                return;
            }
            _ => {}
        }
        if ignorable || SKIP_DESTINATIONS.contains(&word) {
            self.set_dest(Dest::Skip);
            return;
        }
        if self.st.dest == Dest::Skip {
            return;
        }
        if self.st.dest == Dest::Graphic {
            // Everything after the file name (\width…) is metadata.
            if !self.graphic.is_empty() {
                self.graphic.push('\u{0}');
            }
            return;
        }
        match word {
            "ansi" => self.codepage = Codepage::Windows1252,
            "mac" => self.codepage = Codepage::MacRoman,
            "ansicpg" => {
                self.codepage = if param == Some(10000) {
                    Codepage::MacRoman
                } else {
                    Codepage::Windows1252
                }
            }
            "uc" => self.st.uc = usize::try_from(param.unwrap_or(1)).unwrap_or(1),
            "u" => {
                let mut v = param.unwrap_or(0);
                if v < 0 {
                    v += 65_536;
                }
                let unit = u16::try_from(v).unwrap_or(0xfffd);
                self.emit_unicode(unit);
                self.skip_chars = self.st.uc;
            }
            "par" | "sect" | "page" => self.end_line(),
            "line" => self.end_line(),
            "tab" => self.emit_raw('\t'),
            "cell" | "nestcell" => self.end_cell(),
            "row" | "nestrow" => self.end_row(),
            "intbl" => self.intbl = true,
            "pard" => {
                self.ilvl = 0;
                self.intbl = false;
            }
            "ilvl" => self.ilvl = usize::try_from(param.unwrap_or(0)).unwrap_or(0).min(8),
            "plain" => {
                self.st.bold = false;
                self.st.italic = false;
                self.st.fs = 24;
            }
            "b" => self.st.bold = param != Some(0),
            "i" => self.st.italic = param != Some(0),
            "fs" => self.st.fs = param.unwrap_or(24),
            "emdash" => self.emit_raw('—'),
            "endash" => self.emit_raw('–'),
            "bullet" => self.emit_raw('•'),
            "lquote" => self.emit_raw('‘'),
            "rquote" => self.emit_raw('’'),
            "ldblquote" => self.emit_raw('“'),
            "rdblquote" => self.emit_raw('”'),
            _ => {}
        }
    }

    fn emit_unicode(&mut self, unit: u16) {
        if (0xD800..0xDC00).contains(&unit) {
            self.pending_high = Some(unit);
            return;
        }
        if (0xDC00..0xE000).contains(&unit) {
            if let Some(hi) = self.pending_high.take() {
                let c = 0x10000 + ((u32::from(hi) - 0xD800) << 10) + (u32::from(unit) - 0xDC00);
                self.emit_raw(char::from_u32(c).unwrap_or('\u{fffd}'));
            }
            return;
        }
        self.pending_high = None;
        self.emit_raw(char::from_u32(u32::from(unit)).unwrap_or('\u{fffd}'));
    }

    fn run(mut self, b: &[u8]) -> RtfMarkdown {
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'{' => {
                    self.open_group();
                    i += 1;
                }
                b'}' => {
                    self.close_group();
                    i += 1;
                }
                b'\\' => {
                    i += 1;
                    let Some(&c) = b.get(i) else { break };
                    if c.is_ascii_alphabetic() {
                        let start = i;
                        while i < b.len() && b[i].is_ascii_alphabetic() && i - start < 32 {
                            i += 1;
                        }
                        let word = String::from_utf8_lossy(&b[start..i]).to_string();
                        let pstart = i;
                        if i < b.len() && (b[i] == b'-' || b[i].is_ascii_digit()) {
                            i += 1;
                            while i < b.len() && b[i].is_ascii_digit() && i - pstart < 11 {
                                i += 1;
                            }
                        }
                        let param = std::str::from_utf8(&b[pstart..i])
                            .ok()
                            .and_then(|s| s.parse::<i32>().ok());
                        if i < b.len() && b[i] == b' ' {
                            i += 1;
                        }
                        if word == "bin" {
                            let n = usize::try_from(param.unwrap_or(0)).unwrap_or(0);
                            i = i.saturating_add(n).min(b.len());
                            continue;
                        }
                        self.control_word(&word, param);
                    } else {
                        i += 1;
                        match c {
                            b'\'' => {
                                let hex = b.get(i..i + 2).and_then(|h| std::str::from_utf8(h).ok());
                                if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                                    i += 2;
                                    let ch = decode_byte(v, self.codepage);
                                    self.emit_char(ch);
                                }
                            }
                            b'\\' | b'{' | b'}' => self.emit_char(char::from(c)),
                            b'~' => self.emit_char(' '),
                            b'_' => self.emit_char('-'),
                            b'*' => self.ignorable_next = true,
                            b'\n' | b'\r' => self.end_line(),
                            _ => {}
                        }
                    }
                }
                b'\r' | b'\n' => i += 1,
                c => {
                    // Plain text: decode UTF-8 runs if present, else the codepage.
                    if c >= 0x80 {
                        let end = (i + 4).min(b.len());
                        if let Some((ch, len)) = decode_utf8_prefix(&b[i..end]) {
                            self.emit_char(ch);
                            i += len;
                            continue;
                        }
                        self.emit_char(decode_byte(c, self.codepage));
                    } else {
                        self.emit_char(char::from(c));
                    }
                    i += 1;
                }
            }
        }
        // Flush whatever is left.
        while !self.stack.is_empty() {
            self.close_group();
        }
        if !self.line.is_empty() {
            self.st.dest = Dest::Normal;
            self.intbl = false;
            self.end_line();
        }
        let mut md: String = self
            .out
            .lines()
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n");
        while md.ends_with('\n') {
            md.pop();
        }
        let md = md.trim_start_matches('\n').to_string();
        RtfMarkdown {
            markdown: md,
            attachments: self.attachments,
        }
    }
}

fn decode_utf8_prefix(b: &[u8]) -> Option<(char, usize)> {
    for len in 2..=b.len().min(4) {
        if let Ok(s) = std::str::from_utf8(&b[..len]) {
            return s.chars().next().map(|c| (c, len));
        }
    }
    None
}

fn push_run(target: &mut Vec<Run>, run: Run) {
    if let Some(last) = target.last_mut() {
        if last.bold == run.bold
            && last.italic == run.italic
            && last.link == run.link
            && last.fs == run.fs
            && run.link.is_none()
        {
            last.text.push_str(&run.text);
            return;
        }
    }
    target.push(run);
}

/// `HYPERLINK "url"` (optionally with switches) → url.
fn hyperlink_target(inst: &str) -> Option<String> {
    let rest = inst.trim().strip_prefix("HYPERLINK")?.trim();
    let url = if let Some(r) = rest.strip_prefix('"') {
        r.split('"').next().unwrap_or("")
    } else {
        rest.split_whitespace().next().unwrap_or("")
    };
    let url = url.trim();
    (!url.is_empty()).then(|| url.to_string())
}

fn wrap(text: &str, marker: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() || marker.is_empty() {
        return text.to_string();
    }
    let lead = &text[..text.len() - text.trim_start().len()];
    let trail = &text[text.trim_end().len()..];
    format!("{lead}{marker}{trimmed}{marker}{trail}")
}

fn render_line(runs: &[Run]) -> String {
    let visible: Vec<&Run> = runs.iter().filter(|r| !r.text.trim().is_empty()).collect();
    let heading = if visible.is_empty() {
        None
    } else {
        let min_fs = visible.iter().map(|r| r.fs).min().unwrap_or(24);
        if min_fs >= 48 {
            Some("# ")
        } else if min_fs >= 36 {
            Some("## ")
        } else if min_fs >= 30 && visible.iter().all(|r| r.bold) {
            Some("### ")
        } else {
            None
        }
    };
    let mut s = String::new();
    for r in runs {
        let text = match &r.link {
            Some(url) if r.text.trim() == url.as_str() => format!("<{url}>"),
            Some(url) => format!("[{}]({url})", r.text.trim()),
            None => {
                let marker = match (r.bold && heading.is_none(), r.italic) {
                    (true, true) => "***",
                    (true, false) => "**",
                    (false, true) => "*",
                    (false, false) => "",
                };
                wrap(&r.text, marker)
            }
        };
        s.push_str(&text);
    }
    match heading {
        Some(h) => format!("{h}{}", s.trim()),
        None => s,
    }
}

/// Convert RTF bytes to Markdown.
pub fn rtf_to_markdown(rtf: &[u8]) -> RtfMarkdown {
    Converter::new().run(rtf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn md(s: &str) -> String {
        rtf_to_markdown(s.as_bytes()).markdown
    }

    #[test]
    fn cocoa_document_basics() {
        let rtf = r"{\rtf1\ansi\ansicpg1252\cocoartf2761
\cocoatextscaling0\cocoaplatform0{\fonttbl\f0\fmodern\fcharset0 Menlo-Regular;}
{\colortbl;\red255\green255\blue255;}
{\*\expandedcolortbl;;}
\paperw11900\paperh16840\margl1440\margr1440\vieww11520\viewh8400\viewkind0
\pard\tx560\tx1120\pardirnatural\partightenfactor0

\f0\fs24 \cf0 First line\
Second\tab tabbed\
caf\'e9 \u8364? euro \uc0\u8212  dash\
}";
        assert_eq!(md(rtf), "First line\nSecond\ttabbed\ncafé € euro — dash");
    }

    #[test]
    fn formatting_headings_links() {
        let rtf = r#"{\rtf1\ansi{\fonttbl\f0 Helvetica;}
\pard\b\fs48 Big Title\b0\fs24 \par
Some \b bold\b0  and \i italic\i0  text.\par
{\field{\*\fldinst{HYPERLINK "https://example.com/docs"}}{\fldrslt \cf2 \ul the docs}} and {\field{\*\fldinst{HYPERLINK "https://x.example"}}{\fldrslt https://x.example}}\par
}"#;
        let out = md(rtf);
        assert_eq!(
            out,
            "# Big Title\nSome **bold** and *italic* text.\n[the docs](https://example.com/docs) and <https://x.example>"
        );
    }

    #[test]
    fn lists_tables_and_skips() {
        let rtf = r"{\rtf1\ansi{\fonttbl\f0 Menlo;}{\*\listtable{\list\listtemplateid1{\listlevel{\*\levelmarker \{disc\}}{\leveltext\leveltemplateid1\'01\uc0\u8226 ;}}}}
{\info{\title Secret Title}{\author Someone}}
{\header Page header text}
\pard\ls1\ilvl0{\listtext	\uc0\u8226 	}one\
{\listtext	\uc0\u8226 	}two\
\pard\ls2\ilvl1{\listtext	1.	}nested\
\pard\intbl\itap1 A\cell B\cell\row
\intbl C\cell D|E\cell\row
\pard after{\pict\pngblip 89504e47}\par
}";
        let out = md(rtf);
        assert_eq!(
            out,
            "- one\n- two\n  1. nested\n| A | B |\n| --- | --- |\n| C | D\\|E |\nafter"
        );
        assert!(!out.contains("Secret Title") && !out.contains("header") && !out.contains("Menlo"));
    }

    #[test]
    fn mac_roman_surrogates_and_uc_skipping() {
        let rtf = r"{\rtf1\mac caf\'8e \uc1\u-10179?\u-8704? done \uc2\u233xx!}";
        assert_eq!(md(rtf), "café 😀 done é!");
        let rtf = r"{\rtf1\ansi\ansicpg10000 \'a5 \'d2q\'d3}";
        assert_eq!(md(rtf), "• “q”");
        let rtf = r"{\rtf1\ansi \'93q\'94 \'80}";
        assert_eq!(md(rtf), "“q” €");
    }

    #[test]
    fn next_graphic_attachments() {
        let rtf = "{\\rtf1\\ansi\\ansicpg1252 before {{\\NeXTGraphic Pasted Graphic.png \\width400 \\height300 \\appleattachmentpadding0\n}\\'ac}after\\par}";
        let r = rtf_to_markdown(rtf.as_bytes());
        assert_eq!(r.attachments, vec!["Pasted Graphic.png"]);
        assert_eq!(
            r.markdown,
            "before ![Pasted Graphic.png](<attachment:Pasted Graphic.png>)after"
        );
    }

    #[test]
    fn escapes_binary_and_garbage() {
        assert_eq!(md(r"{\rtf1 a\{b\}c\\d\~e\_f}"), "a{b}c\\d e-f");
        assert_eq!(md("{\\rtf1 x\\bin3 \u{1}\u{2}\u{3}y}"), "xy");
        assert_eq!(md("{\\rtf1 unbalanced {\\b bold"), "unbalanced **bold**");
        assert_eq!(md(""), "");
        assert_eq!(md("{\\rtf1 utf8 raw caf\u{e9}}"), "utf8 raw café");
    }
}
