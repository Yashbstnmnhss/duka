//! Conversions from Duka compiler types to LSP types.

use std::collections::{HashMap, HashSet};

use duka_lib::duka_shared::{
    dtype::{Type, TypeKind},
    errors::{DukaDiagnose, Severity, Span},
    utils::{Symbol, SymbolTable, SymbolType},
    value::ConstValue,
};
use duka_lib::{
    duka_frontend::{
        analyzer::objects::{ObjectMethod, ObjectType},
        lexer::token::{Token, TokenKind},
    },
    duka_shared::constants::ccallish,
};
use tower_lsp::lsp_types::{
    Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity, DiagnosticTag, Hover,
    HoverContents, Location, MarkupContent, MarkupKind, NumberOrString, Position, Range,
    SemanticToken, TextDocumentContentChangeEvent, Url,
};

use crate::roles::{Role, is_metamethod};

pub const SEMANTIC_FUNCTION: u32 = 0;
pub const SEMANTIC_VARIABLE: u32 = 1;
pub const SEMANTIC_KEYWORD: u32 = 2;
pub const SEMANTIC_MACRO: u32 = 3;
pub const SEMANTIC_TYPE: u32 = 4;
pub const SEMANTIC_ATTRIBUTE: u32 = 5;
pub const SEMANTIC_PROPERTY: u32 = 6;
pub const SEMANTIC_METAMETHOD: u32 = 7;
pub const SEMANTIC_OPERATOR: u32 = 8;
pub const SEMANTIC_NUMBER: u32 = 9;
pub const SEMANTIC_STRING: u32 = 10;
pub const SEMANTIC_CONSTANT: u32 = 11;
/// `...`, both the rest parameter and the spread in a call
pub const SEMANTIC_VARARG: u32 = 12;
pub const SEMANTIC_ENUM_MEMBER: u32 = 11;

/// Byte offset of the first character of every line. `Span` columns are
/// counted in characters while LSP wants UTF-16 code units, so every span
/// still walks its own line, but finding the line has to stop being a scan
/// from the start of the file: the semantic token pass asks once per token and
/// the naive version made that quadratic in file size.
pub struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    pub fn new(text: &str) -> Self {
        let mut starts = vec![0usize];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i + 1);
            }
        }
        Self { starts }
    }

    pub fn line_count(&self) -> usize {
        self.starts.len()
    }

    pub fn line_text<'a>(&self, text: &'a str, line_idx: usize) -> &'a str {
        let Some(&start) = self.starts.get(line_idx) else {
            return "";
        };
        let end = self
            .starts
            .get(line_idx + 1)
            .map(|next| next.saturating_sub(1))
            .unwrap_or(text.len());
        let slice = text.get(start..end).unwrap_or("");
        slice.strip_suffix('\r').unwrap_or(slice)
    }

    pub fn position(&self, text: &str, line: u32, column: u32) -> Position {
        let line_idx = line.saturating_sub(1) as usize;
        let line_text = self.line_text(text, line_idx);
        let col_chars = column.saturating_sub(1) as usize;
        let mut character = 0u32;
        for c in line_text.chars().take(col_chars) {
            character += c.len_utf16() as u32;
        }
        Position {
            line: line_idx as u32,
            character,
        }
    }

    pub fn range(&self, text: &str, span: Span) -> Range {
        Range::new(
            self.position(text, span.start.line, span.start.column),
            self.position(text, span.end.line, span.end.column),
        )
    }

    /// The byte offset a position points at, forgiving positions past the end
    /// of the text the way the other conversions are. Positions count UTF-16
    /// code units; the offset lands between the characters the client named,
    /// never inside the line's own terminator.
    pub fn offset(&self, text: &str, pos: Position) -> usize {
        let Some(&start) = self.starts.get(pos.line as usize) else {
            return text.len();
        };
        let end = self
            .starts
            .get(pos.line as usize + 1)
            .map(|next| next.saturating_sub(1))
            .unwrap_or(text.len());
        let raw = text.get(start..end).unwrap_or("");
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let mut offset = start;
        let mut units = 0u32;
        for c in line.chars() {
            if units >= pos.character {
                break;
            }
            units += c.len_utf16() as u32;
            offset += c.len_utf8();
        }
        offset.min(start + line.len())
    }

    /// The source text a range covers, used to echo a literal back verbatim so
    /// the editor can highlight it
    pub fn slice(&self, text: &str, range: Range) -> String {
        if range.start.line == range.end.line {
            let line = self.line_text(text, range.start.line as usize);
            let chars: Vec<char> = line.chars().collect();
            let from = (range.start.character as usize).min(chars.len());
            let to = (range.end.character as usize).min(chars.len());
            if from <= to {
                return chars[from..to].iter().collect();
            }
            return String::new();
        }
        let mut out = String::new();
        for line in range.start.line..=range.end.line {
            let line_text = self.line_text(text, line as usize);
            let chars: Vec<char> = line_text.chars().collect();
            let from = if line == range.start.line {
                (range.start.character as usize).min(chars.len())
            } else {
                0
            };
            let to = if line == range.end.line {
                (range.end.character as usize).min(chars.len())
            } else {
                chars.len()
            };
            if from <= to {
                out.extend(chars[from.min(chars.len())..to.min(chars.len())].iter());
            }
            out.push('\n');
        }
        out
    }
}

