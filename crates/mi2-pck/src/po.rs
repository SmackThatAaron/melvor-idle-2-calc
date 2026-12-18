use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveField {
    None,
    MsgCtxt,
    MsgId,
    MsgIdPlural,
    MsgStr,
    MsgStrPlural0,
    MsgStrPluralOther,
}

#[derive(Default)]
struct EntryBuilder {
    has_msgctxt: bool,
    msgid: String,
    msgstr: String,
    msgstr0: String,
    has_msgstr: bool,
    has_msgstr0: bool,
}

impl EntryBuilder {
    fn is_empty(&self) -> bool {
        self.msgid.is_empty() && !self.has_msgstr && !self.has_msgstr0
    }

    fn flush_into(&mut self, map: &mut HashMap<String, String>) {
        if !self.msgid.is_empty() {
            let translation = if self.has_msgstr && !self.msgstr.is_empty() {
                Some(self.msgstr.clone())
            } else if self.has_msgstr0 && !self.msgstr0.is_empty() {
                Some(self.msgstr0.clone())
            } else {
                None
            };

            if let Some(value) = translation {
                if self.has_msgctxt {
                    // Contextualized entries (e.g. `msgctxt "PluralName"`) populate missing keys
                    // without clobbering uncontextualized entries for the same `msgid`.
                    map.entry(self.msgid.clone()).or_insert(value);
                } else {
                    map.insert(self.msgid.clone(), value);
                }
            }
        }

        self.has_msgctxt = false;
        self.msgid.clear();
        self.msgstr.clear();
        self.msgstr0.clear();
        self.has_msgstr = false;
        self.has_msgstr0 = false;
    }
}

/// Parses a GNU gettext `.po` translation file into a `msgid -> msgstr` lookup table.
///
/// Supports multiline string continuations, standard PO escape sequences (`\n`, `\r`, `\t`,
/// `\"`, `\\`), `msgctxt` entries, and plural forms (`msgstr[0]`). Skips the empty header entry.
pub fn parse_po(input: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut builder = EntryBuilder::default();
    let mut active = ActiveField::None;

    for raw_line in input.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            if !builder.is_empty() {
                builder.flush_into(&mut map);
            }
            active = ActiveField::None;
            continue;
        }
        if line.starts_with('#') {
            continue;
        }

        if let Some(rest) = strip_keyword(line, "msgctxt") {
            if !builder.is_empty() {
                builder.flush_into(&mut map);
            }
            builder.has_msgctxt = true;
            active = ActiveField::MsgCtxt;
            let _ = parse_po_quoted(rest);
        } else if let Some(rest) = strip_keyword(line, "msgid") {
            if !builder.is_empty() && !matches!(active, ActiveField::MsgCtxt) {
                builder.flush_into(&mut map);
            }
            active = ActiveField::MsgId;
            if let Some(s) = parse_po_quoted(rest) {
                builder.msgid.push_str(&s);
            }
        } else if let Some(rest) = strip_keyword(line, "msgid_plural") {
            active = ActiveField::MsgIdPlural;
            let _ = parse_po_quoted(rest);
        } else if let Some(rest) = strip_keyword(line, "msgstr") {
            active = ActiveField::MsgStr;
            builder.has_msgstr = true;
            if let Some(s) = parse_po_quoted(rest) {
                builder.msgstr.push_str(&s);
            }
        } else if let Some(rest) = strip_keyword(line, "msgstr[0]") {
            active = ActiveField::MsgStrPlural0;
            builder.has_msgstr0 = true;
            if let Some(s) = parse_po_quoted(rest) {
                builder.msgstr0.push_str(&s);
            }
        } else if line.starts_with("msgstr[") {
            active = ActiveField::MsgStrPluralOther;
        } else if line.starts_with('"')
            && let Some(s) = parse_po_quoted(line)
        {
            match active {
                ActiveField::MsgId => builder.msgid.push_str(&s),
                ActiveField::MsgStr => builder.msgstr.push_str(&s),
                ActiveField::MsgStrPlural0 => builder.msgstr0.push_str(&s),
                ActiveField::None
                | ActiveField::MsgCtxt
                | ActiveField::MsgIdPlural
                | ActiveField::MsgStrPluralOther => {}
            }
        }
    }

    if !builder.is_empty() {
        builder.flush_into(&mut map);
    }

    map
}

fn strip_keyword<'a>(line: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(keyword)?;
    if rest.starts_with(char::is_whitespace) {
        Some(rest.trim())
    } else {
        None
    }
}

fn parse_po_quoted(s: &str) -> Option<String> {
    let inner = s.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('\'') => out.push('\''),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    Some(out)
}
