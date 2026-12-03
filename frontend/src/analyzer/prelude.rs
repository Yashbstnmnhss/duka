use std::cell::RefCell;
use std::io::{Cursor, Read};
use std::rc::Rc;
use std::sync::Arc;

use duka_shared::attributes::Attributes;
use duka_shared::constants::cfn::{COSTATUS, FILE_TYPE};
use duka_shared::errors::{DukaSpannedError, Span};
use duka_shared::types::{DukaAnalyzer, DukaLexer, DukaParser, SourceInfo, SourceName};

use crate::lexer::LexerWithMacro;
use crate::{
    analyzer::{
        BuiltinRules, ScopeAnalysis, ScopeAnalyzer,
        builtin::TypeBuiltinsContext,
        eval::{EvalCtx, EvalCtxInit},
        tyval::{TypeValue, TypeValueExt},
    },
    parser::{Parser, ast::TypeFnParam},
};

use crate::lexer::token::TokenKind;
use duka_shared::config::DukaAnalyzerConfig;
use duka_shared::docs::{BuiltinInfo, MetaInfo, MetaItemInfo, MetaScope, TypeParamMeta};
use duka_shared::dtype::{DukaType, Type, TypeKind};
use duka_shared::utils::{SymbolTableViewer, SymbolType};
use duka_shared::value::ConstValue;
use std::collections::HashMap;
use std::sync::LazyLock;

pub const TYPE_PRELUDE: &str = include_str!("./builtin/builtin.duka");
struct TypePrelude {
    type_fns: Vec<crate::analyzer::TypeFn>,
    aliases: Vec<(Box<str>, crate::parser::ast::TypeDesc)>,
    inline_type_fns: Vec<crate::analyzer::InlineTypeFn>,
    errors: Vec<DukaSpannedError>,
}

fn type_prelude() -> &'static TypePrelude {
    static PRELUDE: LazyLock<TypePrelude> = LazyLock::new(|| {
        let mut lexer = LexerWithMacro::new(
            Cursor::new(TYPE_PRELUDE),
            SourceName::Virtual("__type_prelude__".into()),
            Default::default(),
        );
        lexer_macros_prelude(&mut lexer);
        let Ok(stream) = lexer.tokenize() else {
            return TypePrelude {
                type_fns: vec![],
                aliases: vec![],
                inline_type_fns: vec![],
                errors: vec![],
            };
        };
        let Ok(chunk) = Parser::parse(stream, Default::default()) else {
            return TypePrelude {
                type_fns: vec![],
                aliases: vec![],
                inline_type_fns: vec![],
                errors: vec![],
            };
        };
        let ((_, prelude_data), errs) = ScopeAnalyzer.analyze(&chunk, Default::default());
        let prelude = prelude_data;
        TypePrelude {
            type_fns: prelude.type_fns,
            aliases: prelude.aliases,
            inline_type_fns: prelude.inline_type_fns,
            errors: errs.into_iter().collect(),
        }
    });
    &PRELUDE
}

pub fn lexer_macros_prelude<Source: Read>(lexer: &mut LexerWithMacro<Source>) {
    for (i, cs) in COSTATUS.iter().enumerate() {
        lexer.predefine(
            format!("COSTATUS{i}"),
            vec![TokenKind::String(
                cs.to_string().into_bytes().into_boxed_slice(),
            )],
        );
    }
    for (i, cs) in FILE_TYPE.iter().enumerate() {
        lexer.predefine(
            format!("FILE_TYPE{i}"),
            vec![TokenKind::String(
                cs.to_string().into_bytes().into_boxed_slice(),
            )],
        );
    }
}

pub fn type_prelude_meta() -> &'static MetaInfo {
    static META: LazyLock<MetaInfo> = LazyLock::new(|| {
        let prelude = type_prelude();
        let mut items: Vec<MetaInfo> = vec![];
        for tf in prelude.type_fns.iter() {
            items.push(type_fn_meta(tf.name.clone().into_string(), &tf.params));
        }
        for f in prelude.inline_type_fns.iter() {
            items.push(type_fn_meta(f.name.clone().into_string(), &f.params));
        }

        let inner: &'static [MetaInfo] = Box::leak(items.into_boxed_slice());
        MetaInfo {
            name: "type-context",
            doc: "Builtins for type-context",
            example: None,
            info: MetaItemInfo::Module { inner },
            flags: &[("feature", &["type-context"])],
        }
    });
    &META
}