pub fn lsp_range(text: &str, span: Span) -> Range {
    LineIndex::new(text).range(text, span)
}

#[cfg(test)]
pub fn token_at<'a>(text: &str, pos: Position, tokens: &'a [Token]) -> Option<&'a Token> {
    let index = LineIndex::new(text);
    token_at_indexed(&index, text, pos, tokens)
}

/// Resolves every candidate range through a caller-built index. Building the
/// index per token is what made hovering a large file quadratic, and the
/// token stream is not guaranteed sorted (macro expansion can interleave
/// spans), so this stays a scan rather than a binary search.
pub fn token_at_indexed<'a>(
    index: &LineIndex,
    text: &str,
    pos: Position,
    tokens: &'a [Token],
) -> Option<&'a Token> {
    tokens.iter().find(|(_, span)| {
        let range = index.range(text, *span);
        pos >= range.start && pos < range.end
    })
}

/// Hover for a name that resolves to a symbol.
///
/// `@declare` says what exists rather than what to build, and a reader asking
/// "what is this" is asking a different question of one than of the other: a
/// declared name has a signature and no body, and whether there is anything to
/// call is not a question the signature answers. The flag is read off the symbol
/// rather than passed in, so it cannot get out of step with what was resolved.
pub fn to_hover(text: &str, token: &Token, symbol: Option<&Symbol>) -> Hover {
    let (kind, span) = token;
    let name = match kind {
        TokenKind::Ident(name) => name.as_str(),
        t if t.is_keyword() => t.name(),
        _ => "<symbol>",
    };
    let ty = symbol.and_then(|i| i.ty_display.as_deref());
    let contents = match kind {
        TokenKind::Ident(_) => {
            let signature = match &symbol.map(|i| &i.symbol_type) {
                Some(SymbolType::Function) => match ty {
                    Some(ty) if !ty.is_empty() => {
                        let tail = ty.strip_prefix("function").unwrap_or(ty);
                        format!("function {name}{tail}")
                    }
                    _ => format!("function {}", name),
                },
                Some(SymbolType::TypeAlias(_)) => match ty {
                    Some(ty) if !ty.is_empty() && ty != "any" => format!("type {} = {}", name, ty),
                    _ => format!("type {}", name),
                },
                Some(SymbolType::TypeFunction(_)) => match ty {
                    Some(ty) if !ty.is_empty() => format!("type function {}: {}", name, ty),
                    _ => format!("type function {}", name),
                },
                Some(SymbolType::InlineTypeFunction(_)) => format!("type function {}", name),
                Some(SymbolType::Constant(cv)) => format!("const {} = {}", name, cv),
                Some(SymbolType::ObjectClass(_)) => format!("object {}", name),
                _ => {
                    let scope = match symbol {
                        Some(s) if s.is_global => "global",
                        Some(_) => "local",
                        None => "unresolved",
                    };
                    match ty {
                        Some(ty) if !ty.is_empty() => {
                            format!("{scope} {name}: {ty}")
                        }
                        _ => format!("{scope} {name}"),
                    }
                }
            };
            MarkupContent {
                kind: MarkupKind::Markdown,
                value: crate::hover::Card::new().signature(signature).render(),
            }
        }
        _ => MarkupContent {
            kind: MarkupKind::Markdown,
            value: format!("`{}`", kind),
        },
    };
    let mut hover = Hover {
        contents: HoverContents::Markup(contents),
        range: Some(lsp_range(text, *span)),
    };
    if symbol.is_some_and(|s| s.attributes.has_declare()) {
        append_markup(&mut hover, DECLARED_NOTE);
    }
    hover
}

/// What a `@declare`d name is, said under the hover rather than inside the
/// signature, so the signature stays the signature.
pub const DECLARED_NOTE: &str = "\n`@declare` -- this is **only** a declaration.";

