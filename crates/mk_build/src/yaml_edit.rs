//! Line-level in-place edits of authoring YAML: only the lines of the edited field change, so comments,
//! quoting and indentation everywhere else survive. Anything the scanner cannot place unambiguously
//! (flow style, multi-line values) is an `Err`, never a lossy rewrite.

use serde_json::Value;

struct Text {
    bom: bool,
    eol: &'static str,
    final_newline: bool,
    lines: Vec<String>,
}

impl Text {
    fn split(text: &str) -> Self {
        let (bom, body) = match text.strip_prefix('\u{feff}') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        Self {
            bom,
            eol: if body.contains("\r\n") { "\r\n" } else { "\n" },
            final_newline: body.ends_with('\n'),
            lines: body.lines().map(str::to_string).collect(),
        }
    }

    fn join(&self) -> String {
        let mut out = String::new();
        if self.bom {
            out.push('\u{feff}');
        }
        out.push_str(&self.lines.join(self.eol));
        if self.final_newline {
            out.push_str(self.eol);
        }
        out
    }
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn is_filler(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.is_empty() || trimmed.starts_with('#')
}

fn is_dash(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed == "-" || trimmed.starts_with("- ")
}

/// `key:` alone on a line (optionally after `- ` prefixes, optionally with a trailing comment).
/// Returns the column where the key starts.
fn key_only_line(line: &str) -> Option<(usize, &str)> {
    let mut col = 0;
    let mut rest = line;
    loop {
        let trimmed = rest.trim_start_matches(' ');
        col += rest.len() - trimmed.len();
        match trimmed.strip_prefix("- ") {
            Some(after) => {
                col += 2;
                rest = after;
            }
            None => {
                rest = trimmed;
                break;
            }
        }
    }
    let colon = rest.find(':')?;
    let (key, after) = rest.split_at(colon);
    let after = after[1..].trim_start();
    (!key.is_empty() && !key.contains(['#', '"', '\'']) && (after.is_empty() || after.starts_with('#')))
        .then_some((col, key.trim_end()))
}

fn spaces(count: usize) -> String {
    " ".repeat(count)
}

/// A YAML scalar for `text`: plain when that reads back as the same string, else single-quoted, else JSON-quoted.
fn scalar(text: &str) -> String {
    let first_ok = text.chars().next().is_some_and(char::is_alphanumeric);
    let plain_ok = first_ok
        && text == text.trim()
        && !text.contains([':', '#', '\n', '\r', '\t'])
        && !text.ends_with(':')
        && serde_saphyr::from_str::<Value>(&format!("k: {text}")).is_ok_and(|v| v["k"] == *text);
    if plain_ok {
        return text.to_string();
    }
    if text.chars().any(|c| c.is_control()) {
        return serde_json::to_string(text).unwrap_or_default();
    }
    format!("'{}'", text.replace('\'', "''"))
}

fn render_values(block: &Value, key_col: usize) -> Vec<String> {
    let pad = spaces(key_col + 2);
    let mut lines = vec![format!("{pad}TargetLanguage: {}", scalar(block["TargetLanguage"].as_str().unwrap_or("English")))];
    lines.push(format!("{pad}Values:"));
    for row in block["Values"].as_array().into_iter().flatten() {
        lines.push(format!("{pad}- Language: {}", scalar(row["Language"].as_str().unwrap_or_default())));
        lines.push(format!("{pad}  String: {}", scalar(row["String"].as_str().unwrap_or_default())));
    }
    lines
}

/// One literal localized field to replace: the entry's index in `fields:`, its key and current text.
pub(crate) struct ItemEdit {
    pub index: usize,
    pub key: String,
    pub english: String,
    pub block: Value,
}

/// `(start line of each item, line after the sequence's last content)` for the top-level `fields:` list.
fn field_items(lines: &[String]) -> Result<(Vec<usize>, usize), String> {
    let at = lines
        .iter()
        .position(|l| key_only_line(l) == Some((0, "fields")))
        .ok_or("no block-style top-level `fields:`")?;
    let (mut starts, mut seq_indent, mut end) = (Vec::new(), None, at + 1);
    for (offset, line) in lines[at + 1..].iter().enumerate() {
        if is_filler(line) {
            continue;
        }
        let ind = indent(line);
        match seq_indent {
            None if !is_dash(line) => break,
            None => seq_indent = Some(ind),
            Some(base) if ind < base || (ind == base && !is_dash(line)) => break,
            Some(_) => {}
        }
        if Some(ind) == seq_indent && is_dash(line) {
            starts.push(at + 1 + offset);
        }
        end = at + 2 + offset;
    }
    Ok((starts, end))
}

/// The part of `value_text` that is the scalar `expected`, and the trailing comment (from its `#`).
fn split_value_comment<'a>(key: &str, value_text: &'a str, expected: &str) -> Option<&'a str> {
    let parses = |candidate: &str| {
        serde_saphyr::from_str::<Value>(&format!("{key}: {}", candidate.trim()))
            .is_ok_and(|v| v[key] == *expected)
    };
    // A comment cut first: YAML ignores the comment, so the whole text would also parse.
    let cut = value_text
        .match_indices('#')
        .find(|(p, _)| value_text[..*p].ends_with(' ') && parses(&value_text[..*p]))
        .map(|(p, _)| &value_text[p..]);
    cut.or_else(|| parses(value_text).then_some(""))
}