fn type_fn_meta(name: String, params: &[TypeFnParam]) -> MetaInfo {
    let params: Vec<TypeParamMeta> = params
        .iter()
        .map(|p| {
            let (name, kind) = match p {
                TypeFnParam::Name(n, _) => (n.0.clone(), "type".to_owned()),
                TypeFnParam::Kinded(n, kind, _, _) => (n.0.clone(), kind.to_string()),
                TypeFnParam::Typed(n, ty, _) => (n.0.clone(), ty.to_string()),
                TypeFnParam::Var(_, Some(n)) => (format!("...{}", n.0), "type".to_owned()),
                TypeFnParam::Var(_, None) => ("...".to_owned(), "type".to_owned()),
            };
            TypeParamMeta {
                name: Box::leak(name.into_boxed_str()),
                kind: Box::leak(kind.into_boxed_str()),
            }
        })
        .collect();
    MetaInfo {
        name: Box::leak(name.into_boxed_str()),
        doc: "",
        example: None,
        info: MetaItemInfo::Type {
            params: Box::leak(params.into_boxed_slice()),
        },
        flags: &[],
    }
}

fn enabled(meta: &MetaInfo, cfg: &DukaAnalyzerConfig) -> bool {
    if let Some(features) = meta.get_flag("feature")
        && let Some(on) = &cfg.features
        && !features.iter().any(|f| on.iter().any(|o| o == f))
    {
        return false;
    }
    let Some(since) = meta.get_flag("since").and_then(|s| s.first()) else {
        return true;
    };
    let Some(edition) = &cfg.edition else {
        return true;
    };
    duka_shared::features::compare_versions(edition, since).is_none_or(|o| o.is_lt())
}

pub fn inject_builtins(
    analysis: &mut ScopeAnalysis,
    registrations: &[BuiltinInfo],
    cfg: &DukaAnalyzerConfig,
) {
    analysis.userdata_types = userdata_methods(registrations);
    analysis.builtin_rules = builtin_rules(registrations);
    for (scope, meta) in registrations {
        if !enabled(meta, cfg) {
            continue;
        }
        match scope {
            MetaScope::Global => {
                if let MetaItemInfo::Module { inner } = &meta.info {
                    for member in inner.iter() {
                        if enabled(member, cfg) {
                            declare_value(analysis, member);
                        }
                    }
                }
            }
            MetaScope::Module => {
                declare_module(analysis, meta, cfg);
            }
        }
    }
    // A userdata that a module declares belongs to that module: `io.File` is
    // read through `io`, and `userdata io.File` names the same type. Only a
    // userdata the runtime registers globally is a bare name here.
    let global_userdata: Vec<Box<str>> = registrations
        .iter()
        .filter(|(scope, _)| *scope == MetaScope::Global)
        .filter_map(|(_, meta)| match &meta.info {
            MetaItemInfo::Module { inner } => Some(inner.as_ref()),
            _ => None,
        })
        .flatten()
        .filter_map(|member| match &member.info {
            MetaItemInfo::UserData { ty_name, .. } => Some((*ty_name).into()),
            _ => None,
        })
        .collect();
    for name in global_userdata {
        declare(
            analysis,
            &name,
            SymbolType::Variable,
            Type::UserData(name.clone(), None),
            Attributes::default(),
        );
    }
}

/// Declares everything a file does not say itself, in one order: the type
/// prelude, the type builtins, then the runtime's value builtins. Both the
/// entry and a required module go through this, so a name like `as` has the
/// same signature whichever way a file is analyzed.
pub fn inject_all(
    analysis: &mut ScopeAnalysis,
    registrations: &[BuiltinInfo],
    cfg: &DukaAnalyzerConfig,
    ctx: &TypeBuiltinsContext,
) -> Vec<DukaSpannedError> {
    let errors = inject_type_prelude(analysis);
    inject_type_builtins(analysis, cfg, ctx);
    inject_builtins(analysis, registrations, cfg);
    errors
}