/// Hover for `container.member`. The plain identifier hover resolves to the
/// symbol the member was read from, which is the whole record or module, so
/// field and method reads get their own rendering.
pub fn to_member_hover(text: &str, token: &Token, container: &str, detail: &str) -> Hover {
    member_hover(text, token, container, detail, false)
}

/// As [`to_member_hover`], for a member the other module only declared.
///
/// A member read across a `require` is the one case where "is this a value?"
/// has no answer in the value layer: nothing was built, so the only thing the
/// importer was given is the shape. Saying so is the difference between a member
/// that can be read and one that was promised.
pub fn member_hover(
    text: &str,
    token: &Token,
    container: &str,
    detail: &str,
    declared: bool,
) -> Hover {
    let (kind, _span) = token;
    let name = match kind {
        TokenKind::Ident(name) => name.as_str(),
        _ => "",
    };
    let tag = if detail.starts_with("function") {
        "method"
    } else {
        "field"
    };
    let mut card =
        crate::hover::Card::new().signature(format!("({tag}) {container}.{name}: {detail}"));
    if declared {
        card = card.prose(DECLARED_NOTE);
    }
    hover_of(text, token, card)
}

/// `{ a = 1 }` - the name on the left of an `=` inside braces is a table key,
/// not a variable, so it must not borrow the hover of a same-named local
pub fn to_table_key_hover(index: &LineIndex, text: &str, token: &Token) -> Option<Hover> {
    let (kind, span) = token;
    let name = ident_text(kind)?;
    let source = index.slice(text, index.range(text, *span));
    let card = crate::hover::Card::new()
        .signature(source)
        .prose(format!("`(table key) {name}`"))
        .prose("Field of the table literal.");
    Some(hover_of(text, token, card))
}

/// A hover card with the range of the token it describes.
fn hover_of(text: &str, token: &Token, card: crate::hover::Card) -> Hover {
    Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value: card.render(),
        }),
        range: Some(lsp_range(text, token.1)),
    }
}

/// Adds a block below an existing hover, so a generic call keeps its resolved
/// signature and gains the type parameter bindings instead of losing them
pub fn append_markup(hover: &mut Hover, extra: &str) {
    if let HoverContents::Markup(MarkupContent { value, .. }) = &mut hover.contents {
        value.push_str(extra);
    }
}

/// A hover whose body is already markdown, for the cases that assemble their
/// own text rather than deriving it from a symbol
pub fn to_markup_hover(text: &str, token: &Token, value: &str) -> Hover {
    Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value: value.to_string(),
        }),
        range: Some(lsp_range(text, token.1)),
    }
}

/// A parameter is a local, but calling it one is what the reader needs to see
pub fn to_param_hover(text: &str, token: &Token, ty: Option<&str>) -> Hover {
    let (kind, _span) = token;
    let name = ident_text(kind).unwrap_or_default();
    let signature = match ty.filter(|t| !t.is_empty()) {
        Some(ty) => format!("(param) {name}: {ty}"),
        None => format!("(param) {name}"),
    };
    hover_of(text, token, crate::hover::Card::new().signature(signature))
}

pub fn ident_text(kind: &TokenKind) -> Option<&str> {
    match kind {
        TokenKind::Ident(name) => Some(name.as_str()),
        _ => None,
    }
}

/// `...` is neither a keyword nor a symbol, so it needs its own hover
pub fn to_vararg_hover(text: &str, token: &Token) -> Option<Hover> {
    let (kind, _span) = token;
    if !matches!(kind, TokenKind::Dots) {
        return None;
    }
    let card = crate::hover::Card::new()
        .signature("...")
        .prose("`vararg`")
        .prose("Collects every remaining argument into a list. In a parameter list it declares the rest parameter.");
    Some(hover_of(text, token, card))
}