pub(crate) fn rewrite_field_items(text: &str, edits: &[ItemEdit]) -> Result<String, String> {
    let mut doc = Text::split(text);
    let (starts, seq_end) = field_items(&doc.lines)?;
    for edit in edits.iter().rev() {
        let start = *starts.get(edit.index).ok_or("field list shape differs from the parsed document")?;
        let end = starts.get(edit.index + 1).copied().unwrap_or(seq_end);
        if doc.lines[start..end].iter().filter(|l| !is_filler(l)).count() != 1 {
            return Err(format!("{}: value spans several lines", edit.key));
        }
        let line = &doc.lines[start];
        let dash = line.find('-').ok_or("not a list item")?;
        let after_dash = &line[dash + 1..];
        let key_at = dash + 1 + (after_dash.len() - after_dash.trim_start().len());
        let rest = &line[key_at..];
        let value_text = rest
            .strip_prefix(edit.key.as_str())
            .map(str::trim_start)
            .and_then(|r| r.strip_prefix(':'))
            .ok_or_else(|| format!("{}: unexpected key spelling", edit.key))?;
        let comment = split_value_comment(&edit.key, value_text, &edit.english)
            .ok_or_else(|| format!("{}: could not isolate the scalar", edit.key))?;
        let head = format!("{}{}:", &line[..key_at], edit.key);
        let gap = (line.len() - comment.len()).saturating_sub(head.len()).max(1);
        let tail = if comment.is_empty() { String::new() } else { format!("{}{comment}", spaces(gap)) };
        let mut replacement = vec![format!("{head}{tail}")];
        replacement.extend(render_values(&edit.block, key_at));
        doc.lines.splice(start..start + 1, replacement);
    }
    Ok(doc.join())
}

/// Replaces every promoted `{TargetLanguage, raw_hex}` mapping for which `resolve` gives a `Values` block.
/// Returns the new text and the number of mappings replaced.
pub(crate) fn restore_promoted(text: &str, resolve: &dyn Fn(&Value) -> Option<Value>) -> Result<(String, usize), String> {
    let mut doc = Text::split(text);
    let (mut i, mut replaced) = (0, 0);
    while i < doc.lines.len() {
        let Some((key_col, _)) = key_only_line(&doc.lines[i]) else {
            i += 1;
            continue;
        };
        let mut end = i + 1;
        let mut last_content = i;
        while end < doc.lines.len() && (is_filler(&doc.lines[end]) || indent(&doc.lines[end]) > key_col) {
            if !is_filler(&doc.lines[end]) {
                last_content = end;
            }
            end += 1;
        }
        let block_text = doc.lines[i + 1..=last_content].join("\n");
        let promoted = serde_saphyr::from_str::<Value>(&block_text)
            .ok()
            .filter(|v| v.get("raw_hex").is_some() && v.get("TargetLanguage").is_some());
        match promoted.as_ref().and_then(resolve) {
            Some(block) => {
                let new_lines = render_values(&block, key_col);
                let added = new_lines.len();
                doc.lines.splice(i + 1..=last_content, new_lines);
                replaced += 1;
                i += added + 1;
            }
            None => i += 1,
        }
    }
    Ok((doc.join(), replaced))
}

pub enum HeaderFlags<'a> {
    /// A block sequence of flag names (`[]` when empty), dashes at the key's column.
    Names(&'a [&'a str]),
    /// One scalar, quoted only when it would not read back as the same string.
    Scalar(&'a str),
}