/// What every builtin says about its own call, keyed by the name it is called
/// by.
fn builtin_rules(registrations: &[BuiltinInfo]) -> HashMap<Box<str>, BuiltinRules> {
    let mut out = HashMap::new();
    for (_, meta) in registrations {
        let MetaItemInfo::Module { inner } = &meta.info else {
            continue;
        };
        for member in inner.iter() {
            let MetaItemInfo::Function {
                where_clauses,
                constraints,
                returns,
                ..
            } = &member.info
            else {
                continue;
            };
            if where_clauses.is_empty()
                && constraints.is_empty()
                && !returns.tys.iter().any(|t| t.calls_a_type_fn())
            {
                continue;
            }
            out.insert(
                member.name.into(),
                BuiltinRules {
                    where_clauses: where_clauses.to_vec().into(),
                    constraints: constraints.to_vec().into(),
                    returns: returns.clone(),
                },
            );
        }
    }
    out
}

/// The methods of every userdata the runtime offers, keyed by the name that
/// tells one userdata from another.
fn userdata_methods(
    registrations: &[BuiltinInfo],
) -> HashMap<Box<str>, Box<[(Box<str>, Type, bool)]>> {
    let mut out = HashMap::new();
    for (_, meta) in registrations {
        let MetaItemInfo::Module { inner } = &meta.info else {
            continue;
        };
        for member in inner.iter() {
            let MetaItemInfo::UserData { ty_name, methods } = &member.info else {
                continue;
            };
            let methods: Box<[(Box<str>, Type, bool)]> = methods
                .iter()
                .filter_map(|m| {
                    let ty = match &m.info {
                        MetaItemInfo::Function { .. } | MetaItemInfo::Constant { .. } => {
                            m.get_type()
                        }
                        _ => return None,
                    };
                    // A static method takes no receiver, so `:` must not skip a
                    // parameter the written signature does not have.
                    let is_static = m.get_flag("static_method").is_some();
                    Some((m.name.into(), ty, is_static))
                })
                .collect();
            out.insert((*ty_name).into(), methods);
        }
    }
    out
}

/// The type context builtins. They are callable in a type position but they are
/// not types, so they get their own kind instead of resolving as one. Values and
/// declarations both come from the caller's context, never from a global.
pub fn inject_type_builtins(
    analysis: &mut ScopeAnalysis,
    cfg: &DukaAnalyzerConfig,
    ctx: &TypeBuiltinsContext,
) {
    // A host's own entries go first, so registering the same name again
    // shadows a shipped one the way `VM::set_global` overwrites a global.
    for decl in ctx
        .decls()
        .iter()
        .filter(|d| !matches!(&d.info, MetaItemInfo::Module { .. }))
    {
        inject_type_members(analysis, std::slice::from_ref(decl), cfg, ctx);
    }
    for decl in ctx.decls().iter() {
        if let MetaItemInfo::Module { inner } = &decl.info {
            inject_type_members(analysis, inner, cfg, ctx);
        }
    }
}

fn inject_type_members(
    analysis: &mut ScopeAnalysis,
    members: &[MetaInfo],
    cfg: &DukaAnalyzerConfig,
    ctx: &TypeBuiltinsContext,
) {
    for member in members.iter().filter(|m| enabled(m, cfg)) {
        if analysis.symbols.lookup_anywhere(member.name).is_some() {
            continue;
        }
        let Some(value) = type_builtin_value(member, cfg, ctx) else {
            continue;
        };
        analysis.type_values.insert(member.name.into(), value);
        analysis
            .symbols
            .declare_builtin(member.name, SymbolType::TypeBuiltin, Type::Any);
    }
}

/// What one entry of the builtin module stands for. A module is registered as
/// a record in the context (`Patterns`, `Brands`, ...); its members are read
/// through `.`. Feature gating still applies when the record is handed to a
/// particular analysis: a member whose flag the config does not enable is
/// left out of the copy that goes into the type namespace.
fn type_builtin_value(
    meta: &MetaInfo,
    cfg: &DukaAnalyzerConfig,
    ctx: &TypeBuiltinsContext,
) -> Option<TypeValue> {
    match &meta.info {
        MetaItemInfo::Type { .. } | MetaItemInfo::Constant { .. } => ctx.value(meta.name),
        MetaItemInfo::Module { inner } => {
            let record = ctx.value(meta.name)?;
            let TypeKind::Record(fields, mt) = &record.kind else {
                return Some(record);
            };
            let kept: Vec<(ConstValue, Box<TypeValue>)> = inner
                .iter()
                .filter(|m| enabled(m, cfg))
                .filter_map(|m| {
                    let key = ConstValue::String(m.name.as_bytes().to_vec().into_boxed_slice());
                    fields.iter().find(|(k, _)| *k == key).cloned()
                })
                .collect();
            Some(DukaType::TypeTable(kept, mt.clone()))
        }
        _ => None,
    }
}