/// Int, float, string and bool literals carry no symbol, so they used to fall
/// through every lookup and hover as nothing. The literal is echoed verbatim in
/// a fenced block so the editor highlights it, followed by the details that are
/// worth knowing for that kind.
pub fn to_literal_hover(index: &LineIndex, text: &str, token: &Token) -> Option<Hover> {
    let (kind, span) = token;
    let range = index.range(text, *span);
    let mut source = index.slice(text, range);
    // a negative literal is a unary minus in front of the number token
    let mut negative = false;
    if matches!(kind, TokenKind::Int(_)) {
        let line = index.line_text(text, range.start.line as usize);
        let chars: Vec<char> = line.chars().collect();
        let before = chars.get(range.start.character.wrapping_sub(1) as usize);
        if before.is_some_and(|c| *c == '-') {
            source.insert(0, '-');
            negative = true;
        }
    }
    let (type_name, details): (&str, Vec<String>) = match kind {
        TokenKind::Int(v) => {
            let v = if negative { -*v } else { *v };
            let mut details = vec![format!("decimal: `{v}`")];
            if v >= 0 {
                details.push(format!("hex: `0x{v:x}`"));
                details.push(format!("octal: `0o{v:o}`"));
                details.push(format!("binary: `0b{v:b}`"));
            }
            ("int", details)
        }
        TokenKind::Float(v) => {
            let mut details = vec![format!("value: `{v}`")];
            if v.is_finite() {
                details.push(format!("scientific: `{v:e}`"));
            }
            ("float", details)
        }
        TokenKind::String(bytes) => {
            let decoded = String::from_utf8_lossy(bytes);
            let mut hex: Vec<String> = bytes.iter().take(24).map(|b| format!("{b:02x}")).collect();
            if bytes.len() > 24 {
                hex.push("...".to_string());
            }
            (
                "string",
                vec![
                    format!("characters: {}", decoded.chars().count()),
                    format!("bytes: {}", bytes.len()),
                    format!("byte values: `{}`", hex.join(" ")),
                ],
            )
        }
        TokenKind::True => ("bool", vec!["value: `true`".to_string()]),
        TokenKind::False => ("bool", vec!["value: `false`".to_string()]),
        _ => return None,
    };

    let mut card = crate::hover::Card::new()
        .signature(source)
        .prose(format!("`{type_name}`"))
        .bullets(details);
    card = card.prose("");
    Some(hover_of(text, token, card))
}

pub fn to_method_hover(
    text: &str,
    token: &Token,
    object: &ObjectType,
    method: &ObjectMethod,
) -> Hover {
    let type_name = object.name.clone();
    let is_static = method.is_static;
    let name = method.name.clone();
    let sig = format!("{}", Type::Function(Some(method.sig.clone())));
    let tail = sig.strip_prefix("function").unwrap_or(&sig);
    let card = crate::hover::Card::new().signature(format!(
        "(method) {}{}{}{}",
        type_name,
        if is_static { "." } else { ":" },
        name,
        tail
    ));
    hover_of(text, token, card)
}

/// A diagnostic belongs to the file the error actually came from, a required
/// module reports against its own uri and its own text
pub fn error_uri(err: &DukaDiagnose, fallback: &Url) -> Url {
    match &err.source_info().name {
        duka_lib::duka_shared::types::SourceName::File(_, path) => {
            Url::from_file_path(path.as_ref()).unwrap_or_else(|_| fallback.clone())
        }
        duka_lib::duka_shared::types::SourceName::Virtual(_) => fallback.clone(),
        _ => fallback.clone(),
    }
}

/// The text an error's span refers to
pub fn error_text(err: &DukaDiagnose) -> String {
    String::from_utf8_lossy(&err.source_info().source).into_owned()
}

/// The advice the compiler attached to a semantic error
pub fn error_help(err: &DukaDiagnose) -> Option<String> {
    match err.kind() {
        duka_lib::duka_shared::errors::DukaErrorKind::Semantic(e) => Some(e.get_help()),
        _ => None,
    }
}

/// A diagnostic's own level, in the editor's vocabulary.
///
/// The severity travels with the diagnostic rather than being decided here, so
/// a warning is shown as a warning whether it came from the analyser, the type
/// checker or anywhere else.
fn severity(level: Severity) -> DiagnosticSeverity {
    match level {
        Severity::Error => DiagnosticSeverity::ERROR,
        Severity::Warning => DiagnosticSeverity::WARNING,
        Severity::Info => DiagnosticSeverity::INFORMATION,
    }
}

pub fn to_diagnostic(text: &str, uri: &Url, err: &DukaDiagnose) -> Diagnostic {
    let related = if err.related().is_empty() {
        None
    } else {
        Some(
            err.related()
                .iter()
                .map(|(label, span)| DiagnosticRelatedInformation {
                    location: Location {
                        uri: uri.clone(),
                        range: lsp_range(text, *span),
                    },
                    message: label.to_string(),
                })
                .collect(),
        )
    };
    let message = match error_help(err) {
        Some(help) => format!("{}\n\n{}", err.kind(), help),
        None => err.kind().to_string(),
    };

    let (code, data, tags) = diagnostic_meta(err);
    let mut diagnostic = Diagnostic::new(
        lsp_range(text, err.span()),
        Some(severity(err.severity())),
        code.map(|code| NumberOrString::String(code.to_owned())),
        Some("duka".into()),
        message,
        related,
        tags,
    );
    diagnostic.data = data;
    diagnostic
}

