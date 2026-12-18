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
    is_fuzzy: bool,
    msgid: String,
    msgstr: String,
    msgstr0: String,
    has_msgstr: bool,
    has_msgstr0: bool,
}

impl EntryBuilder {
    fn is_empty(&self) -> bool {
        !self.has_msgctxt
            && !self.is_fuzzy
            && self.msgid.is_empty()
            && !self.has_msgstr
            && !self.has_msgstr0
    }

    fn has_message_fields(&self) -> bool {
        !self.msgid.is_empty() || self.has_msgstr || self.has_msgstr0
    }

    fn reset(&mut self) {
        self.has_msgctxt = false;
        self.is_fuzzy = false;
        self.msgid.clear();
        self.msgstr.clear();
        self.msgstr0.clear();
        self.has_msgstr = false;
        self.has_msgstr0 = false;
    }

    fn flush_into(&mut self, map: &mut HashMap<String, String>) {
        if !self.is_fuzzy && !self.msgid.is_empty() {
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

        self.reset();
    }
}

/// Parses a GNU gettext `.po` translation file into a `msgid -> msgstr` lookup table.
///
/// Supports multiline string continuations, standard PO escape sequences (`\n`, `\r`, `\t`,
/// `\"`, `\\`), `msgctxt` entries, plural forms (`msgstr[0]`), UTF-8 BOM stripping, and skipping
/// `#, fuzzy` entries and the empty header entry.
pub fn parse_po(input: &str) -> HashMap<String, String> {
    let input = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let mut map = HashMap::new();
    let mut builder = EntryBuilder::default();
    let mut active = ActiveField::None;

    for raw_line in input.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            if !builder.is_empty() {
                builder.flush_into(&mut map);
            } else {
                builder.reset();
            }
            active = ActiveField::None;
            continue;
        }
        if line.starts_with('#') {
            if let Some(flags) = line.strip_prefix("#,") {
                if builder.has_message_fields() {
                    builder.flush_into(&mut map);
                    active = ActiveField::None;
                }
                if flags
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .any(|tok| tok == "fuzzy")
                {
                    builder.is_fuzzy = true;
                }
            }
            continue;
        }

        if let Some(rest) = strip_keyword(line, "msgctxt") {
            if builder.has_msgctxt || builder.has_message_fields() {
                builder.flush_into(&mut map);
            }
            builder.has_msgctxt = true;
            active = ActiveField::MsgCtxt;
            let _ = parse_po_quoted(rest);
        } else if let Some(rest) = strip_keyword(line, "msgid") {
            if builder.has_message_fields() && !matches!(active, ActiveField::MsgCtxt) {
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
