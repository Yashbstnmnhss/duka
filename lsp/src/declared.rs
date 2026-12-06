//! The standard library, written out as declarations.

use std::collections::HashMap;
use std::fmt::Write as _;

use duka_lib::duka_frontend::lexer::token::TokenKind;
use duka_lib::duka_shared::attributes::ATTRIBUTES;
use duka_lib::duka_shared::docs::{
    ConstraintMeta, DocType, MetaInfo, MetaItemInfo, ParamMeta, ReturnMeta, VarMeta, WhereMeta,
};
use duka_lib::duka_shared::effects::{EFFECT_ATOMS, Effect};
use duka_lib::duka_shared::errors::Span;
use tower_lsp::lsp_types::Url;

use crate::docs;

/// The scheme the editor resolves these files under. A path that ends in `.duka`
/// so the editor picks the DUKA grammar for it without being told.
pub const SCHEME: &str = "duka-virtual";

/// What every generated file opens with. A blank line follows it, so this is the
/// file talking about itself rather than documenting its first declaration.
const PREAMBLE: &str = "\
--- The Builtins
";

/// One generated file, and where inside it each builtin landed.
#[derive(Clone)]
pub struct Generated {
    /// The file name, such as `os.duka`.
    pub name: String,
    pub text: String,
    /// Written as a path: `print`, `os.exit`, `Pick`.
    pub line_of: HashMap<String, u32>,
}

impl Generated {
    pub fn uri(&self) -> Option<Url> {
        let mut url = Url::parse(&format!("{SCHEME}:/")).ok()?;
        url.path_segments_mut().ok()?.extend(self.name.split('/'));
        Some(url)
    }

    pub fn line_of(&self, path: &str) -> Option<u32> {
        self.line_of.get(path).copied()
    }
}

/// A builder that keeps track of the line it is writing, because a declaration
/// file is only useful if the editor can be told *where* in it to go.
struct Writer {
    text: String,
    line: u32,
    line_of: HashMap<String, u32>,
}

impl Writer {
    fn new(header: &str) -> Self {
        let mut w = Writer {
            text: String::new(),
            line: 0,
            line_of: HashMap::new(),
        };
        w.raw(header);
        w
    }

    fn raw(&mut self, line: &str) {
        for l in line.split('\n') {
            self.text.push_str(l);
            self.text.push('\n');
            self.line += 1;
        }
    }

    // fn blank(&mut self) {
    //     if !self.text.ends_with("\n\n") {
    //         self.raw("");
    //     }
    // }

    /// A comment run, written the way a project writes documentation. Every line
    /// of prose is prefixed, and an empty one is written bare so the run stays a
    /// run: a comment separated from what it documents does not attach to it.
    fn doc(&mut self, text: &str) {
        let body = text.trim();
        if body.is_empty() {
            return;
        }
        if !self.text.ends_with("\n\n") && !self.text.is_empty() {
            self.text.push('\n');
            self.line += 1;
        }
        for l in body.lines() {
            let l = l.trim();
            if l.is_empty() {
                self.raw("---");
            } else {
                self.raw(&format!("--- {l}"));
            }
        }
    }

    /// Writes one declaration and remembers the line it is on.
    fn declare(&mut self, path: &str, meta: &MetaInfo) {
        let Some(decl) = declaration(meta) else {
            return;
        };
        if !self.text.ends_with("\n\n") && !self.text.is_empty() {
            self.text.push('\n');
            self.line += 1;
        }
        self.doc(meta.doc);
        self.line_of.insert(path.to_owned(), self.line);
        self.raw(&decl);
        self.raw("");
    }
}