fn diagnostic_meta(
    err: &DukaDiagnose,
) -> (
    Option<&'static str>,
    Option<serde_json::Value>,
    Option<Vec<DiagnosticTag>>,
) {
    use duka_lib::duka_shared::errors::{DukaErrorKind, DukaSemanticError};
    let DukaErrorKind::Semantic(kind) = err.kind() else {
        return (None, None, None);
    };
    match kind {
        DukaSemanticError::DeprecatedUse(lint) => (
            Some("deprecated"),
            Some(serde_json::json!({ "replacement": lint.replacement.as_ref() })),
            Some(vec![DiagnosticTag::DEPRECATED]),
        ),
        DukaSemanticError::MustUseDiscarded(lint) => (
            Some("must-use"),
            Some(serde_json::json!({ "name": lint.name.as_ref() })),
            Some(vec![DiagnosticTag::UNNECESSARY]),
        ),
        _ => (None, None, None),
    }
}

/// A last diagnostic that says the list was cut. A file with hundreds of
/// findings should not drown the editor: the first few are shown and this one
/// says how many are left.
pub fn truncated(shown: usize, total: usize) -> Diagnostic {
    Diagnostic::new(
        Range::new(Position::new(0, 0), Position::new(0, 0)),
        Some(DiagnosticSeverity::INFORMATION),
        None,
        Some("duka".into()),
        format!(
            "{} more diagnostic(s) not shown",
            total.saturating_sub(shown)
        ),
        None,
        None,
    )
}

/// Applies one content change to `text` the way LSP means it: a missing range
/// replaces the whole text, the rest is an edit between the positions the
/// client named. A malformed range collapses to an insertion at its start.
pub fn apply_change(text: &mut String, change: &TextDocumentContentChangeEvent) {
    let Some(range) = change.range else {
        text.clear();
        text.push_str(&change.text);
        return;
    };
    let index = LineIndex::new(text);
    let start = index.offset(text, range.start);
    let end = index.offset(text, range.end).max(start);
    text.replace_range(start..end, &change.text);
}

fn ident_semantic_type(
    names: &HashMap<&str, SymbolType>,
    keywordish: &HashSet<&str>,
    kind: &TokenKind,
    prev: Option<&TokenKind>,
) -> Option<u32> {
    if let TokenKind::Dots = kind {
        return Some(SEMANTIC_MACRO);
    }

    let TokenKind::Ident(name) = kind else {
        return None;
    };

    if ccallish::CALLISHES.contains(&name.as_str())
        || ccallish::TYPE_CALLISHES.contains(&name.as_str())
    {
        return None; //keep its color
    }
    // a declaration written `@keywordish` reads as a keyword rather than as a
    // name, wherever it is mentioned
    if keywordish.contains(name.as_str()) {
        return Some(SEMANTIC_KEYWORD);
    }
    if Type::from_keyword(name).is_some() {
        return Some(SEMANTIC_TYPE);
    }
    if matches!(prev, Some(TokenKind::At)) {
        return Some(SEMANTIC_ATTRIBUTE);
    }

    // if matches!(next, Some(TokenKind::Bang)) {
    //     return Some(SEMANTIC_MACRO);
    // }
    if matches!(prev, Some(TokenKind::Colon | TokenKind::Arrow))
        && Type::from_keyword(name).is_none()
    {
        return Some(SEMANTIC_TYPE);
    }
    match names.get(name.as_str()) {
        Some(SymbolType::Function) => Some(SEMANTIC_FUNCTION),
        Some(SymbolType::Constant(_)) => Some(SEMANTIC_KEYWORD),
        Some(SymbolType::ObjectClass(_))
        | Some(SymbolType::Enum(_))
        | Some(SymbolType::TypeAlias(_))
        | Some(SymbolType::TypeFunction(_))
        | Some(SymbolType::InlineTypeFunction(_))
        | Some(SymbolType::TypeBuiltin)
        | Some(SymbolType::TypeParam { .. })
        | Some(SymbolType::TypeBinding { .. }) => Some(SEMANTIC_TYPE),
        Some(SymbolType::Field(_)) => Some(SEMANTIC_PROPERTY),
        _ => Some(SEMANTIC_VARIABLE),
    }
}

fn utf16_len(index: &LineIndex, text: &str, span: Span) -> u32 {
    let line_idx = span.start.line.saturating_sub(1) as usize;
    let line_text = index.line_text(text, line_idx);
    let from = span.start.column.saturating_sub(1) as usize;
    let to = span.end.column.saturating_sub(1) as usize;
    line_text
        .chars()
        .skip(from)
        .take(to.saturating_sub(from))
        .map(|c| c.len_utf16() as u32)
        .sum()
}