/// Replaces the whole `header.flags` value (inline, flow or block sequence). Adds `flags` at the end of the
/// `header:` block when absent, and a `header:` block at the end of the document when that is absent.
pub fn replace_header_flags(text: &str, flags: HeaderFlags) -> Result<String, String> {
    let mut doc = Text::split(text);
    let at = doc.lines.iter().position(|l| key_only_line(l) == Some((0, "header")));
    if at.is_none() && doc.lines.iter().any(|l| l.starts_with("header:")) {
        return Err("`header:` is not a block mapping".into());
    }
    let (mut key_indent, mut last, mut span) = (None, at.unwrap_or(doc.lines.len()), None);
    if let Some(at) = at {
        let mut i = at + 1;
        while i < doc.lines.len() {
            let line = &doc.lines[i];
            if is_filler(line) {
                i += 1;
                continue;
            }
            let ind = indent(line);
            if ind == 0 {
                break;
            }
            let base = *key_indent.get_or_insert(ind);
            last = i;
            if ind == base && line.trim_start().starts_with("flags:") {
                let mut end = i;
                for (offset, next) in doc.lines[i + 1..].iter().enumerate() {
                    if is_filler(next) {
                        continue;
                    }
                    if indent(next) > base || (indent(next) == base && is_dash(next)) {
                        end = i + 1 + offset;
                    } else {
                        break;
                    }
                }
                span = Some((i, end));
                last = end;
                i = end;
            }
            i += 1;
        }
    }
    let base = key_indent.unwrap_or(2);
    let (head, tail) = match span {
        Some((idx, _)) => {
            let line = &doc.lines[idx];
            let value_start = line.find(':').map_or(line.len(), |c| c + 1);
            let comment_at = line.match_indices('#').find(|(p, _)| line[..*p].ends_with(' ')).map(|(p, _)| p);
            let tail = comment_at.map_or(String::new(), |p| line[line[..p].trim_end().len()..].to_string());
            (line[..value_start].to_string(), tail)
        }
        None => (format!("{}flags:", spaces(base)), String::new()),
    };
    let mut new_lines = match flags {
        HeaderFlags::Names([]) => vec![format!("{head} []{tail}")],
        HeaderFlags::Names(names) => std::iter::once(format!("{head}{tail}"))
            .chain(names.iter().map(|name| format!("{}- {}", spaces(base), scalar(name))))
            .collect(),
        HeaderFlags::Scalar(value) => vec![format!("{head} {}{tail}", scalar(value))],
    };
    match (span, at) {
        (Some((start, end)), _) => {
            doc.lines.splice(start..=end, new_lines);
        }
        (None, Some(_)) => {
            doc.lines.splice(last + 1..last + 1, new_lines);
        }
        (None, None) => {
            new_lines.insert(0, "header:".into());
            doc.lines.extend(new_lines);
            doc.final_newline = true;
        }
    }
    Ok(doc.join())
}

pub(crate) fn set_header_flags(text: &str, flags: u64) -> Result<String, String> {
    let mut doc = Text::split(text);
    let at = doc
        .lines
        .iter()
        .position(|l| key_only_line(l) == Some((0, "header")))
        .ok_or("no block-style top-level `header:`")?;
    let (mut key_indent, mut last, mut flags_line) = (None, at, None);
    for (offset, line) in doc.lines[at + 1..].iter().enumerate() {
        if is_filler(line) {
            continue;
        }
        let ind = indent(line);
        if ind == 0 {
            break;
        }
        let base = *key_indent.get_or_insert(ind);
        if ind == base && line.trim_start().starts_with("flags:") {
            flags_line = Some(at + 1 + offset);
        }
        last = at + 1 + offset;
    }
    let pad = spaces(key_indent.unwrap_or(2));
    match flags_line {
        Some(idx) => {
            let line = &doc.lines[idx];
            let value_start = line.find(':').map_or(line.len(), |c| c + 1);
            let comment_at = line.match_indices('#').find(|(p, _)| line[..*p].ends_with(' ')).map(|(p, _)| p);
            let tail = comment_at.map_or("", |p| &line[line[..p].trim_end().len()..]);
            doc.lines[idx] = format!("{} {flags}{tail}", &line[..value_start]);
        }
        None => doc.lines.insert(last + 1, format!("{pad}flags: {flags}")),
    }
    Ok(doc.join())
}