/// The declaration for one builtin, written the way a project writes it.
///
/// Returns `None` for a module: a module is a table of what is in it rather than
/// something declared, so it is a section here rather than a line.
fn declaration(meta: &MetaInfo) -> Option<String> {
    let attrs = meta.attributes();
    let attrs_str = if attrs.inner().is_empty() {
        "@declare ".to_owned()
    } else {
        format!(
            "{}\n@declare\n",
            attrs
                .inner()
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        )
    };
    Some(match &meta.info {
        MetaItemInfo::Function {
            returns,
            params,
            type_params,
            where_clauses,
            constraints,
        } => {
            let params = written_params(params);
            let (tys, var_arg) = written_returns(returns, type_params);
            format!(
                "{attrs_str}function {}{}{}{}{}{}{}",
                writable(meta.name)?,
                written_type_params(type_params),
                signature_tail(&params, tys, var_arg),
                if where_clauses.is_empty() { "" } else { "\n\t" },
                written_wheres(where_clauses),
                if constraints.is_empty() { "" } else { "\n\t" },
                written_provides(constraints),
            )
        }
        // A static is a value the runtime provides: the name is the value's and
        // the type is what it holds. The inner meta is the type, and reading it
        // as a declaration would say nothing about the value at all.
        MetaItemInfo::Static { inner } => {
            let ty = match &inner.info {
                MetaItemInfo::UserData { ty_name, .. } => (*ty_name).to_owned(),
                _ => inner.get_type().to_string(),
            };
            format!("{attrs_str}local {}: {ty}", writable(meta.name)?)
        }
        MetaItemInfo::Constant { ty, .. } => {
            // a declaration takes no value: there would be nothing to do with one
            format!("{attrs_str}@const local {}: {ty}", writable(meta.name)?)
        }
        MetaItemInfo::Type { params } => {
            let params = params
                .iter()
                .map(|p| format!("{}: {}", p.name, p.kind))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "{attrs_str}type function {}({params})",
                writable(meta.name)?
            )
        }
        MetaItemInfo::UserData { ty_name, methods } => {
            let methods = methods
                .iter()
                .map(|m| m.name)
                .collect::<Vec<_>>()
                .join(", ");
            // The name of a userdata is a type, so it is declared as one: what
            // a reader can write is a type, and the methods are prose.
            format!("{attrs_str}userdata {ty_name}({methods})\n@declare type {ty_name} = userdata")
        }
        MetaItemInfo::Module { .. } => format!("{attrs_str}module {}", meta.name),
    })
}

/// A name the language will not accept where a declaration wants one.
///
/// A builtin may be registered under a keyword -- `io.type` is one -- and there
/// is no way to write it. A declaration that does not parse is worse than no
/// declaration, because it puts an error in a file the reader opened on purpose,
/// so such a name is left out and the prose above it still stands.
fn writable(name: &str) -> Option<&str> {
    (!is_reserved(name)).then_some(name)
}

fn written_params(params: &'static [ParamMeta]) -> Vec<ParamMeta> {
    params
        .iter()
        .filter(|p| !is_reserved(p.name))
        .cloned()
        .collect()
}