/// Pulls `name -> type` pairs out of a record type.
///
/// Read off the type, which is where the field names are right now, rather than
/// off the rendered text: a record renders one field per line, and taking that
/// back apart is how a member ends up wrong about a field whose type happens to
/// contain a brace.
pub fn record_members(ty: &Type) -> Vec<(String, String)> {
    let fields = match &ty.kind {
        TypeKind::Record(fields, _) => fields,
        // A userdata carries its capabilities as fields of its metatable.
        TypeKind::UserData { mt, .. } => match mt.as_deref().map(|t| &t.kind) {
            Some(TypeKind::Record(fields, _)) => fields,
            _ => return Vec::new(),
        },
        // A value inferred from a call is nilable in the default configuration,
        // and its members are the ones the non-nil arm of the union carries.
        TypeKind::Union(items) => {
            return items
                .iter()
                .map(record_members)
                .find(|members| !members.is_empty())
                .unwrap_or_default();
        }
        _ => return Vec::new(),
    };
    fields
        .iter()
        .filter_map(|(key, value)| {
            let ConstValue::String(name) = key else {
                return None;
            };
            Some((
                String::from_utf8_lossy(name.as_ref()).into_owned(),
                value.to_string(),
            ))
        })
        .collect()
}

/// Pulls `name -> type` pairs out of a rendered record type like
/// `{ x: int, y: int }`. The symbol table keeps types as display text, so
/// member completion has to read them back; nesting is tracked so a comma

/// Every token that belongs to an attribute: the sigil, the name, and whatever
/// the name is given to. `@name(...)` is one syntactic form, so a word inside
/// the parentheses belongs to the attribute rather than to whatever it happens
/// to name. The rule is about the form, not about any particular attribute.
fn attribute_tokens(
    tokens: &[duka_lib::duka_frontend::lexer::token::Token],
) -> std::collections::HashSet<usize> {
    let mut out = std::collections::HashSet::new();
    for (i, (kind, _)) in tokens.iter().enumerate() {
        if !matches!(kind, TokenKind::At) {
            continue;
        }
        // The next thing that is not a comment. A `---` line can stand between
        // the sigil and the name it documents, and looking only at `i + 1` would
        // decide that `@` introduces nothing.
        let mut next = i + 1;
        while tokens.get(next).is_some_and(|(k, _)| k.is_comment()) {
            next += 1;
        }
        if !matches!(tokens.get(next).map(|(k, _)| k), Some(TokenKind::Ident(_))) {
            continue;
        }
        out.insert(i);
        out.insert(next);
        let mut after = next + 1;
        while tokens.get(after).is_some_and(|(k, _)| k.is_comment()) {
            after += 1;
        }
        if !matches!(tokens.get(after).map(|(k, _)| k), Some(TokenKind::LParen)) {
            continue;
        }
        let mut depth = 0usize;
        for (j, (k, _)) in tokens.iter().enumerate().skip(after) {
            match k {
                TokenKind::LParen => depth += 1,
                TokenKind::RParen => {
                    depth -= 1;
                    if depth == 0 {
                        out.insert(j);
                        break;
                    }
                }
                _ => {}
            }
            out.insert(j);
        }
    }
    out
}

pub fn semantic_tokens_range(data: &[SemanticToken], range: Range) -> Vec<SemanticToken> {
    let mut out = Vec::with_capacity(data.len());
    let mut line = 0u32;
    let mut character = 0u32;
    let mut prev_line = 0u32;
    let mut prev_char = 0u32;
    for token in data {
        line += token.delta_line;
        character = if token.delta_line == 0 {
            character + token.delta_start
        } else {
            token.delta_start
        };
        let end_character = character + token.length;
        if line < range.start.line
            || (line == range.start.line && end_character <= range.start.character)
        {
            continue;
        }
        if line > range.end.line || (line == range.end.line && character >= range.end.character) {
            continue;
        }
        let delta_line = line.saturating_sub(prev_line);
        let delta_start = if delta_line == 0 {
            character.saturating_sub(prev_char)
        } else {
            character
        };
        out.push(SemanticToken {
            delta_line,
            delta_start,
            length: token.length,
            token_type: token.token_type,
            token_modifiers_bitset: token.token_modifiers_bitset,
        });
        prev_line = line;
        prev_char = character;
    }
    out
}