/// A module is reached through its name and holds its members, so reading one is
/// a field read, which is what `Type::TypeTable` already means.
fn declare_module(analysis: &mut ScopeAnalysis, meta: &MetaInfo, cfg: &DukaAnalyzerConfig) {
    let fields = match &meta.info {
        MetaItemInfo::Module { inner } => inner
            .iter()
            .filter(|m| enabled(m, cfg))
            .map(|m| member_field(analysis, m))
            .collect::<Option<Vec<_>>>(),
        _ => None,
    };
    let Some(fields) = fields else { return };
    let table = Type::TypeTable(fields, None);
    // A module is readable from a type position too: `io.File` is a member of
    // the table `io`, and `userdata io.File` reads the same table.
    analysis.type_values.insert(
        meta.name.into(),
        crate::analyzer::tyval::tv(table.clone()),
    );
    declare(
        analysis,
        meta.name,
        SymbolType::Variable,
        table,
        meta.attributes(),
    );
}

/// Everything a module can hold as a value, or `None` for something that is
/// only meaningful inside a type position.
fn member_field(analysis: &ScopeAnalysis, meta: &MetaInfo) -> Option<(ConstValue, Box<Type>)> {
    let ty = match &(meta.info) {
        MetaItemInfo::Function { .. } | MetaItemInfo::Constant { .. } => type_of(analysis, meta),
        // a userdata is a payload of its own: the type says which one, and the
        // methods it has are kept beside the class table
        MetaItemInfo::UserData { ty_name, .. } => Type::UserData((*ty_name).into(), None),
        MetaItemInfo::Static { inner, .. } => return member_field(analysis, inner),
        MetaItemInfo::Module { .. } | MetaItemInfo::Type { .. } => return None,
    };
    Some((
        ConstValue::String(meta.name.as_bytes().to_vec().into_boxed_slice()),
        Box::new(ty),
    ))
}

/// The type of a builtin, with the names it holds read.
///
/// A builtin may name a type the language declares -- `type(CoStatus)` -- and
/// the scope that says what the name is has to be asked, because the metadata
/// itself knows only the name.
fn type_of(analysis: &ScopeAnalysis, meta: &MetaInfo) -> Type {
    meta.get_type_with(&|name, args| resolve_named_type(analysis, name, args))
}

/// What a name in a builtin's signature is.
///
/// It is read the way a type position reads it: an alias is the type it stands
/// for, and a type function is applied to the arguments it was given.
fn resolve_named_type(analysis: &ScopeAnalysis, name: &str, args: &[Type]) -> Option<Type> {
    let init = EvalCtxInit {
        source: Arc::new(SourceInfo {
            name: SourceName::Virtual("__builtins__".into()),
            source: Arc::from(Vec::new()),
        }),
        contributed: Rc::new(RefCell::new(Vec::new())),
        viewer: SymbolTableViewer::new(&analysis.symbols),
        type_fns: &analysis.type_fns,
        inline_type_fns: &analysis.inline_type_fns,
        objects: &analysis.objects,
        enums: &analysis.enums,
        userdata_types: &analysis.userdata_types,
        aliases: &analysis.aliases,
        type_values: &analysis.type_values,
        results: analysis.call_cache.clone(),
        modules: Some(&analysis.modules),
        provider: None,
        report_errors: false,
        module: None,
    };
    let mut ev = EvalCtx::new(init);
    let span = Span::default();
    // what the name is decides how it is read: a type function is applied, and
    // anything else is the type it names
    // A dotted name is a module-qualified type function: `Units.Of(T, int)`.
    // Read it the way a type position reads any path, with the resolved
    // arguments applied to the member.
    if name.contains('.') {
        let mut parts = name.split('.');
        let first = parts.next()?;
        let mut path = crate::parser::ast::Path::Base((first.to_owned(), span));
        for part in parts {
            path = crate::parser::ast::Path::Chain(
                Box::new(path),
                crate::parser::ast::PathSuffix::Dot((part.to_owned(), span)),
            );
        }
        let args: Vec<crate::parser::ast::Node> = args
            .iter()
            .map(|a| {
                crate::parser::ast::Node(
                    crate::parser::ast::NodeKind::TypeLit(crate::parser::ast::TypeDesc::from_type(
                        a.clone(),
                    )),
                    span,
                )
            })
            .collect();
        let call = crate::parser::ast::Node(
            crate::parser::ast::NodeKind::Call(
                Box::new(crate::parser::ast::Node(
                    crate::parser::ast::NodeKind::Access(Box::new(path)),
                    span,
                )),
                args.into_boxed_slice(),
            ),
            span,
        );
        return Some(ev.eval_type(&crate::parser::ast::TypeDesc::Expr(Box::new(call))).to_type());
    }
    let symbol = analysis.symbols.lookup_anywhere(name);
    let applied = matches!(
        symbol.map(|s| &s.symbol_type),
        Some(SymbolType::TypeFunction(_))
    );
    let desc = if applied {
        let callee = crate::parser::ast::Node(
            crate::parser::ast::NodeKind::Access(Box::new(crate::parser::ast::Path::Base((
                name.into(),
                span,
            )))),
            span,
        );
        let args = args
            .iter()
            .map(|a| {
                crate::parser::ast::Node(
                    crate::parser::ast::NodeKind::TypeLit(crate::parser::ast::TypeDesc::from_type(
                        a.clone(),
                    )),
                    span,
                )
            })
            .collect::<Vec<_>>();
        crate::parser::ast::TypeDesc::Expr(Box::new(crate::parser::ast::Node(
            crate::parser::ast::NodeKind::Call(Box::new(callee), args.into_boxed_slice()),
            span,
        )))
    } else {
        crate::parser::ast::TypeDesc::Named(name.into(), span)
    };
    Some(ev.eval_type(&desc).to_type())
}