fn written_provides(provides: &'static [ConstraintMeta]) -> String {
    if provides.is_empty() {
        return String::new();
    }
    format!(
        "provide({})",
        provides
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    )
}
fn written_wheres(wheres: &'static [WhereMeta]) -> String {
    if wheres.is_empty() {
        return String::new();
    }
    format!(
        "where {}",
        wheres
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// The `<T, V>` a generic declaration is written with. A parameter the
/// signature mentions is a name the file has to declare, or the annotation
/// names something that is not there. A declaration writes them straight after
/// the name, which is the declaration form -- `f.<T>()` is how a *call* asks.
fn written_type_params(vars: &[VarMeta]) -> String {
    if vars.is_empty() {
        return String::new();
    }
    let list = vars
        .iter()
        .map(|v| {
            let name = if v.pack {
                format!("...{}", v.name)
            } else {
                v.name.to_owned()
            };
            match &v.bound {
                None => name,
                Some(bound) => format!("{name}: {bound}"),
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("<{list}>")
}

/// The returns a declaration can write: a pack that supplies the rest of the
/// list names it, and the list itself is not written out.
fn written_returns<'a>(returns: &'a ReturnMeta, type_params: &[VarMeta]) -> (&'a [DocType], bool) {
    if returns.var_arg
        && let Some(DocType::Param(name)) = returns.tys.last()
        && type_params.iter().any(|v| v.pack && v.name == *name)
    {
        let last = returns.tys.len() - 1;
        return (&returns.tys[..last], true);
    }
    (returns.tys, returns.var_arg)
}

const RESERVED: &[&str] = &[
    "end", "if", "else", "for", "while", "return", "local", "function", "type", "object", "global",
    "export", "const", "do", "break", "continue", "then", "self",
];

#[inline]
fn is_reserved(name: &str) -> bool {
    RESERVED.contains(&name)
}

/// `(s: string, ...): string` -- what a declaration needs in order to be one: the
/// parameters with their types, and what it hands back.
///
/// A default is left out. The registration writes what a human would read
/// ("Assertion failed", `- 1`, `"r".to_owned()`), and those are not expressions
/// the language accepts. What a parameter falls back to belongs in the prose
/// above it, which is where a reader is looking for it anyway.
///
/// `ReturnMeta` renders as `[count] text` because that is what a hover wants to
/// say. A declaration wants the type, so it is built from `tys` instead: nothing
/// written for no return, one type written bare, several as a tuple.
fn signature_tail(
    params: &[ParamMeta],
    tys: &[duka_lib::duka_shared::docs::DocType],
    var_arg: bool,
) -> String {
    let mut out = String::from("(");
    for (i, p) in params.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        if p.var_arg {
            out.push_str("...");
            continue;
        }
        let ty = p.ty.to_string();
        let ty = parenthesise(&ty);
        // an optional parameter is `ty | nil`, not a `?` after the name: the `?`
        // in `name?` is how a hover reads it, not how the language writes it
        let ty = if p.optional {
            format!("{ty} | nil")
        } else {
            ty
        };
        let _ = write!(out, "{}: {}", p.name, ty);
    }
    out.push(')');
    let tys: Vec<String> = tys.iter().map(|t| t.to_string()).collect();
    match (tys.len(), var_arg) {
        (0, false) => {}
        // `(T, ...)`: an open tail is written as a tuple, which is the form the
        // language parses
        (0, true) => out.push_str(": ..."),
        (1, false) => {
            let _ = write!(out, ": {}", tys[0]);
        }
        (1, true) => {
            let _ = write!(out, ": {}...", tys[0]);
        }
        (_, false) => {
            let _ = write!(out, ": ({})", tys.join(", "));
        }
        (_, true) => {
            let _ = write!(out, ": ({}, ...)", tys.join(", "));
        }
    }
    out
}

/// A union needs parentheses where a parameter is read: `(function | table)`
/// parses, and `function | table` reads as the start of another declaration.
fn parenthesise(ty: &str) -> String {
    if ty.contains(" | ") || ty.contains(" & ") {
        format!("({ty})")
    } else {
        ty.to_owned()
    }
}

fn core_members() -> &'static [MetaInfo] {
    docs::value_builtin_metas()
        .iter()
        .find(|m| m.name == "core")
        .and_then(docs::as_module)
        .unwrap_or_default()
}

/// Every file worth generating: the global builtins, one per module, and the
/// type context builtins. Built once, the first time anything asks: a goto or
/// a hover asks on every keystroke, and rebuilding the text each time made
/// both pay for the whole registry.
pub fn generated() -> &'static [Generated] {
    &FILES
}

static FILES: std::sync::LazyLock<Vec<Generated>> = std::sync::LazyLock::new(|| {
    let mut out = vec![];
    let metas = docs::value_builtin_metas();

    let mut core = Writer::new(PREAMBLE);
    for member in core_members() {
        core.declare(member.name, member);
    }
    out.push(Generated {
        name: "core.duka".to_owned(),
        text: core.text,
        line_of: core.line_of,
    });

    for module in metas.iter().filter(|m| m.name != "core") {
        let Some(inner) = docs::as_module(module) else {
            continue;
        };
        let header = format!(
            "{PREAMBLE}\n\
             --- This file is `{name}` (aka the module name)\n",
            name = module.name
        );
        let mut w = Writer::new(&header);
        for member in inner {
            w.declare(&format!("{}.{}", module.name, member.name), member);
        }
        out.push(Generated {
            name: format!("{}.duka", module.name),
            text: w.text,
            line_of: w.line_of,
        });
    }

    let type_header = format!(
        "{PREAMBLE}\n\
         --- This file is the type context builtins.\n"
    );
    let mut types = Writer::new(&type_header);
    for meta in docs::type_builtin_metas() {
        types.declare(meta.name, meta);
    }
    declare_module_types(&mut types, metas);
    out.push(Generated {
        name: "type.duka".to_owned(),
        text: types.text,
        line_of: types.line_of,
    });

    let mut attributes = Writer::new(PREAMBLE);
    for (name, _, doc) in ATTRIBUTES {
        attributes.doc(doc.get_doc().content);
        attributes
            .line_of
            .insert(format!("@{name}"), attributes.line);
        attributes.raw(&format!("@{name}"));
        attributes.raw("");
    }
    out.push(Generated {
        name: "attributes.duka".to_owned(),
        text: attributes.text,
        line_of: attributes.line_of,
    });

    let mut effects = Writer::new(PREAMBLE);
    for effect in EFFECT_ATOMS {
        let name = effect.name();
        effects.doc(crate::docs::effect_prose(*effect));
        effects
            .line_of
            .insert(format!("effect:{name}"), effects.line);
        effects.raw(&format!("@effects({name})"));
        effects.raw("");
    }
    out.push(Generated {
        name: "effects.duka".to_owned(),
        text: effects.text,
        line_of: effects.line_of,
    });

    out
});

/// The types the standard library's modules provide, mirrored into the type
/// context.
///
/// A module is a table of what it holds, and some of what it holds is a type:
/// a file is a type, a compiled regular expression is a type. A type position
/// reads a module as a table of those, so the type context -- where the types
/// live -- says what each module provides, under the module's own name.
fn declare_module_types(types: &mut Writer, metas: &[MetaInfo]) {
    for module in metas.iter().filter(|m| m.name != "core") {
        let Some(inner) = docs::as_module(module) else {
            continue;
        };
        let users: Vec<&str> = inner
            .iter()
            .filter_map(|m| match &m.info {
                MetaItemInfo::UserData { ty_name, .. } => Some(*ty_name),
                _ => None,
            })
            .collect();
        if users.is_empty() {
            continue;
        }
        types.doc(&format!("The types the `{}` module provides.", module.name));
        // for user in &users {
        //     types.raw(&format!("type {user} = userdata"));
        // }
        let fields = users
            .iter()
            .map(|u| format!("{u}: userdata"))
            .collect::<Vec<_>>()
            .join(", ");
        types.raw(&format!("type {} = {{ {fields} }}", module.name));
    }
}

pub fn locate(path: &str) -> Option<(Url, u32)> {
    generated()
        .iter()
        .find_map(|file| Some((file.uri()?, file.line_of(path)?)))
}

pub fn text_for(uri: &Url) -> Option<&'static str> {
    generated()
        .iter()
        .find(|file| file.uri().as_ref() == Some(uri))
        .map(|file| file.text.as_str())
}