pub fn semantic_tokens(
    text: &str,
    tokens: &[duka_lib::duka_frontend::lexer::token::Token],
    table: &SymbolTable,
    roles: &HashMap<Span, Role>,
    enums: &[duka_lib::duka_frontend::analyzer::EnumType],
) -> Vec<SemanticToken> {
    let mut data = Vec::with_capacity(tokens.len());
    let index = LineIndex::new(text);
    let variant_spans: std::collections::HashSet<Span> = enums
        .iter()
        .flat_map(|en| en.variants.iter().map(|v| v.span))
        .collect();
    // Same resolution order as `SymbolTable::lookup_named`, but paid once for
    // the whole file instead of walking every scope for every identifier.
    let mut names: HashMap<&str, SymbolType> = HashMap::new();
    let mut keywordish: HashSet<&str> = HashSet::new();
    for scope in table.scopes().iter().rev() {
        for (name, syms) in scope.all_symbols() {
            if let Some(sym) = syms.iter().next_back() {
                if sym.attributes.has_keywordish() {
                    keywordish.insert(name.as_ref());
                }
                names
                    .entry(name.as_ref())
                    .and_modify(|existing| {
                        if sym.symbol_type.is_type() {
                            *existing = sym.symbol_type.clone();
                        }
                    })
                    .or_insert(sym.symbol_type.clone());
            }
        }
    }
    let attributes = attribute_tokens(tokens);
    let mut positioned: Vec<(Position, u32, u32)> = Vec::with_capacity(tokens.len());
    for i in 0..tokens.len() {
        let (kind, span) = &tokens[i];
        if kind.is_terminator() {
            continue;
        }
        let mut before = i;
        while before > 0 && tokens.get(before - 1).is_some_and(|(k, _)| k.is_comment()) {
            before -= 1;
        }
        let prev = if before == 0 {
            None
        } else {
            tokens.get(before - 1).map(|(k, _)| k)
        };
        let token_type = if attributes.contains(&i) {
            Some(SEMANTIC_ATTRIBUTE)
        } else {
            match kind {
                TokenKind::Dots => Some(SEMANTIC_VARARG),
                TokenKind::Ident(name) => {
                    if is_metamethod(name) {
                        Some(SEMANTIC_METAMETHOD)
                    } else {
                        match roles.get(span) {
                            Some(Role::MethodCall) => Some(SEMANTIC_FUNCTION),
                            Some(Role::FieldAccess) => Some(SEMANTIC_PROPERTY),
                            Some(Role::Concept) => Some(SEMANTIC_FUNCTION),
                            None if variant_spans.contains(span) => Some(SEMANTIC_ENUM_MEMBER),
                            None => ident_semantic_type(&names, &keywordish, kind, prev),
                        }
                    }
                }
                TokenKind::True | TokenKind::False | TokenKind::Nil => Some(SEMANTIC_CONSTANT),
                TokenKind::Int(_) | TokenKind::Float(_) => Some(SEMANTIC_NUMBER),
                TokenKind::String(_) => Some(SEMANTIC_STRING),
                k if k.is_keyword() => Some(SEMANTIC_KEYWORD),
                k if k.is_binop() || k.is_unop() => Some(SEMANTIC_OPERATOR),
                _ => None,
            }
        };
        let Some(token_type) = token_type else {
            continue;
        };
        positioned.push((
            index.position(text, span.start.line, span.start.column),
            utf16_len(&index, text, *span),
            token_type,
        ));
    }
    positioned.sort_unstable_by_key(|(start, _, _)| (start.line, start.character));
    let mut prev_line = 0u32;
    let mut prev_char = 0u32;
    for (start, length, token_type) in positioned {
        let delta_line = start.line.saturating_sub(prev_line);
        let delta_start = if delta_line == 0 {
            start.character.saturating_sub(prev_char)
        } else {
            start.character
        };
        data.push(SemanticToken {
            delta_line,
            delta_start,
            length,
            token_type,
            token_modifiers_bitset: 0,
        });
        prev_line = start.line;
        prev_char = start.character;
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;
    use duka_lib::duka_shared::errors::Position as SrcPosition;
    use tower_lsp::lsp_types::{Position as LspPosition, TextDocumentContentChangeEvent};

    fn span(line: u32, column: u32, len: u32) -> Span {
        let start = SrcPosition {
            line,
            column,
            at_char: line * 100 + column,
        };
        Span {
            start,
            end: SrcPosition {
                column: column + len,
                at_char: start.at_char + len,
                ..start
            },
        }
    }

    #[test]
    fn semantic_tokens_are_monotonic_when_tokens_arrive_out_of_order() {
        let text = "alpha beta\ngamma\n";
        let tokens: Vec<Token> = vec![
            (TokenKind::Ident("gamma".into()), span(2, 1, 5)),
            (TokenKind::Ident("alpha".into()), span(1, 1, 5)),
            (TokenKind::Ident("beta".into()), span(1, 7, 4)),
        ];
        let data = semantic_tokens(text, &tokens, &SymbolTable::default(), &HashMap::new(), &[]);
        assert_eq!(data.len(), 3);
        let mut line = 0u32;
        let mut character = 0u32;
        for (i, token) in data.iter().enumerate() {
            line += token.delta_line;
            character = if token.delta_line == 0 {
                character + token.delta_start
            } else {
                token.delta_start
            };
            assert!(token.delta_start < u32::MAX, "delta_start wrapped at {i}");
        }
        assert_eq!(line, 1);
    }

    #[test]
    fn semantic_tokens_cover_tmlanguage_categories() {
        let text =
            "local n = 42\nlocal s = \"hi\"\nlocal ok = true\nif n > 0 then\n    n = n + 1\nend\n";
        let lexer = duka_lib::duka_frontend::prelude::LexerWithMacro::new(
            std::io::Cursor::new(text.as_bytes()),
            duka_lib::duka_shared::types::SourceName::Unnamed,
            Default::default(),
        );
        use duka_lib::duka_shared::types::DukaLexer;
        let stream = lexer.tokenize().expect("tokens");
        let tokens = &stream.tokens;
        let data = semantic_tokens(text, tokens, &SymbolTable::default(), &HashMap::new(), &[]);
        let mut line = 0u32;
        let mut character = 0u32;
        let mut found = HashMap::new();
        for t in &data {
            line += t.delta_line;
            character = if t.delta_line == 0 {
                character + t.delta_start
            } else {
                t.delta_start
            };
            let word: String = text
                .lines()
                .nth(line as usize)
                .unwrap_or("")
                .chars()
                .skip(character as usize)
                .take(t.length as usize)
                .collect();
            found.insert(word, t.token_type);
        }
        assert_eq!(found.get("42"), Some(&SEMANTIC_NUMBER));
        assert_eq!(found.get("\"hi\""), Some(&SEMANTIC_STRING));
        assert_eq!(found.get("true"), Some(&SEMANTIC_CONSTANT));
        assert_eq!(found.get("if"), Some(&SEMANTIC_KEYWORD));
        assert_eq!(found.get(">"), Some(&SEMANTIC_OPERATOR));
        assert_eq!(found.get("+"), Some(&SEMANTIC_OPERATOR));
    }

    #[test]
    fn semantic_tokens_range_keeps_deltas_within_bounds() {
        let data = vec![
            SemanticToken {
                delta_line: 0,
                delta_start: 1,
                length: 3,
                token_type: SEMANTIC_VARIABLE,
                token_modifiers_bitset: 0,
            },
            SemanticToken {
                delta_line: 1,
                delta_start: 0,
                length: 2,
                token_type: SEMANTIC_VARIABLE,
                token_modifiers_bitset: 0,
            },
        ];
        let range = Range::new(LspPosition::new(0, 0), LspPosition::new(1, 2));
        let clipped = semantic_tokens_range(&data, range);
        assert!(
            clipped
                .iter()
                .all(|token| token.delta_line < u32::MAX && token.delta_start < u32::MAX)
        );
    }

    #[test]
    fn apply_change_accepts_a_range_past_the_end_of_text() {
        let mut text = "abc".to_owned();
        let change = TextDocumentContentChangeEvent {
            range: Some(Range::new(LspPosition::new(9, 9), LspPosition::new(9, 12))),
            range_length: None,
            text: "X".to_owned(),
        };
        apply_change(&mut text, &change);
        assert_eq!(text, "abcX");
    }

    #[test]
    fn repeated_malformed_edits_leave_valid_utf8() {
        let mut text = "a😀bé\nsecond".to_owned();
        let positions = [
            (0, 2),
            (0, 3),
            (5, 5),
            (99, 99),
            (0, 0),
            (1, 0),
            (1, 4),
            (1, 100),
        ];
        for (i, &(line, character)) in positions.iter().enumerate() {
            let change = TextDocumentContentChangeEvent {
                range: Some(Range::new(
                    LspPosition::new(line, character),
                    LspPosition::new(line, character + 1),
                )),
                range_length: None,
                text: if i % 2 == 0 {
                    "X".to_owned()
                } else {
                    "😀".to_owned()
                },
            };
            apply_change(&mut text, &change);
            assert!(std::str::from_utf8(text.as_bytes()).is_ok());
        }
    }
}