fn declare_value(analysis: &mut ScopeAnalysis, meta: &MetaInfo) {
    let (ty, kind) = match &(meta.info) {
        MetaItemInfo::Function { .. } | MetaItemInfo::Constant { .. } => {
            let ty = type_of(analysis, meta);
            let kind = match &(ty).kind {
                // a callable reads as a function, the same as one written in the
                // file, rather than as a bare table of properties
                TypeKind::Function(_) => SymbolType::Function,
                _ => SymbolType::Variable,
            };
            (ty, kind)
        }
        MetaItemInfo::UserData { ty_name, .. } => {
            // the name of a userdata is the name of its type
            (
                Type::UserData((*ty_name).into(), None),
                SymbolType::Variable,
            )
        }
        MetaItemInfo::Static { inner } => return declare_value(analysis, inner),
        MetaItemInfo::Module { .. } | MetaItemInfo::Type { .. } => return,
    };
    declare(analysis, meta.name, kind, ty, meta.attributes());
}

fn declare(
    analysis: &mut ScopeAnalysis,
    name: &str,
    symbol_type: SymbolType,
    ty: Type,
    attributes: Attributes,
) {
    // a name the file declares itself wins, which is how a local shadows a
    // builtin
    if analysis.symbols.lookup_anywhere(name).is_some() {
        return;
    }
    analysis
        .symbols
        .declare_builtin_with(name, symbol_type, ty, attributes);
}

/// Inject prelude types into analysis data
/// Locally defined names always shadow prelude definitions
pub fn inject_type_prelude(analysis: &mut ScopeAnalysis) -> Vec<DukaSpannedError> {
    if TYPE_PRELUDE.trim().is_empty() {
        return vec![];
    }
    let prelude = type_prelude();
    for tf in prelude.type_fns.iter() {
        if analysis.symbols.lookup_anywhere(tf.name.as_ref()).is_none() {
            let id = analysis.type_fns.len();
            analysis
                .symbols
                .declare_type_function(tf.name.clone(), Span::default(), id);
            analysis.type_fns.push(tf.clone());
        }
    }

    for (name, td) in prelude.aliases.iter() {
        if analysis.symbols.lookup_anywhere(name.as_ref()).is_none() {
            let id = analysis.aliases.len();
            analysis
                .symbols
                .declare_type_alias(name.as_ref(), Span::default(), id);
            analysis.aliases.push((name.clone(), td.clone()));
        }
    }

    for f in prelude.inline_type_fns.iter() {
        if analysis.symbols.lookup_anywhere(f.name.as_ref()).is_none() {
            let id = analysis.inline_type_fns.len();
            analysis
                .symbols
                .declare_inline_type_function(f.name.clone(), Span::default(), id);
            analysis.inline_type_fns.push(f.clone());
        }
    }

    prelude.errors.clone()
}