/// The previous token that carries meaning, skipping comments and EOF.
fn prev_sig(tokens: &[(TokenKind, Span)], mut at: usize) -> Option<usize> {
    while at > 0 {
        at -= 1;
        if !tokens[at].0.is_comment() && !tokens[at].0.is_terminator() {
            return Some(at);
        }
    }
    None
}

/// The virtual-file key for an `@attribute` or an effect atom in `@effects(...)`.
pub fn virtual_key(tokens: &[(TokenKind, Span)], index: usize) -> Option<String> {
    let TokenKind::Ident(name) = &tokens.get(index)?.0 else {
        return None;
    };
    let name = name.as_str();

    if let Some(p) = prev_sig(tokens, index)
        && matches!(tokens[p].0, TokenKind::At)
    {
        return Some(format!("@{name}"));
    }

    if Effect::parse(name).is_none() {
        return None;
    }

    let mut depth = 0usize;
    let mut at = index;
    while let Some(p) = prev_sig(tokens, at) {
        match &tokens[p].0 {
            TokenKind::RParen => depth += 1,
            TokenKind::LParen if depth > 0 => depth -= 1,
            TokenKind::LParen => {
                let is_effects = prev_sig(tokens, p)
                    .is_some_and(|a| matches!(&tokens[a].0, TokenKind::Ident(n) if n == "effects"))
                    && prev_sig(tokens, p)
                        .and_then(|a| prev_sig(tokens, a))
                        .is_some_and(|a| matches!(tokens[a].0, TokenKind::At));
                if is_effects {
                    return Some(format!("effect:{name}"));
                }
            }
            _ => {}
        }
        at = p;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    use duka_lib::duka_frontend::prelude::LexerWithMacro;
    use duka_lib::duka_shared::types::{DukaLexer, SourceName};

    fn key_at(src: &str, name: &str) -> Option<String> {
        let lexer = LexerWithMacro::new(
            Cursor::new(src.as_bytes()),
            SourceName::Unnamed,
            Default::default(),
        );
        let stream = lexer.tokenize().expect("tokens");
        let toks = &stream.tokens[..];
        let i = toks
            .iter()
            .position(|(k, _)| matches!(k, TokenKind::Ident(n) if n == name))
            .expect("ident present");
        virtual_key(toks, i)
    }

    #[test]
    fn an_attribute_name_gets_the_attribute_key() {
        assert_eq!(
            key_at("@declare\nfunction f()\nend\n", "declare"),
            Some("@declare".to_owned())
        );
    }

    #[test]
    fn effect_atoms_in_an_effects_group_get_effect_keys() {
        let src = "@effects(external, deny(throw))\nfunction f()\nend\n";
        assert_eq!(key_at(src, "external"), Some("effect:external".to_owned()));
        assert_eq!(key_at(src, "throw"), Some("effect:throw".to_owned()));
    }

    #[test]
    fn a_user_variable_named_like_an_effect_is_not_hijacked() {
        assert_eq!(key_at("local throw = 1\n", "throw"), None);
        assert_eq!(key_at("local effects = 1\n", "effects"), None);
    }

    #[test]
    fn an_effect_atom_outside_an_effects_group_is_not_hijacked() {
        let src = "local x = f(throw)\n";
        assert_eq!(key_at(src, "throw"), None);
    }

    #[test]
    fn the_virtual_files_have_keys_for_attributes_and_effects() {
        assert_eq!(
            locate("@effects").map(|(uri, _)| uri.as_str().to_owned()),
            Some("duka-virtual:/attributes.duka".to_owned())
        );
        assert_eq!(
            locate("effect:throw").map(|(uri, _)| uri.as_str().to_owned()),
            Some("duka-virtual:/effects.duka".to_owned())
        );
    }

    /// A static is a value the runtime provides, so it is written as one: the
    /// name is the value's and the type is what it holds.
    #[test]
    fn a_static_is_written_as_the_value_it_is() {
        let files = generated();
        let io = files.iter().find(|f| f.name == "io.duka").unwrap();
        assert!(
            io.text.contains("@declare local stdout: IOOut"),
            "{}",
            io.text
        );
    }

    /// A module holds types as well as values, and a type position reads a
    /// module as a table of them -- so the type context says what each module
    /// provides, under the module's own name.
    #[test]
    fn the_type_context_mirrors_the_types_a_module_provides() {
        let files = generated();
        let types = files.iter().find(|f| f.name == "type.duka").unwrap();
        assert!(types.text.contains("type io = {"), "{}", types.text);
        assert!(types.text.contains("File: userdata"), "{}", types.text);
    }

    #[test]
    fn a_module_is_a_file_and_a_builtin_is_a_line_in_it() {
        let files = generated();
        assert!(
            files.iter().any(|f| f.name == "os.duka"),
            "one file per module"
        );
        let os = files.iter().find(|f| f.name == "os.duka").unwrap();
        assert!(os.text.contains("@declare\nfunction exit("), "{}", os.text);
        let (uri, line) = locate("os.exit").expect("os.exit is somewhere to land");
        assert_eq!(uri.as_str(), "duka-virtual:/os.duka");
        // the located line starts the block that declares `exit`; the block
        // carries its attributes above the declaration itself
        let block: Vec<&str> = os
            .text
            .lines()
            .skip(line as usize)
            .take_while(|l| !l.is_empty())
            .collect();
        assert!(
            block.contains(&"function exit(code: int | nil)"),
            "the located block declares exit: {block:?}"
        );
    }

    /// A global builtin is a member of core, so `print` belongs in the file about
    /// the globals rather than in one named after a module it is not in.
    #[test]
    fn a_global_builtin_lands_in_core() {
        let (uri, _) = locate("print").expect("print is somewhere to land");
        assert_eq!(uri.as_str(), "duka-virtual:/core.duka");
    }

    /// A default in the registration is written for a reader ("Assertion failed",
    /// `"r".to_owned()`), not as an expression, so it cannot become one. The
    /// parameter keeps its place and its type.
    #[test]
    fn a_parameter_default_is_left_to_the_prose() {
        let os = generated()
            .iter()
            .find(|f| f.name == "os.duka")
            .cloned()
            .unwrap();
        assert!(
            os.text.contains("function exit(code: int | nil)"),
            "{}",
            os.text
        );
        assert!(
            !os.text.contains("exit(code: int | nil = "),
            "a default is not an expression: {}",
            os.text
        );
    }
}
