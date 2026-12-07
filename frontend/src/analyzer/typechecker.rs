use super::destructuring;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use duka_shared::attributes::Attributes;
use duka_shared::constants::{MetaMethod, catt, ccallish, cpar, ctype};
use duka_shared::features::FeatureSet;
use duka_shared::utils::Symbol;
use duka_shared::{
    config::StrictConfig,
    constants::csugar,
    dtype::{
        CmpOp, Constraint, FunctionType, Label, Nilability, NumPred, ObjectId, Pattern, Pred,
        Quant, Subject, TextPred, Type, TypeKind, TypeVar, self_marker, substitute_self, to_vars,
    },
    effects::{EFFECT_ATOMS, Effect, EffectSet},
    errors::{DukaErrorKind, DukaErrorLevel, DukaSemanticError, DukaSpannedError, Span},
    types::{BinOp, SourceInfo, UnOp},
    utils::{SymbolTableViewer, SymbolType},
    value::{ConstValue, DukaFloat, DukaFloatWrapper, DukaInt},
};

use crate::analyzer::destructuring::Bind;
use crate::analyzer::postadapter::RewriteItems;
use crate::analyzer::prelude::inject_type_builtins;
use crate::analyzer::typeexpr::{self, make_fn_decl};
use crate::analyzer::visitors::type_to_checker;
use crate::analyzer::{
    BindingKind, BuiltinRules, CheckerData, GenericBinding, ModuleType, TypeBuiltinsContext,
    attributes, typevalue,
};

use crate::parser::ast::TypeField;
use crate::solver::{self, Solver};
use crate::{
    analyzer::{
        AnalyzerData, CallResults, EnumType, InlineTypeFn, TypeFn, Visit, Visitor,
        eval::{EvalCtx, EvalCtxInit},
        modules::DukaSourceProvider,
        objects::{self, MethodLink, ObjectMethod, ObjectType},
        typevalue::{ConceptAnswer, TypeLeaf, TypeValue, TypeValueExt, tv},
    },
    parser::ast::{
        Attrs, Block, DestructingTerm, Destructuring, DukaChunk, Expr, Field, FuncBody,
        FunctionSig, If, IfClause, Match, MatchClause, Node, NodeKind, Param, Path, PathSuffix,
        ReturnAnnotation, Stmt, TypeDesc, TypeFnParam, TypeParam, TypeParamBehavior, TypeParamMode,
        WhereClause,
    },
};
use duka_shared::attributes::AttrReturns;
use duka_shared::docs::{ConstraintMeta, DocType, WhereMeta};
use duka_shared::dtype::{DukaType, FnWhere, Immutability, TypeMark, TypeVarBehavior, TypeVarMode};

#[derive(Debug, Clone, PartialEq)]
pub struct TypeChecker {
    type_ctx: TypeBuiltinsContext,
}

impl Default for TypeChecker {
    fn default() -> Self {
        Self {
            type_ctx: TypeBuiltinsContext::with_builtins(),
        }
    }
}

impl TypeChecker {
    pub fn with_type_context(type_ctx: TypeBuiltinsContext) -> Self {
        Self { type_ctx }
    }

    pub fn type_context(&self) -> &TypeBuiltinsContext {
        &self.type_ctx
    }
}

impl TypeChecker {
    /// Infers the value level shape of a module: the type of every `export`ed
    /// symbol plus the type `require` gives back to the importer
    ///
    /// `key` is the module's own name in the map, which is what every class it
    /// declares is stamped with: an id only indexes the table of the file that
    /// handed it out, so a class that leaves through a `require` has to say which
    /// table that is.
    pub fn analyze_module<'a>(
        &self,
        chunk: &'a DukaChunk,
        mut data: AnalyzerData,
        provider: Option<&'a dyn DukaSourceProvider>,
        key: Option<&str>,
    ) -> (CheckerData, Vec<DukaSpannedError>, ModuleValue) {
        inject_type_builtins(&mut data.1, &data.0, &self.type_ctx);
        let source = Arc::new(chunk.source_info.clone());
        let (inferred, inferred_closures, inferred_do_values, inferred_effects) =
            Self::infer_returns(chunk, &data, provider, key);
        let mut ctx = TypeCheckerCtx::new(source, &data, provider, key.map(Box::from));
        ctx.returns.inferred_returns = inferred;
        ctx.returns.inferred_closures = inferred_closures;
        ctx.returns.inferred_do_values = inferred_do_values;
        ctx.returns.inferred_effects = inferred_effects;
        ctx.mark_pipe_operands(chunk);
        {
            // the literal's body is walked before the declaration beside it,
            // so what it is being given is recorded first. This pass is only
            // for the shapes: what it finds is the walk's to report, and a
            // name it cannot see yet is not a mistake.
            let saved_errors = std::mem::take(&mut ctx.out.errors);
            let saved_reported = std::mem::take(&mut ctx.out.reported_unknown_types);
            let mut seeds = SeedContextualParams(&mut ctx);
            chunk.visit(&mut seeds);
            ctx.out.errors = saved_errors;
            ctx.out.reported_unknown_types = saved_reported;
        }
        // The file-level policy is in force before the first statement:
        // top-level code is not inside a function body, so it needs a collector
        // of its own for its calls and global writes.
        let effects_root = ctx.effect_root();
        ctx.returns.eff_collect.push(effects_root);
        chunk.visit(&mut ctx);

        let tail = chunk
            .block
            .0
            .iter()
            .rev()
            .find(|stmt| matches!(stmt.0, NodeKind::Return(..)))
            .and_then(|tail| ctx.infer_tail(tail));

        ctx.returns.eff_collect.pop();
        let mut links = std::mem::take(&mut ctx.tables.links);
        let generic_bindings = std::mem::take(&mut ctx.tables.generic_bindings);
        let type_at_span = std::mem::take(&mut ctx.tables.type_at_span);
        links.sort_by_key(|l| (l.call_span, l.name_span, l.decl_span, l.owner));
        links.dedup();

        let value = ctx.module_value(tail);

        let (errors, backfills, rewrites) = ctx.finish();
        data.1.module_value = value.clone();
        for (id, span, ty, value) in backfills {
            match id {
                Some(id) => {
                    data.1.symbols.set_type_display(id, ty);
                    if let Some(value) = value {
                        data.1.symbols.set_type_value(id, Arc::new(value));
                    }
                }
                None => {
                    data.1.symbols.set_type_at_span(span, ty);
                    if let Some(value) = value {
                        data.1.symbols.set_type_value_at_span(span, Arc::new(value));
                    }
                }
            }
        }
        data.1.links = links;
        data.1.generic_bindings = generic_bindings;
        data.1.type_at_span.extend(type_at_span);
        ((data, rewrites), errors.collect(), value)
    }

    fn infer_returns<'a>(
        chunk: &'a DukaChunk,
        data: &'a AnalyzerData,
        provider: Option<&'a dyn DukaSourceProvider>,
        module: Option<&str>,
    ) -> (
        HashMap<Box<str>, InferredReturns>,
        HashMap<Span, InferredReturns>,
        HashMap<Span, Vec<Type>>,
        HashMap<Span, EffectSet>,
    ) {
        let source = Arc::new(chunk.source_info.clone());
        let mut inferred: (
            HashMap<Box<str>, InferredReturns>,
            HashMap<Span, InferredReturns>,
            HashMap<Span, Vec<Type>>,
            HashMap<Span, EffectSet>,
        ) = (
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
        );
        for _ in 0..MAX_INFER_ROUNDS {
            let mut collect =
                TypeCheckerCtx::new(source.clone(), data, provider, module.map(Box::from));

            collect.returns.collect_mode = true;
            collect.returns.inferred_returns = inferred.0.clone();
            collect.returns.inferred_closures = inferred.1.clone();
            collect.returns.inferred_do_values = inferred.2.clone();
            collect.returns.inferred_effects = inferred.3.clone();
            {
                // the literal's body is walked before the declaration beside
                // it, so what it is being given is recorded first
                let mut seeds = SeedContextualParams(&mut collect);
                chunk.visit(&mut seeds);
            }
            chunk.visit(&mut collect);
            if collect.returns.collected_returns == inferred.0
                && collect.returns.collected_closures == inferred.1
                && collect.returns.collected_do_values == inferred.2
                && collect.returns.collected_effects == inferred.3
            {
                break;
            }
            inferred = (
                collect.returns.collected_returns,
                collect.returns.collected_closures,
                collect.returns.collected_do_values,
                collect.returns.collected_effects,
            );
        }
        inferred
    }

    pub fn analyze_with_modules<'a>(
        &self,
        chunk: &'a DukaChunk,
        mut data: AnalyzerData,
        provider: Option<&'a dyn DukaSourceProvider>,
    ) -> (CheckerData, impl Iterator<Item = DukaSpannedError>) {
        inject_type_builtins(&mut data.1, &data.0, &self.type_ctx);
        let source = Arc::new(chunk.source_info.clone());
        let (inferred, inferred_closures, inferred_do_values, inferred_effects) =
            Self::infer_returns(chunk, &data, provider, None);
        let mut ctx = TypeCheckerCtx::new(source, &data, provider, None);
        ctx.returns.inferred_returns = inferred;
        ctx.returns.inferred_closures = inferred_closures;
        ctx.returns.inferred_do_values = inferred_do_values;
        ctx.returns.inferred_effects = inferred_effects;
        ctx.mark_pipe_operands(chunk);
        {
            // the literal's body is walked before the declaration beside it,
            // so what it is being given is recorded first. This pass is only
            // for the shapes: what it finds is the walk's to report, and a
            // name it cannot see yet is not a mistake.
            let saved_errors = std::mem::take(&mut ctx.out.errors);
            let saved_reported = std::mem::take(&mut ctx.out.reported_unknown_types);
            let mut seeds = SeedContextualParams(&mut ctx);
            chunk.visit(&mut seeds);
            ctx.out.errors = saved_errors;
            ctx.out.reported_unknown_types = saved_reported;
        }
        // see `analyze_module`: the top level is a body too
        let effects_root = ctx.effect_root();
        ctx.returns.eff_collect.push(effects_root);
        chunk.visit(&mut ctx);

        let tail = chunk
            .block
            .0
            .iter()
            .rev()
            .find(|stmt| matches!(stmt.0, NodeKind::Return(..)))
            .and_then(|tail| ctx.infer_tail(tail));

        ctx.returns.eff_collect.pop();
        let mut links = std::mem::take(&mut ctx.tables.links);
        let generic_bindings = std::mem::take(&mut ctx.tables.generic_bindings);
        let type_at_span = std::mem::take(&mut ctx.tables.type_at_span);
        links.sort_by_key(|l| (l.call_span, l.name_span, l.decl_span, l.owner));
        links.dedup();

        let module_value = ctx.module_value(tail);

        let (errors, backfills, rewrites) = ctx.finish();
        data.1.module_value = module_value;
        for (id, span, ty, value) in backfills {
            match id {
                Some(id) => {
                    data.1.symbols.set_type_display(id, ty);
                    if let Some(value) = value {
                        data.1.symbols.set_type_value(id, Arc::new(value));
                    }
                }
                None => {
                    data.1.symbols.set_type_at_span(span, ty);
                    if let Some(value) = value {
                        data.1.symbols.set_type_value_at_span(span, Arc::new(value));
                    }
                }
            }
        }
        data.1.links = links;
        data.1.generic_bindings = generic_bindings;
        data.1.type_at_span.extend(type_at_span);

        ((data, rewrites), errors)
    }
}

type Multi = (Vec<Type>, Option<Box<Type>>);

/// What the `break` of a body carries, which is what the body is worth.
///
/// A `break` leaves the nearest `do` rather than the function, so it is where a
/// `do`'s value comes from.
fn break_types_of(checker: &mut TypeCheckerCtx<'_>, block: &Block, own: Option<&str>) -> Vec<Type> {
    let mut carried: Vec<Vec<Type>> = vec![];
    gather_breaks(checker, block, own, true, &mut carried);
    let widest = carried.iter().map(Vec::len).max().unwrap_or(0);
    let mut gathered = InferredReturns::default();
    for tys in &carried {
        let mut tys = tys.clone();
        tys.resize(widest, Type::Nil);
        gathered.merge(&tys);
    }
    gathered.types.into_vec()
}

fn has_break(block: &Block) -> bool {
    for stmt in block.0.iter() {
        if matches!(stmt.0, NodeKind::Break(..)) {
            return true;
        }
        let found = match &stmt.0 {
            NodeKind::Do(inner, ..) => has_break(inner),
            NodeKind::Expr(inner) => match &inner.0 {
                NodeKind::Do(block, ..) => has_break(block),
                _ => false,
            },
            NodeKind::While(_, blk, ..)
            | NodeKind::ForNumeric(_, _, _, _, blk, _)
            | NodeKind::ForGeneric(_, _, blk, ..) => has_break(blk),
            NodeKind::If(if_) => {
                has_break(&if_.0.0)
                    || if_.1.iter().any(|clause| has_break(&clause.0))
                    || if_.2.as_ref().is_some_and(|els| has_break(els))
            }
            NodeKind::Match(m) => m.1.iter().any(|clause| has_break(&clause.1)),
            _ => false,
        };
        if found {
            return true;
        }
    }
    false
}

fn gather_breaks(
    checker: &mut TypeCheckerCtx<'_>,
    block: &Block,
    own: Option<&str>,
    direct: bool,
    out: &mut Vec<Vec<Type>>,
) {
    for stmt in block.0.iter() {
        match &stmt.0 {
            NodeKind::Break(to, values, _) => {
                let mine = match to {
                    None => direct,
                    Some(name) => own == Some(name.0.as_str()),
                };
                if mine {
                    let (tys, _) = checker.infer_expr_list(values);
                    out.push(tys);
                }
            }
            // a `do` the desugarer invented opens no body of its own, so a
            // `break` in it leaves whatever encloses the fold
            NodeKind::Do(inner, ..) if !stmt.0.is_breakable_do() => {
                gather_breaks(checker, inner, own, direct, out)
            }
            // one that is a body keeps its own `break`s, but a name aimed past
            // it still has to be seen on the way out
            NodeKind::Do(inner, ..) => gather_breaks(checker, inner, own, false, out),
            // a `do` written where a value is expected is the same body, one
            // wrapper down: a `break` in it leaves that, not this
            NodeKind::Expr(inner) => {
                if let NodeKind::Do(block, ..) = &inner.0 {
                    gather_breaks(checker, block, own, false, out);
                }
            }
            // a loop is a body too, and takes no value of its own -- but a name
            // aimed past it still counts for whoever it names
            NodeKind::While(_, blk, ..)
            | NodeKind::ForNumeric(_, _, _, _, blk, _)
            | NodeKind::ForGeneric(_, _, blk, ..) => gather_breaks(checker, blk, own, false, out),
            NodeKind::If(if_) => {
                // What a condition proves has to be in force while its branch's
                // `break` values are read: a `do` value is gathered after the
                // ordinary walk popped the frames that held those facts.
                for clause in std::iter::once(&if_.0).chain(if_.1.iter()) {
                    checker.scopes.facts.push(Default::default());
                    for c in checker.condition_facts(&clause.1, true) {
                        checker.apply(&c);
                    }
                    gather_breaks(checker, &clause.0, own, direct, out);
                    checker.scopes.facts.pop();
                }
                if let Some(els) = &if_.2 {
                    checker.scopes.facts.push(Default::default());
                    for clause in std::iter::once(&if_.0).chain(if_.1.iter()) {
                        for c in checker.condition_facts(&clause.1, false) {
                            checker.apply(&c);
                        }
                    }
                    gather_breaks(checker, els, own, direct, out);
                    checker.scopes.facts.pop();
                }
            }
            NodeKind::Match(m) => {
                for clause in m.1.iter() {
                    gather_breaks(checker, &clause.1, own, direct, out);
                }
                if let Some(els) = &m.2 {
                    gather_breaks(checker, els, own, direct, out);
                }
            }
            _ => {}
        }
    }
}

/// What a `do` block is worth, read from what its `break` carried.
fn do_value(checker: &mut TypeCheckerCtx<'_>, block: &Block, own: Option<&str>) -> Vec<Type> {
    if let Some(gathered) = checker.returns.inferred_do_values.get(&do_span(block)) {
        return gathered.clone();
    }
    break_types_of(checker, block, own)
}

fn loop_parts(kind: &NodeKind) -> Option<(&Block, Option<&str>)> {
    match kind {
        NodeKind::While(_, blk, _, label)
        | NodeKind::ForNumeric(_, _, _, _, blk, label)
        | NodeKind::ForGeneric(_, _, blk, _, label) => {
            Some((blk, label.as_ref().map(|n| n.0.as_str())))
        }
        _ => None,
    }
}

/// Whether a loop can end on its own rather than only through `break`.
fn loop_falls_through(kind: &NodeKind) -> bool {
    match kind {
        NodeKind::While(cond, ..) => !matches!(cond.0, NodeKind::Literal(ConstValue::Bool(true))),
        _ => true,
    }
}

/// A loop's value: what `break` carried plus `nil` for a natural exit.
fn loop_value(checker: &mut TypeCheckerCtx<'_>, kind: &NodeKind) -> Vec<Type> {
    let Some((block, own)) = loop_parts(kind) else {
        return vec![];
    };
    let mut tys = do_value(checker, block, own);
    let falls_through = loop_falls_through(kind);
    if tys.is_empty() {
        if falls_through || has_break(block) {
            tys.push(Type::Nil);
        }
    } else if falls_through {
        for ty in &mut tys {
            *ty = Type::from_union_kept(vec![ty.clone(), Type::Nil]);
        }
    }
    tys
}

/// The class a name was written as, when the adapter lowered one under it.
fn class_named(checker: &TypeCheckerCtx<'_>, name: &str) -> Option<Type> {
    let id = checker.env.objects.iter().position(|o| &*o.name == name)?;
    let o = &checker.env.objects[id];
    Some(DukaType::new(TypeKind::Object {
        id,
        name: o.name.clone(),
        base: o.base,
        args: Box::new([]),
        module: checker.env.module.clone(),
        mt: None,
    }))
}

fn path_last_name(path: &crate::parser::ast::Path) -> Option<Box<str>> {
    use crate::parser::ast::{Path, PathSuffix};
    match path {
        Path::Base((n, _)) => Some(n.clone().into_boxed_str()),
        Path::Chain(_, PathSuffix::Dot((n, _))) => Some(n.clone().into_boxed_str()),
        _ => None,
    }
}

fn enum_named(checker: &mut TypeCheckerCtx<'_>, name: &str) -> Option<Type> {
    let id = checker.env.enums.iter().position(|e| &*e.name == name)?;
    let e = &checker.env.enums[id];
    let names: Vec<&str> = e.type_params.iter().map(|p| p.name.as_ref()).collect();
    let value = TypeKind::Enum {
        id,
        name: e.name.clone(),
        variant: None,
        args: e
            .type_params
            .iter()
            .enumerate()
            .map(|(i, _)| Type::Var(i))
            .collect(),
        module: checker.env.module.clone(),
    };
    let vars: Vec<TypeVar> = e
        .type_params
        .iter()
        .map(|p| TypeVar {
            name: p.name.clone(),
            behavior: p.behavior,
            mode: p.mode,
            ..Default::default()
        })
        .collect();
    let fields = e
        .variants
        .iter()
        .map(|v| {
            let ty = match &v.params {
                None if !e.params.is_empty() => Type::new(TypeKind::Object {
                    id: e.object_id.unwrap_or(0),
                    name: e.name.clone(),
                    base: None,
                    args: match &(value) {
                        TypeKind::Enum { args, .. } => args.clone(),
                        _ => vec![Type::Any; e.type_params.len()].into(),
                    },
                    module: checker.env.module.clone(),
                    mt: None,
                }),
                None => {
                    // A `repr` enum without flags holds constants: a variant
                    // reads as its representation type, not as the variant tag.
                    let repr = e.repr.clone();
                    if let Some(repr) = repr
                        && !e.flags
                    {
                        checker.resolve_type_quiet(&repr)
                    } else {
                        Type::new(TypeKind::Enum {
                            id,
                            name: e.name.clone(),
                            args: vec![Type::Any; e.type_params.len()].into(),
                            module: checker.env.module.clone(),
                            variant: Some(v.name.clone()),
                        })
                    }
                }
                Some(params) => {
                    let params = params
                        .iter()
                        .map(|p| {
                            let n = normalize_generic_names(p, &names);
                            to_vars(&checker.resolve_type_quiet(&n), &names)
                        })
                        .collect();
                    let mut ret = value.clone();
                    if let TypeKind::Enum { variant, .. } = &mut ret {
                        *variant = Some(v.name.clone());
                    }
                    Type::Function(Some(FunctionType {
                        params,
                        returns: [DukaType::new(ret)].into(),
                        type_vars: vars.clone().into(),
                        ..Default::default()
                    }))
                }
            };
            (
                ConstValue::String(v.name.as_bytes().to_vec().into()),
                Box::new(ty),
            )
        })
        .collect();
    Some(Type::TypeTable(fields, None))
}

/// Where a `do` block was written, which is what its gathered value is keyed by.
#[inline(always)]
fn do_span(block: &Block) -> Span {
    block.0.last().map_or(Span::EMPTY, |stmt| stmt.1)
}

/// Where a body was written. A closure has no name of its own to file its
/// inferred returns under, so this is what it is keyed by instead.
#[inline(always)]
fn body_span(body: &FuncBody) -> Span {
    body.4.0.last().map_or(Span::EMPTY, |stmt| stmt.1)
}

const MAX_INFER_ROUNDS: usize = 64;

/// The value level shape of a module, what an importer gets from `require`
#[derive(Debug, Clone)]
pub struct ModuleValue {
    /// `require` hands this type back to the importer
    pub ty: Type,
    /// types of the symbols the module `export`s
    pub members: HashMap<Box<str>, Type>,
    /// What an attribute written on the exported declaration says about it.
    pub attributes: HashMap<Box<str>, Attributes>,
}
impl Default for ModuleValue {
    fn default() -> Self {
        Self {
            ty: Type::Table(None, None, None),
            members: HashMap::new(),
            attributes: HashMap::new(),
        }
    }
}

use crate::analyzer::builtin::concept_holds;

/// The immutable inputs the pass reads but never changes.
struct CtxEnv<'a> {
    source: Arc<SourceInfo>,
    viewer: SymbolTableViewer<'a>,
    objects: &'a [ObjectType],
    enums: &'a [EnumType],
    /// Which class each method's body belongs to, and whether it is static, so
    /// `Self` is that class inside it. A static method has no `self` value, but
    /// `Self` still names the class it was declared on.
    method_owner: HashMap<Span, (ObjectId, bool)>,
    aliases: &'a [(Box<str>, TypeDesc)],
    /// The type functions and values a name in the type namespace starts with.
    type_values: &'a HashMap<Box<str>, TypeValue>,
    type_fns: &'a [TypeFn],
    inline_type_fns: &'a [InlineTypeFn],
    userdata_types: &'a HashMap<Box<str>, Box<[(Box<str>, Type, bool)]>>,
    /// What the builtins say about their own calls
    builtin_rules: &'a HashMap<Box<str>, BuiltinRules>,
    call_cache: Arc<Mutex<CallResults>>,
    modules: &'a HashMap<Box<str>, ModuleType>,
    /// The module this file is, when it is one. `None` for the entry.
    ///
    /// Every class this file declares is stamped with it, so a class that leaves
    /// through a `require` says which file's table its id indexes.
    module: Option<Box<str>>,
    provider: Option<&'a dyn DukaSourceProvider>,

    strict: StrictConfig,
    effects: Option<EffectSet>,
    features: Option<FeatureSet>,
}

#[derive(Debug)]
/// The lexical stacks the walk pushes and pops.
struct CtxScopes {
    types: Vec<HashMap<Box<str>, Type>>,
    facts: Vec<HashMap<Box<str>, Type>>,
    ret_stack: Vec<Option<Multi>>,
    /// The where-clauses of the function whose body is being walked, so a
    /// generic `return` can check the value against its constraints.
    where_stack: Vec<Box<[WhereClause]>>,
    /// What `Self` means in the body being walked. The top is the innermost
    /// enclosing object; a table literal pushes its own placeholder while it is
    /// evaluated. `None` means no object or table encloses the annotation.
    self_ctx_stack: Vec<Option<Type>>,
}

impl Default for CtxScopes {
    fn default() -> Self {
        Self {
            types: vec![HashMap::new()],
            facts: vec![HashMap::new()],
            ret_stack: vec![None],
            where_stack: vec![],
            self_ctx_stack: vec![None],
        }
    }
}

#[derive(Debug, Default)]
/// What functions, closures, effects and `do` blocks hand back.
struct CtxReturns {
    collect_mode: bool,
    ret_collect: Vec<InferredReturns>,
    finished_returns: Vec<InferredReturns>,
    collected_returns: HashMap<Box<str>, InferredReturns>,
    inferred_returns: HashMap<Box<str>, InferredReturns>,

    collected_closures: HashMap<Span, InferredReturns>,
    inferred_closures: HashMap<Span, InferredReturns>,
    eff_collect: Vec<EffectSet>,
    collected_effects: HashMap<Span, EffectSet>,
    inferred_effects: HashMap<Span, EffectSet>,

    collected_do_values: HashMap<Span, Vec<Type>>,
    inferred_do_values: HashMap<Span, Vec<Type>>,
}

#[derive(Debug, Default)]
/// The `if`/`match` joins currently open.
struct CtxJoins {
    /// The `if`s currently open, each with the facts at its entry and at the
    /// end of each branch, so the branches can be joined when the whole `if`
    /// is done.
    if_joins: Vec<IfJoin>,
    /// The `match`es currently open, kept the same way as the `if`s.
    match_joins: Vec<IfJoin>,
    /// Where the `facts` stack stood when each open `if` began walking the
    /// clause group after its first; a clause met at that height is one of
    /// that `if`'s own, not a new `if`'s first clause.
    if_windows: Vec<usize>,
    /// The conditions of each `if` currently being walked, the whole list at a
    /// time.
    ///
    /// A clause after the first is read with the clauses above it known to be
    /// false, and those conditions are the `if`'s own fields -- the clause hook
    /// only sees its own clause, so the list is kept here by the walk that does
    /// see the whole `if`, one entry per `if` currently open.
    clause_conds: Vec<Vec<Box<Expr>>>,
}

#[derive(Debug, Default)]
/// Facts seeded before the walk reaches the declaration they are about.
struct CtxSeeds {
    /// The signature of each function the seeding pass met, so a call written
    /// after a function declaration can still read what it hands its callback
    /// before the walk declares the function itself.
    seed_sigs: HashMap<Box<str>, Type>,
    /// The name each function declares itself under, keyed by its body. The
    /// body is walked before the statement that declares the function, so a
    /// recursive call would otherwise resolve to nothing.
    seed_self: HashMap<Span, (Box<str>, Span, Type)>,
    /// The parameter types a function literal will be given, keyed by where its
    /// body was written. A lambda checked against a known signature is read
    /// with the parameters the caller supplies, so it needs no annotation of
    /// its own.
    ctx_params: HashMap<Span, Box<[Type]>>,
}

#[derive(Debug, Default)]
/// Tables filled while walking and read later.
struct CtxTables {
    generic_fns: HashMap<Box<str>, GenericDecl>,
    generic_bindings: Vec<(Span, Vec<GenericBinding>)>,
    links: Vec<MethodLink>,
    backfills: Vec<(Option<usize>, Span, Box<str>, Option<Type>)>,
    /// What each expression was inferred to be, keyed by where it is written.
    ///
    /// A loop body is walked before its iterator expression in the checker's
    /// own order, and a generic `for` has to know what it iterates before it can
    /// name the variables. The expression has already been inferred by then, so
    /// it is read back from here rather than inferred a second time.
    expr_types: HashMap<Span, Type>,
    /// The calls that sit inside a `|>` operand.
    ///
    /// `data |> f(x)` is `f(data, x)`, and the data only arrives when the
    /// adapter folds the pipe -- which is after this pass. Checking the call as
    /// it is written would count one argument where the fold will count two, so
    /// these are left to the expression reading below, which does no arity check.
    pipe_operands: std::collections::HashSet<Span>,
    /// what each name written as a member of a type resolved to, keyed by where
    /// it is written
    type_at_span: HashMap<Span, Arc<Type>>,
    /// What calls promised, held until the truth of the call is read.
    ///
    /// `not_nil(x)` answers whether `x` is not nil, so what it guarantees about
    /// `x` holds where that answer is known to be true -- `if not_nil(x) then`
    /// -- and not from the call onwards. Each entry carries the span of the
    /// call that promised it, so a condition picks up exactly what its own
    /// calls promised and nothing that was said somewhere else.
    pending: Vec<(Span, Constraint)>,
    /// Names that were declared `unknown` because nothing typed them. Their
    /// declaration already said so; a later use that complains about the
    /// `unknown` would say the same thing twice, so those are dropped.
    implicit_unknown: std::collections::HashSet<Box<str>>,
    /// The reified type parameters in scope, innermost function last. A
    /// `reflect.of.<T>()` inside one of them reads the dictionary the call
    /// carries instead of asking about an erased parameter.
    reified_frames: Vec<Vec<Box<str>>>,
    /// What each call has to append for the reified parameters of its callee,
    /// keyed by the span of the callee path: how many written parameters were
    /// left out (their defaults need the slot) and one dictionary per reified
    /// parameter.
    reified_calls: Vec<(Span, usize, Box<[Type]>)>,
}

#[derive(Debug, Default)]
/// What the pass reports and hands to the module table.
struct CtxOut {
    errors: Vec<DukaSpannedError>,
    export_members: HashMap<Box<str>, Type>,
    /// what an attribute written on an `export`ed declaration says about it, so
    /// `ModuleValue` can hand the importer more than a type
    export_attributes: HashMap<Box<str>, Attributes>,
    /// The unknown type names already reported, so that a name reached twice --
    /// once building the signature and once checking the body -- is one mistake
    /// and not two.
    reported_unknown_types: Vec<(Box<str>, Span)>,
}

#[derive(Debug)]
/// How the current walk is being run.
struct CtxMode {
    final_args: bool,
    /// Whether a member read is being recorded right now.
    ///
    /// Recording one resolves it, and resolving a type records the members in it,
    /// so the member being resolved is not in the table until it returns. Without
    /// this the same walk runs again over the same nodes and resolves that member
    /// a second time, for as long as it takes.
    recording_members: bool,
}
impl Default for CtxMode {
    fn default() -> Self {
        Self {
            final_args: true,
            recording_members: true,
        }
    }
}

struct TypeCheckerCtx<'a> {
    env: CtxEnv<'a>,
    scopes: CtxScopes,
    returns: CtxReturns,
    joins: CtxJoins,
    seeds: CtxSeeds,
    tables: CtxTables,
    out: CtxOut,
    mode: CtxMode,
    /// When a concept is re-evaluated at a call site, failures inside its
    /// expression point back at the call that bound the offending arguments.
    report_span: Option<Span>,
    rewrites: RewriteItems,
}

/// Finds the type names hiding in a type-level expression, so they get the same
/// check as the ones written in the plain type shapes. The derived visitor
/// already walks the whole expression; all it stops short of is the `TypeDesc`
/// inside a `TypeLit`, which is the one place a type can be written there.
struct TypeNameWalk<'ctx, 'a> {
    ctx: &'ctx mut TypeCheckerCtx<'a>,
    bound: Vec<Box<str>>,
}

/// Checks the names inside one type.
impl Visitor for TypeNameWalk<'_, '_> {
    fn visit_node(&mut self, expr: &Expr) {
        if let NodeKind::TypeLit(td) = &expr.0 {
            self.ctx.check_type_names_with(td, &mut self.bound);
        }
    }
}

/// Every name written as a member inside `ty`, with the span it is written at
/// and the type of the path that ends there.
fn collect_type_members(ty: &TypeDesc, out: &mut Vec<(Span, TypeDesc)>) {
    struct Walk<'a>(&'a mut Vec<(Span, TypeDesc)>);
    impl Visitor for Walk<'_> {
        fn visit_node(&mut self, expr: &Expr) {
            walk_type_expr(expr, self.0);
        }
    }
    let mut walk = Walk(out);
    ty.visit(&mut walk);
}

/// Steps into one type-level expression.
fn walk_type_expr(expr: &Expr, out: &mut Vec<(Span, TypeDesc)>) {
    match &expr.0 {
        NodeKind::TypeLit(td) => collect_type_members(td, out),
        NodeKind::Access(path) => out.extend(member_prefixes(path)),
        NodeKind::Call(callee, args) => {
            walk_type_expr(callee, out);
            args.iter().for_each(|arg| walk_type_expr(arg, out));
        }
        NodeKind::Unary(inner, _) => walk_type_expr(inner, out),
        NodeKind::Binary(l, r, _) => {
            walk_type_expr(l, out);
            walk_type_expr(r, out);
        }
        _ => (),
    }
}

/// The prefix of a member read that ends at each of its members.
fn member_prefixes(path: &Path) -> Vec<(Span, TypeDesc)> {
    let mut suffixes = vec![];
    let mut head = path;
    while let Path::Chain(base, suffix) = head {
        suffixes.push(suffix);
        head = base.as_ref();
    }
    // a bare name is not a member read, however much like one it looks
    if suffixes.is_empty() {
        return vec![];
    }
    let mut prefix = head.clone();
    let mut out = vec![];
    for suffix in suffixes {
        prefix = prefix.clone() + suffix.clone();
        if let PathSuffix::Dot(name) = suffix {
            out.push((
                name.1,
                TypeDesc::Expr(Box::new(Node(
                    NodeKind::Access(Box::new(prefix.clone())),
                    name.1,
                ))),
            ));
        }
    }
    out
}

/// What the returns of a function without a return annotation work out to.
/// position rather than one after another: a function that returns `a` on one
/// path and `a, 1` on another returns `(int,)`, not `(int, int)`.
#[derive(Debug, Clone, PartialEq)]
struct InferredReturns {
    types: Box<[Type]>,
    /// The fewest values any single `return` handed back, against the most any
    /// of them did. A gap between the two means the tail is not always filled.
    shortest: usize,
    longest: usize,
    var_arg: bool,
}

impl Default for InferredReturns {
    fn default() -> Self {
        Self {
            types: Box::default(),
            shortest: usize::MAX,
            longest: 0,
            var_arg: false,
        }
    }
}

impl InferredReturns {
    /// Folds one `return` into what has been collected so far. A position this
    /// one leaves out keeps whatever the others say, and a position the others
    /// leave out stays unconstrained.
    fn merge(&mut self, incoming: &[Type]) {
        self.longest = self.longest.max(incoming.len());
        self.shortest = self.shortest.min(incoming.len());
        self.var_arg = self.shortest < self.longest;
        let mut types = self.types.to_vec();
        types.resize(self.longest, Type::Any);
        for (slot, ty) in types.iter_mut().zip(incoming) {
            if *slot == Type::Any {
                *slot = ty.clone();
            } else if *slot != *ty {
                *slot = slot.clone() | ty.clone();
            }
        }
        self.types = types.into_boxed_slice();
    }
}

/// What a concept goal answered. `Ok`/`Deferred` carry the output types; only
/// `Err` fails the goal. A bare value is the legacy spelling: it stands for a
/// single output, and its truth is Duka's own (`false`/`nil`/`never` fail).
enum ConceptOutcome {
    Ok(Vec<Type>),
    /// `Some` is an explicit reason from `fail`; `None` is a legacy bare
    /// false/nil/never, whose diagnostic still names the call's arguments.
    Err(Option<Type>),
    Deferred(Vec<Type>),
}

fn concept_outcome(value: &TypeValue) -> ConceptOutcome {
    // A call's result is tagged with the call that produced it; the answer is
    // under the tag, not the tag itself.
    let value = value.untag();
    match &value.kind {
        TypeKind::Ext(TypeLeaf::Answer(answer)) => match &**answer {
            ConceptAnswer::Ok(payloads) => {
                ConceptOutcome::Ok(payloads.iter().map(|p| p.to_type()).collect())
            }
            ConceptAnswer::Err(reason) => ConceptOutcome::Err(Some(reason.to_type())),
            ConceptAnswer::Deferred(payloads) => {
                ConceptOutcome::Deferred(payloads.iter().map(|p| p.to_type()).collect())
            }
        },
        _ => {
            let ty = value.to_type();
            if concept_holds(&ty) {
                ConceptOutcome::Ok(vec![ty])
            } else {
                ConceptOutcome::Err(None)
            }
        }
    }
}

fn build_concept_err(node: &NodeKind, args: Option<&str>) -> DukaSemanticError {
    match node {
        NodeKind::Literal(l) => {
            DukaSemanticError::WhereNamedConceptFailed(l.to_string().into_boxed_str())
        }
        NodeKind::Call(callee, _) => {
            if let NodeKind::Access(p) = &callee.0 {
                let name = p.to_string().into_boxed_str();
                match args {
                    Some(args) if !args.is_empty() => {
                        DukaSemanticError::WhereNamedConceptFailedWithArgs(name, args.to_owned())
                    }
                    _ => DukaSemanticError::WhereNamedConceptFailed(name),
                }
            } else {
                DukaSemanticError::WhereConceptFailed
            }
        }
        _ => DukaSemanticError::WhereConceptFailed,
    }
}

// pub(crate) fn is_unit_descriptor(value: &TypeValue) -> bool {
//     match &(value.untag().to_type()).kind {
//         TypeKind::Record(_, Some(mt)) => {
//             matches!( &(*mt).kind, TypeKind::Record(fields, _) if fields.iter().any(|(k, _)| matches!(k, ConstValue::String(s) if s.as_ref() == b"__mul")))
//         }
//         _ => false,
//     }
// }

impl<'a> TypeCheckerCtx<'a> {
    fn new(
        source: Arc<SourceInfo>,
        data: &'a AnalyzerData,
        provider: Option<&'a dyn DukaSourceProvider>,
        module: Option<Box<str>>,
    ) -> Self {
        Self {
            env: CtxEnv {
                source,
                viewer: SymbolTableViewer::new(&data.1.symbols),
                objects: &data.1.objects,
                enums: &data.1.enums,
                method_owner: data
                    .1
                    .objects
                    .iter()
                    .enumerate()
                    .flat_map(|(id, o)| {
                        o.methods
                            .iter()
                            .filter(|m| m.body_span != Span::EMPTY)
                            .map(move |m| (m.body_span, (id, m.is_static)))
                    })
                    .collect(),
                aliases: &data.1.aliases,
                type_values: &data.1.type_values,
                type_fns: &data.1.type_fns,
                inline_type_fns: &data.1.inline_type_fns,
                userdata_types: &data.1.userdata_types,
                builtin_rules: &data.1.builtin_rules,
                call_cache: data.1.call_cache.clone(),
                modules: &data.1.modules,
                module,
                provider,
                strict: data.0.strict.clone(),
                effects: data.0.effects,
                features: data.0.features.clone(),
            },
            rewrites: Default::default(),
            scopes: CtxScopes::default(),
            returns: CtxReturns::default(),
            joins: CtxJoins::default(),
            seeds: CtxSeeds::default(),
            tables: CtxTables::default(),
            out: CtxOut::default(),
            mode: CtxMode::default(),
            report_span: None,
        }
    }

    #[inline]
    fn finish(
        mut self,
    ) -> (
        impl Iterator<Item = DukaSpannedError> + use<>,
        Vec<(Option<usize>, Span, Box<str>, Option<Type>)>,
        RewriteItems,
    ) {
        // one list for the reader: what the pass found is about places in the
        // file, so it is handed over in the file's order
        self.out
            .errors
            .sort_by_key(|e| (e.span.start.at_char, e.span.end.at_char));
        (
            self.out.errors.into_iter(),
            self.tables.backfills,
            self.rewrites,
        )
    }

    #[inline]
    fn rewrite(&mut self, who: &Node, with: NodeKind) {
        self.rewrites.push(who, with);
    }

    #[inline]
    fn err(&mut self, v: DukaSemanticError, span: Span) {
        self.err_related(v, span, [])
    }

    fn warn(&mut self, v: DukaSemanticError, span: Span) {
        if self.returns.collect_mode {
            return;
        }
        self.push_error(DukaSpannedError {
            level: DukaErrorLevel::Warning,
            kind: v.into(),
            span,
            related: [].into(),
            source_info: self.env.source.clone(),
        });
    }

    /// The same statement can be read more than once in one pass (once by the
    /// expression reading above, once by the arm that owns it), and an
    /// identical diagnostic twice tells the reader nothing new.
    fn push_error(&mut self, error: DukaSpannedError) {
        if !self.out.errors.contains(&error) {
            self.out.errors.push(error);
        }
    }

    /// Reports a diagnostic that is about more than the one place it points at.
    fn err_related<const N: usize>(
        &mut self,
        v: DukaSemanticError,
        span: Span,
        related: [(Box<str>, Span); N],
    ) {
        if self.returns.collect_mode {
            return;
        }
        self.push_error(DukaSpannedError {
            level: Default::default(),
            kind: v.into(),
            span,
            related: related.into(),
            source_info: self.env.source.clone(),
        });
    }

    /// Reads a function literal with the parameters it is being given.
    fn seed_lambda(&mut self, expr: &Expr, expected: &Type) {
        let NodeKind::Function(body, _) = &expr.0 else {
            return;
        };
        let TypeKind::Function(Some(sig)) = &(expected.structural_base()).kind else {
            return;
        };
        // every position that wrote nothing has an answer coming from here; if
        // none did, there is nothing to seed
        if body.named_params().all(|(_, ty)| ty.is_some()) {
            return;
        }
        let key = body_span(body);
        self.seeds
            .ctx_params
            .entry(key)
            .or_insert_with(|| sig.params.clone());
    }

    /// The parameters a call offers its arguments, when the callee already has
    /// a signature. Read before the arguments so a function literal among them
    /// is checked against it.
    fn callee_params(&mut self, path: &Path) -> Option<Box<[Type]>> {
        match &(path) {
            Path::Base((name, _)) => {
                if let Some(sig) = self.seeds.seed_sigs.get(name.as_str()) {
                    Self::as_function(sig).map(|f| f.params)
                } else {
                    let ty = self.lookup_type(&name)?;
                    Self::as_function(&ty).map(|f| f.params)
                }
            }
            Path::Chain(receiver, PathSuffix::Dot((name, _)))
            | Path::Chain(receiver, PathSuffix::Colon((name, _))) => {
                let recv = self.type_of_path(&receiver);
                if recv == Type::Unknown {
                    return None;
                }
                if let TypeKind::Object { .. } = &(recv).kind
                    && let Some(m) = self.find_method(&recv, &name)
                {
                    return Some(m.sig.params.clone());
                }
                let member = self.member_type(&recv, &name);
                Self::as_function(&member).map(|f| f.params)
            }
            _ => None,
        }
    }

    /// Joins the facts of the branches of an `if` that has just been walked.
    #[inline]
    fn apply_if_join(&mut self) {
        if let Some(join) = self.joins.if_joins.pop() {
            self.apply_join(join);
        }
    }
    #[inline]
    fn apply_match_join(&mut self) {
        if let Some(join) = self.joins.match_joins.pop() {
            self.apply_join(join);
        }
    }

    fn apply_join(&mut self, join: IfJoin) {
        if self.returns.collect_mode {
            return;
        }
        if join.branches.is_empty() {
            return;
        }
        // every name any branch narrowed
        let mut names: Vec<Box<str>> = vec![];
        for snap in join.branches.iter().chain(join.else_branch.iter()) {
            for frame in snap {
                for name in frame.keys() {
                    if !names.iter().any(|n| n == name) {
                        names.push(name.clone());
                    }
                }
            }
        }
        for name in names {
            if self.declared_type(&name).is_none() {
                continue;
            }
            let mut parts = Vec::with_capacity(join.branches.len() + 1);
            for snap in &join.branches {
                parts.push(self.snapshot_fact(snap, &join.entry, &name));
            }
            match &join.else_branch {
                Some(snap) => parts.push(self.snapshot_fact(snap, &join.entry, &name)),
                None => parts.push(self.snapshot_fact(&join.entry, &join.entry, &name)),
            }
            // A branch can leave a name as a refinement of what another branch
            // left it as: `if x ~= 1` gives `∉{1}` in the then branch and the
            // undecorated type in the else. Their join is the wider one, not a
            // union of a type and its own subtype -- keeping both would leak a
            // bogus `p | p-refined` into every later use of the name.
            let parts = collapse_subsumed(parts, |a, b| self.accepts(a, b));
            let joined = Type::from_union_kept(parts);
            if joined == Type::Never {
                continue;
            }
            let declared = self.declared_type(&name).unwrap_or(Type::Any);
            if self.accepts(&declared, &joined) {
                self.establish(&name, joined);
            }
        }
    }

    /// What one branch left a name as: its own fact, else the fact it had on
    /// the way in, else its declaration.
    fn snapshot_fact(
        &self,
        snapshot: &[HashMap<Box<str>, Type>],
        entry: &[HashMap<Box<str>, Type>],
        name: &str,
    ) -> Type {
        snapshot
            .iter()
            .rev()
            .find_map(|frame| frame.get(name).cloned())
            .or_else(|| {
                entry
                    .iter()
                    .rev()
                    .find_map(|frame| frame.get(name).cloned())
            })
            .or_else(|| self.declared_type(name))
            .unwrap_or(Type::Any)
    }

    /// Whether this expression is a bare read of a name whose only type is the
    /// `unknown` its own declaration already complained about. Such a read
    /// says the same thing twice, so the complaint is dropped.
    fn from_implicit_unknown(&self, expr: Option<&Expr>) -> bool {
        let Some(expr) = expr else {
            return false;
        };
        let NodeKind::Access(path) = &expr.0 else {
            return false;
        };
        matches!(&**path, Path::Base((name, _)) if self.tables.implicit_unknown.contains(name.as_str()))
    }

    /// A type with no nilability modifier takes the default from the analyzer's
    /// strictness: strict means non-nil, relaxed means nilable.
    fn with_default_nilability(&self, ty: &Type) -> Type {
        if self.env.strict.nonnilable
            || !matches!(ty.modifiers.nilability, None)
            || matches!(ty.kind, TypeKind::Nil | TypeKind::Any | TypeKind::Never)
        {
            return ty.clone();
        }
        let mut out = ty.clone();
        out.modifiers.nilability = Some(Nilability::Nilable);
        out
    }

    fn accepts(&self, expected: &Type, actual: &Type) -> bool {
        // The config default applies to what a declaration asks for. A value's
        // own type is what it was read as and must keep its flow narrowing.
        let expected = self.with_default_nilability(expected);
        objects::accepts(
            &expected,
            actual,
            self.env.objects,
            self.env.strict.fn_types,
        )
    }

    fn accepts_value(&self, expected: &Type, actual: &Type, cv: Option<&ConstValue>) -> bool {
        let expected = self.with_default_nilability(expected);
        objects::accepts_value(
            &expected,
            actual,
            cv,
            self.env.objects,
            self.env.strict.fn_types,
        )
    }

    fn lookup_type(&self, name: &str) -> Option<Type> {
        let declared: Type = self.declared_type(name)?;
        // a fact that contradicts the declaration is not a narrowing
        self.fact(name)
            .filter(|t| self.accepts(&declared, t))
            .or(Some(declared))
    }

    fn is_const_symbol(&self, name: &str) -> Option<bool> {
        self.env.viewer.lookup_anywhere(name).map(Symbol::is_const)
    }

    fn declared_type(&self, name: &str) -> Option<Type> {
        for frame in self.scopes.types.iter().rev() {
            if let Some(t) = frame.get(name) {
                return Some(t.clone());
            }
        }

        // a class is a type as well as a value: `local a: A` names the class
        if let Some(ty) = class_named(self, name) {
            return Some(ty);
        }

        let symbol = self.env.viewer.lookup_anywhere(name)?;
        match &symbol.symbol_type {
            SymbolType::Constant(cv) => Some(cv.type_of().readonly(Immutability::Deep)),
            SymbolType::TypeAlias(id) => alias_type(&self.env.aliases.get(*id)?.1),
            _ => symbol.ty.as_deref().cloned(),
        }
    }

    /// The narrowest type the flow has established for `name`, if any.
    fn fact(&self, name: &str) -> Option<Type> {
        self.scopes
            .facts
            .iter()
            .rev()
            .find_map(|frame| frame.get(name).cloned())
    }

    fn establish(&mut self, name: &str, narrowed: Type) {
        if let Some(frame) = self.scopes.facts.last_mut() {
            frame.insert(name.into(), narrowed);
        }
    }

    /// Drops what the flow knows about a name, which is what writing to it does.
    fn forget(&mut self, name: &str) {
        for frame in self.scopes.facts.iter_mut() {
            frame.remove(name);
        }
    }

    fn declare(&mut self, name: &str, span: Span, ty: Type) {
        self.declare_with_display(name, span, ty.clone(), ty);
    }

    /// How a type is written back to a reader.
    ///
    /// A type that a name stands for is shown by that name: an alias is how the
    /// language says the shape, and spelling it out everywhere hides it.
    fn display_type(&self, ty: &Type) -> String {
        match self.alias_name(ty) {
            Some(name) => name.to_owned(),
            None => ty.to_string(),
        }
    }

    /// The alias a type is the expansion of, if one is worth showing.
    ///
    /// Only a union is read back this way. A one-word alias adds nothing to the
    /// type it names, and picking one for `int` would hide the type instead of
    /// naming it.
    fn alias_name(&self, ty: &Type) -> Option<&str> {
        if !matches!( &(ty).kind, TypeKind::Union(parts) if parts.len() > 1) {
            return None;
        }
        self.env.aliases.iter().rev().find_map(|(name, desc)| {
            (alias_type(desc).as_ref() == Some(ty)).then_some(name.as_ref())
        })
    }

    /// Names the variables of a generic `for` from what it iterates.
    ///
    /// The body's frame is already on top when this is called, so the names land
    /// where the body reads them. A loop over an iterator has no answer here and
    /// stays as the scope analyzer left it.
    fn declare_for_vars(&mut self, paths: &[Path], exprs: &[Expr]) {
        let Some(iter) = exprs.first() else {
            return;
        };
        let ty = match self.tables.expr_types.get(&iter.1).cloned() {
            Some(ty) => ty,
            None => {
                let saved = std::mem::take(&mut self.out.errors);
                let ty = self.infer_expr(iter);
                self.out.errors = saved;
                ty
            }
        };
        let Some(tys) = for_var_types(&ty, paths.len()) else {
            return;
        };
        for (path, ty) in paths.iter().zip(tys) {
            if let Path::Base((name, span)) = path {
                self.declare_with_display(name, *span, ty.clone(), ty);
            }
        }
    }

    /// Declares a name with one type for the checker and another for a reader.
    fn declare_with_display(&mut self, name: &str, span: Span, ty: Type, display: Type) {
        let st = (!self.returns.collect_mode).then(|| display.to_string().into_boxed_str());

        for frame in self.scopes.facts.iter_mut() {
            frame.remove(name);
        }

        self.scopes
            .types
            .last_mut()
            .expect("there must be a type frame")
            .insert(name.into(), ty.clone());

        if let Some(st) = st {
            let id = self.env.viewer.table().symbol_at_span(span).map(|s| s.id);
            self.tables.backfills.push((id, span, st, Some(ty)));
        }
    }

    /// Declares a name whose type was read from what was put in it.
    fn declare_inferred(&mut self, name: &str, span: Span, ty: Type, nil_is_any: bool) {
        let nil_is_any = nil_is_any && !self.env.strict.nonnilable;
        let value = if nil_is_any && ty == Type::Nil {
            Type::Any
        } else {
            ty.clone()
        };

        let declared = if value == Type::Nil {
            Type::Any
        } else {
            value.clone()
        };

        let declared = if self.env.strict.nonnilable {
            declared
        } else {
            declared.nilable()
        };

        self.declare_with_display(name, span, declared, value.clone());

        if !self.env.strict.nonnilable || value == Type::Nil {
            self.establish(name, value);
        }
    }

    /// Declares each name a destructuring binds, with the type that value has at
    /// that place in the pattern.
    fn declare_destructured(&mut self, pattern: &Destructuring, value: &Type) {
        if let Destructuring::Variant(path, _, terms) = pattern
            && let TypeKind::Enum {
                id, args, module, ..
            } = &(value).kind
            && let Some(want) = path_last_name(path)
        {
            let en = match module {
                Some(m) => self
                    .env
                    .modules
                    .get(m.as_ref())
                    .and_then(|m| m.analysis.enums.get(*id)),
                None => self.env.enums.get(*id),
            };
            if let Some(en) = en
                && let Some(info) = en.variants.iter().find(|x| x.name == want)
            {
                let names: Vec<&str> = en.type_params.iter().map(|p| p.name.as_ref()).collect();
                for (idx, term) in terms.iter().enumerate() {
                    if let DestructingTerm::Bind(name, _, _) = term
                        && let Some(param) = info.params.as_ref().and_then(|ps| ps.get(idx))
                    {
                        let ty = self.resolve_type_quiet(param);
                        let subst: HashMap<Box<str>, Type> = names
                            .iter()
                            .zip(args.iter())
                            .map(|(name, arg)| ((*name).into(), arg.clone()))
                            .collect();
                        let ty = substitute_params(&ty, &subst);
                        self.declare_inferred(&name.0, name.1, ty, true);
                    }
                }
                return;
            }
        }
        for bind in destructuring::bind(pattern, value) {
            if let destructuring::Bind::Named(name, found) = bind {
                match found {
                    Some(ty) => self.declare_inferred(&name.0, name.1, ty, true),
                    None if self.env.strict.implicit_any => {
                        // the pattern read a member the value does not name,
                        // so nothing was found to read a type off: `unknown`
                        // plus an error, never a quiet `any`
                        self.err(
                            DukaSemanticError::ImplicitAnyValue(name.0.clone().into()),
                            name.1,
                        );
                        self.tables.implicit_unknown.insert(name.0.clone().into());
                        self.declare(&name.0, name.1, Type::Unknown);
                    }
                    None => self.declare_inferred(&name.0, name.1, Type::Any, true),
                }
            }
        }
    }
    /// Declare parameters' type in function body
    fn declare_params(&mut self, body: &FuncBody) {
        // A parameter's annotation may name a type parameter of the function
        // itself, and that name means `Type::Param` rather than a lookup that
        // happens to fail. Without this the annotation of `x: T` in
        // `function f<T>(x: T)` resolved to nothing and quietly became `any`.
        let names: Vec<&str> = body
            .1
            .iter()
            .map(|TypeParam((n, _), ..)| n.as_str())
            .collect();
        let key = body_span(body);
        let mut named = 0usize;
        for param in body.0.iter() {
            match param {
                Param::Named((name, span), ty, _) => {
                    if let Some(ty) = ty {
                        named += 1;
                        let ty = normalize_generic_names(ty, &names);
                        self.check_type_names(&ty);
                        // An object's members are carried as the parameters of
                        // its body, and `Self` there names the object itself;
                        // the owner is not always known to this pass yet.
                        let ty = self.resolve_type_quiet(&ty);
                        self.declare(name, *span, ty)
                    } else {
                        // a literal the caller hands a signature to is read with
                        // the parameters that signature supplies
                        let seeded = self
                            .seeds
                            .ctx_params
                            .get(&key)
                            .and_then(|p| p.get(named))
                            .cloned()
                            .filter(|t| *t != Type::Unknown);
                        named += 1;
                        match seeded {
                            Some(ty) => self.declare(name, *span, ty),
                            None if self.env.strict.implicit_any => {
                                // the missing annotation is reported where the
                                // signature is built; the body still needs the
                                // name, and it reads as something that gives
                                // nothing back
                                self.tables.implicit_unknown.insert(name.clone().into());
                                self.declare(name, *span, Type::Unknown)
                            }
                            None => self.declare_inferred(name, *span, Type::Any, true),
                        }
                    }
                }
                Param::Destructure(pattern, ty, _) => {
                    // Normally lowered before the checker runs; when a pipeline
                    // hands one over directly, bind what the pattern names.
                    let value = ty
                        .as_ref()
                        .map(|ty| self.resolve_type_quiet(ty))
                        .unwrap_or(Type::Any);
                    for bind in destructuring::bind(pattern, &value) {
                        if let Bind::Named(name, bound) = bind {
                            self.declare(&name.0, name.1, bound.unwrap_or(value.clone()));
                        }
                    }
                }
                Param::Var(..) | Param::Pack(..) => {
                    // `VarArg` is `...`, a pack lives at the evaluation layer
                }
            }
        }
    }

    fn resolve_type(&mut self, ty: &TypeDesc) -> Type {
        self.resolve_type_and_constraints(ty).0
    }

    /// What `Self` means here: the innermost enclosing object, or the table
    /// placeholder while a table body is being read.
    fn current_self(&self) -> Option<Type> {
        self.scopes.self_ctx_stack.last().cloned().flatten()
    }

    /// Reads a type with `Self` standing for a type this call names, rather than
    /// for whatever the body around it encloses.
    fn resolve_type_in(&mut self, ty: &TypeDesc, self_ty: Option<Type>) -> Type {
        self.scopes.self_ctx_stack.push(self_ty);
        let r = self.resolve_type(ty);
        self.scopes.self_ctx_stack.pop();
        r
    }

    /// A type, and what evaluating it guaranteed.
    ///
    /// The guarantees come out because a type function contributes them on the
    /// way to its answer, and a caller that only wants the answer has no reason
    /// to throw them away -- `ensure` is exactly such a caller.
    fn resolve_type_and_constraints(&mut self, ty: &TypeDesc) -> (Type, Vec<Constraint>) {
        let contributed = Rc::new(RefCell::new(Vec::new()));
        let out = self.resolve_type_with(ty, contributed.clone(), true);
        (out, std::mem::take(&mut *contributed.borrow_mut()))
    }

    /// A type read for a generic declaration. Structural errors such as cycles
    /// are still reported; only a `Self` whose owner is not yet known is left
    /// to the enclosing pass, the same as any pre-pass annotation.
    fn resolve_type_quiet(&mut self, ty: &TypeDesc) -> Type {
        let contributed = Rc::new(RefCell::new(Vec::new()));
        self.resolve_type_with(ty, contributed, false)
    }

    /// The evaluator's answer before it is collapsed into a `Type`. Concept
    /// goals need this: their `Ok`/`Err`/`Deferred` result is an evaluator
    /// intermediate, not a value-level type.
    fn resolve_type_value(&mut self, ty: &TypeDesc) -> TypeValue {
        self.resolve_type_value_with_constraints(ty).0
    }

    fn resolve_type_value_with_constraints(
        &mut self,
        ty: &TypeDesc,
    ) -> (TypeValue, Vec<Constraint>) {
        self.record_type_members(ty);
        match ty {
            TypeDesc::Pure(t) => (tv!(t.clone()), vec![]),
            other => {
                let contributed = Rc::new(RefCell::new(Vec::new()));
                let init = EvalCtxInit {
                    source: self.env.source.clone(),
                    contributed: contributed.clone(),
                    viewer: self.env.viewer.clone(),
                    type_fns: self.env.type_fns,
                    inline_type_fns: self.env.inline_type_fns,
                    objects: self.env.objects,
                    enums: self.env.enums,
                    userdata_types: self.env.userdata_types,
                    aliases: self.env.aliases,
                    type_values: self.env.type_values,
                    results: self.env.call_cache.clone(),
                    modules: Some(self.env.modules),
                    provider: self.env.provider,
                    report_errors: false,
                    module: self.env.module.clone(),
                };
                let (value, guarantees, errs) = {
                    let self_ty = self.current_self().map(tv);
                    let report_span = self.report_span;
                    let mut hook = |t: &TypeDesc| match t {
                        TypeDesc::TypeOf(expr, _) => Some(tv!(self.infer_expr(expr))),
                        TypeDesc::Named(name, _) => {
                            if self
                                .env
                                .viewer
                                .lookup_type(name)
                                .is_some_and(|s| s.symbol_type.is_enum())
                            {
                                None
                            } else {
                                self.lookup_type(name).map(tv)
                            }
                        }
                        _ => None,
                    };
                    let mut ev = EvalCtx::new(init)
                        .with_hook(Some(&mut hook))
                        .with_self_ty(self_ty);
                    if let Some(span) = report_span {
                        ev = ev.with_report_span(span);
                    }
                    let value = ev.eval_type(other);
                    let provided = std::mem::take(&mut ev.provided);
                    ev.contributed.borrow_mut().extend(provided);
                    let guarantees = contributed.borrow().clone();
                    (value, guarantees, std::mem::take(&mut ev.errors))
                };
                self.out.errors.extend(errs);
                (value, guarantees)
            }
        }
    }

    fn resolve_type_with(
        &mut self,
        ty: &TypeDesc,
        contributed: Rc<RefCell<Vec<Constraint>>>,
        report_errors: bool,
    ) -> Type {
        // every annotation reaches here, whatever else reads it, so this is the
        // one place where a member written inside a type is known to have been
        // resolved rather than parsed
        self.record_type_members(ty);
        match ty {
            TypeDesc::Pure(t) => t.clone(),
            other => {
                let (r, errs) = {
                    let init = EvalCtxInit {
                        source: self.env.source.clone(),
                        contributed,
                        viewer: self.env.viewer.clone(),
                        type_fns: self.env.type_fns,
                        inline_type_fns: self.env.inline_type_fns,
                        objects: self.env.objects,
                        enums: self.env.enums,
                        userdata_types: self.env.userdata_types,
                        aliases: self.env.aliases,
                        type_values: self.env.type_values,
                        results: self.env.call_cache.clone(),
                        modules: Some(self.env.modules),
                        provider: self.env.provider,
                        report_errors,
                        module: self.env.module.clone(),
                    };
                    let self_ty = self.current_self().map(tv);
                    let report_span = self.report_span;
                    let mut hook = |t: &TypeDesc| match t {
                        TypeDesc::TypeOf(expr, _) => Some(tv!(self.infer_expr(expr))),
                        TypeDesc::Named(name, _) => {
                            if self
                                .env
                                .viewer
                                .lookup_type(name)
                                .is_some_and(|s| s.symbol_type.is_enum())
                            {
                                None
                            } else {
                                self.lookup_type(name).map(tv)
                            }
                        }
                        _ => None,
                    };
                    let mut ev = EvalCtx::new(init)
                        .with_hook(Some(&mut hook))
                        .with_self_ty(self_ty);
                    if let Some(span) = report_span {
                        ev = ev.with_report_span(span);
                    }
                    let value = ev.eval_type(other);
                    let provided = std::mem::take(&mut ev.provided);
                    ev.contributed.borrow_mut().extend(provided);
                    let r = ev.to_type(&value);
                    (r, std::mem::take(&mut ev.errors))
                };
                self.out.errors.extend(errs);
                r
            }
        }
    }

    fn record_type_members(&mut self, ty: &TypeDesc) {
        if !self.mode.recording_members {
            return;
        }
        let mut found = vec![];
        collect_type_members(ty, &mut found);
        // Resolving a member resolves a type, which comes back here. Without the
        // flag that is the same walk over the same nodes again, and the member
        // being resolved right now is not recorded until it returns -- so it
        // would resolve itself forever.
        self.mode.recording_members = false;
        for (span, member) in found {
            if self.tables.type_at_span.contains_key(&span) {
                continue;
            }
            let resolved = self.resolve_type(&member);
            self.tables.type_at_span.insert(span, Arc::new(resolved));
        }
        self.mode.recording_members = true;
    }

    fn err_opt_related(
        &mut self,
        v: DukaSemanticError,
        span: Span,
        related: Option<(Box<str>, Span)>,
    ) {
        if self.returns.collect_mode {
            return;
        }
        self.push_error(DukaSpannedError {
            level: Default::default(),
            kind: v.into(),
            span,
            related: related.into_iter().collect(),
            source_info: self.env.source.clone(),
        });
    }

    /// Reports a type name that resolves to nothing.
    ///
    /// A name like this used to answer `any`, which is worse than useless: every
    /// bound and every obligation then passes, and the mistake only surfaces
    /// much later as a mismatch against something unrelated.
    ///
    /// Asked of every written annotation, a `local`'s included: a typo does not
    /// become correct because the name is on a local. The evaluator cannot make
    /// the call itself, because it is also reached from speculative places with
    /// partial environments, where a name it cannot see is a parameter that has
    /// not been bound yet rather than a mistake.
    fn check_type_names(&mut self, td: &TypeDesc) {
        self.check_type_names_with(td, &mut Vec::new());
    }

    /// `bound` is what a `type fn(x)` lambda has named so far: a name it binds
    /// is not a type name, so `type fn(x) x?` is not a mistake.
    fn check_type_names_with(&mut self, td: &TypeDesc, bound: &mut Vec<Box<str>>) {
        match td {
            TypeDesc::Pure(_) => {}
            // `Self` is resolved against the enclosing object or table, which
            // is not a name this pass could look up. The evaluator says so when
            // there is no enclosing type.
            TypeDesc::SelfType(_) | TypeDesc::Pattern(_, _) => {}
            TypeDesc::Named(name, span) => {
                self.check_type_name(name, *span, bound);
            }
            TypeDesc::Qualified(_, _, args, _) => {
                for arg in args.iter() {
                    self.check_type_names_with(arg, bound);
                }
            }
            TypeDesc::Splice(inner, _) => {
                self.check_type_names_with(inner, bound);
            }
            TypeDesc::Generic(name, args, span) => {
                self.check_type_name(name, *span, bound);
                for arg in args.iter() {
                    self.check_type_names_with(arg, bound);
                }
            }
            TypeDesc::Array(inner) => {
                if let Some(inner) = inner {
                    self.check_type_names_with(inner, bound);
                }
            }
            TypeDesc::Table(key, value) => {
                if let Some(key) = key {
                    self.check_type_names_with(key, bound);
                }
                if let Some(value) = value {
                    self.check_type_names_with(value, bound);
                }
            }
            TypeDesc::Union(parts) | TypeDesc::TypeTuple(parts, _) => {
                for part in parts.iter() {
                    self.check_type_names_with(part, bound);
                }
            }
            TypeDesc::NonNil(inner) | TypeDesc::Nilable(inner) | TypeDesc::Rec(inner) => {
                self.check_type_names_with(inner, bound);
            }
            TypeDesc::TypeTable(fields) => {
                for field in fields.iter() {
                    self.check_type_names_with(&field.ty, bound);
                }
            }
            TypeDesc::Function(Some(f)) => {
                for param in f.params.iter() {
                    self.check_type_names_with(param, bound);
                }
                for ret in f.returns.iter() {
                    self.check_type_names_with(ret, bound);
                }
            }
            TypeDesc::Function(None) => {}
            TypeDesc::AnyTypeKind(_) | TypeDesc::ConstLitKind(None, _) => {}
            TypeDesc::ShapeTypeKind(_, args, _) => {
                for arg in args.iter() {
                    self.check_type_names_with(arg, bound);
                }
            }
            TypeDesc::ConstLitKind(Some(inner), _) => self.check_type_names_with(inner, bound),
            TypeDesc::FnLit(params, body) => {
                let outer = bound.len();
                for param in params.iter() {
                    match param {
                        TypeFnParam::Typed((name, _), ty, _) => {
                            self.check_type_names_with(ty, bound);
                            bound.push(name.clone().into_boxed_str());
                        }
                        TypeFnParam::Name((name, _), _) | TypeFnParam::Var(_, Some((name, _))) => {
                            bound.push(name.clone().into_boxed_str())
                        }
                        TypeFnParam::Kinded(..) | TypeFnParam::Var(_, None) => {}
                    }
                }
                if let Some(ret) = &body.2 {
                    for ty in ret.tys.iter() {
                        self.check_type_names_with(ty, bound);
                    }
                }
                bound.truncate(outer);
            }
            TypeDesc::Expr(expr) | TypeDesc::TypeOf(expr, _) => {
                let mut walk = TypeNameWalk {
                    ctx: self,
                    bound: std::mem::take(bound),
                };
                expr.visit(&mut walk);
                *bound = walk.bound;
            }
        }
    }

    fn check_type_name(&mut self, name: &str, span: Span, bound: &[Box<str>]) {
        if bound.iter().any(|b| b.as_ref() == name) || self.is_known_type_name(name) {
            return;
        }
        let key: Box<str> = name.into();
        if self
            .out
            .reported_unknown_types
            .contains(&(key.clone(), span))
        {
            return;
        }
        self.out.reported_unknown_types.push((key.clone(), span));
        self.err(DukaSemanticError::UnknownType(key), span);
    }

    fn is_known_type_name(&self, name: &str) -> bool {
        if self.lookup_type(name).is_some() {
            return true;
        }
        if self.env.type_fns.iter().any(|f| &*f.name == name)
            || self.env.inline_type_fns.iter().any(|f| &*f.name == name)
            || self.env.userdata_types.contains_key(name)
        {
            return true;
        }
        self.env.viewer.lookup_anywhere(name).is_some_and(|sym| {
            matches!(
                sym.symbol_type,
                SymbolType::TypeFunction(_)
                    | SymbolType::TypeBuiltin
                    | SymbolType::TypeAlias(_)
                    | SymbolType::ObjectClass(_)
            )
        })
    }

    fn run_where(&mut self, clauses: &[WhereClause], params: &[Box<str>]) {
        // A name whose value is not known yet -- a type parameter, or an output
        // a `match` bound to a placeholder -- makes any later clause that reads
        // it undecidable. Reading it anyway would fail the declaration for a
        // call's reasons, so the clause is deferred until the call.
        let mut undecided: Vec<Box<str>> = params.to_vec();
        for clause in clauses {
            match clause {
                WhereClause::Bound((_, _), bound, _) => {
                    self.check_type_names(bound);
                    self.resolve_type(&normalize_generic_names(
                        bound,
                        &undecided.iter().map(|n| n.as_ref()).collect::<Vec<&str>>(),
                    ));
                }
                WhereClause::Require(cond, span) => {
                    if !self.concept_truth(cond, *span, &undecided) {
                        self.err(build_concept_err(&cond.0, None), *span);
                    }
                }
                WhereClause::Match(names, cond, span) => {
                    if type_expr_names_type_param(cond, &undecided) {
                        // The concept cannot be decided while its arguments are
                        // still type parameters. Keep the names as placeholders
                        // so the body can be read; the call re-evaluates this
                        // clause with the solved arguments. A later clause that
                        // reads one of them is deferred the same way.
                        for name in destructuring::names(names) {
                            self.declare(&name.0, name.1, Type::Any);
                            undecided.push(name.0.clone().into_boxed_str());
                        }
                        continue;
                    }
                    let value = self.resolve_type_value(&TypeDesc::Expr(cond.clone()));
                    let ty = match concept_outcome(&value) {
                        ConceptOutcome::Ok(payloads) | ConceptOutcome::Deferred(payloads) => {
                            match payloads.len() {
                                0 => Type::Nil,
                                1 => payloads.into_iter().next().unwrap_or(Type::Nil),
                                _ => Type::TypeTuple(payloads, None),
                            }
                        }
                        ConceptOutcome::Err(_) => {
                            self.err(build_concept_err(&cond.0, None), *span);
                            continue;
                        }
                    };
                    for bind in destructuring::bind(names, &ty) {
                        if let destructuring::Bind::Named(name, found) = bind {
                            self.declare(&name.0, name.1, found.unwrap_or_else(|| ty.clone()));
                        }
                    }
                }
                WhereClause::Bind(names, value, _) => {
                    self.check_type_names(value);

                    let ty_par_names = params.iter().map(|n| n.as_ref()).collect::<Vec<&str>>();
                    let ty =
                        self.resolve_type_quiet(&normalize_generic_names(value, &ty_par_names));

                    for bind in destructuring::bind(names, &ty) {
                        if let destructuring::Bind::Named(name, found) = bind {
                            self.declare(&name.0, name.1, found.unwrap_or(ty.clone()));
                        }
                    }

                    if let Some(first) = destructuring::names(names).first() {
                        debug_assert!(
                            self.lookup_type(&first.0).is_some(),
                            "a where binding must be in scope once its clause has run"
                        );
                    }
                }
            }
        }
    }

    /// What `is.<T>(x)` has to become
    fn is_rewrite(&mut self, at: &Node, path: &Path, args: &[Expr]) -> Option<NodeKind> {
        // A bare `is(x)` names no type to test, so there is nothing it could
        // answer other than yes.
        if let Path::Base((name, _)) = path
            && name == cpar::IS
        {
            self.infer_expr_list(args);
            return Some(NodeKind::Literal(ConstValue::Bool(true)));
        }
        let Path::Chain(base, PathSuffix::TypeArgs(targs, sp)) = path else {
            return None;
        };
        let Path::Base((name, _)) = base.as_ref() else {
            return None;
        };
        if name != cpar::IS {
            return None;
        }
        if targs.len() != 1 {
            self.err(
                DukaSemanticError::InvalidUsage(
                    cpar::IS.into(),
                    format!("expected one type argument but got {}", targs.len()),
                ),
                *sp,
            );
            return Some(NodeKind::Literal(ConstValue::Bool(true)));
        }
        let Some((targ, target)) = is_parts(path, args) else {
            self.err(
                DukaSemanticError::InvalidUsage(
                    cpar::IS.into(),
                    format!("expected one argument but got {}", args.len()),
                ),
                *sp,
            );
            return Some(NodeKind::Literal(ConstValue::Bool(true)));
        };
        let want = self.resolve_type(targ);
        let have = self.infer_expr(target);
        self.narrow_is(target, &want);
        Some(match self.is_test(&have, &want, target) {
            IsTest::Known(answer) => {
                // The answer is known, but the target is still an expression:
                // a call in it runs whether or not its result matters.
                if is_stable(target) {
                    NodeKind::Literal(ConstValue::Bool(answer))
                } else {
                    let span = at.1;
                    let temp = (format!("{}{}", csugar::IS_CHECK, span.start.at_char), span);
                    NodeKind::Do(
                        Box::new(Block(
                            [
                                define_once(temp, target.clone(), span),
                                break_with(NodeKind::Literal(ConstValue::Bool(answer)), span),
                            ]
                            .into(),
                        )),
                        false,
                        None,
                    )
                }
            }
            IsTest::Check(test) => test.0,
            IsTest::Opaque(what) => {
                self.err(
                    DukaSemanticError::TypeFnError(
                        cpar::IS.into(),
                        format!("`{what}` has no runtime representation to test").into(),
                    ),
                    target.1,
                );
                NodeKind::Literal(ConstValue::Bool(true))
            }
        })
    }

    /// `reify<T>()` in value context: a type that names one value becomes
    /// that value, and any other type becomes a function that tests for it.
    ///
    /// A literal is the value it spells. A pattern or a shape names a set, and
    /// the runtime check `is` already knows how to build is exactly what such
    /// a set means, so the call is a validator around it rather than the
    /// builtin's `nil`.
    fn reify_rewrite(&mut self, at: &Node, path: &Path, args: &[Expr]) -> Option<NodeKind> {
        if !args.is_empty() {
            return None;
        }
        let (targ, sp) = reify_parts(path)?;
        let ty = self.resolve_type(targ);
        Some(match &(ty).kind {
            TypeKind::Literal(cv) => NodeKind::Literal(cv.clone()),
            TypeKind::Nil => NodeKind::Literal(ConstValue::Nil),
            _ => {
                let span = at.1;
                let param = ("x".to_owned(), span);
                let read = Node(NodeKind::Access(Box::new(Path::Base(param.clone()))), span);
                let mut checks = vec![];
                let check = match is_test_expr(&ty, &read, &mut checks) {
                    Ok(()) if checks.is_empty() => literal(ConstValue::Bool(true), span),
                    Ok(()) => and_checks(checks),
                    Err(WitnessGap::Impossible) => literal(ConstValue::Bool(false), span),
                    Err(WitnessGap::Opaque(what)) => {
                        self.err(
                            DukaSemanticError::TypeFnError(
                                cpar::REIFY.into(),
                                format!("`{what}` has no runtime representation").into(),
                            ),
                            sp,
                        );
                        return Some(NodeKind::Literal(ConstValue::Nil));
                    }
                };
                validator(param, check, span)
            }
        })
    }

    /// The runtime test for `want`, given what the target already is.
    ///
    /// The static half comes first: a target that is already a `want` needs no
    /// test, and one that shares nothing with it can never be one. Only the
    /// remaining overlap is handed to the runtime.
    fn is_test(&self, have: &Type, want: &Type, target: &Expr) -> IsTest {
        // A standalone pattern names no base of its own -- `is.<where(> 3)>(x)`
        // constrains whatever x is. Reading it against the value's type is what
        // lets a quantified pattern pick the right iterator and a text one
        // check the kind as well.
        let want = &attach_patterns(want, have);
        if !mentions_unresolved(have) && self.accepts(want, have) {
            return IsTest::Known(true);
        }
        let common = self.overlap(have, want);
        if common.kind == TypeKind::Never {
            return IsTest::Known(false);
        }
        let mut checks = vec![];
        let read = if is_stable(target) {
            target.clone()
        } else {
            // A test reads the value more than once -- once per field of a
            // record -- so an expression with effects is read into a name.
            let span = target.1;
            let temp = (format!("{}{}", csugar::IS_CHECK, span.start.at_char), span);
            let read = Node(NodeKind::Access(Box::new(Path::Base(temp.clone()))), span);
            let check = match is_test_expr(want, &read, &mut checks) {
                Ok(()) => {
                    if checks.is_empty() {
                        NodeKind::Literal(ConstValue::Bool(true))
                    } else {
                        and_all(checks)
                    }
                }
                Err(gap) => return self.gap_test(gap),
            };
            return IsTest::Check(Node(
                NodeKind::Do(
                    Box::new(Block(
                        [
                            define_once(temp, target.clone(), span),
                            break_with(check, span),
                        ]
                        .into(),
                    )),
                    false,
                    None,
                ),
                span,
            ));
        };
        match is_test_expr(want, &read, &mut checks) {
            Ok(()) if checks.is_empty() => IsTest::Known(true),
            Ok(()) => IsTest::Check(Node(and_all(checks), target.1)),
            Err(gap) => self.gap_test(gap),
        }
    }

    fn gap_test(&self, gap: WitnessGap) -> IsTest {
        match gap {
            WitnessGap::Impossible => IsTest::Known(false),
            WitnessGap::Opaque(what) => IsTest::Opaque(what),
        }
    }

    /// What two types have in common, as far as the checker can say.
    ///
    /// It is a narrowing answer rather than a lattice meet: `any` is whatever
    /// stands beside it, a union is distributed, and two shapes that cannot be
    /// told apart statically keep the narrower one.
    fn overlap(&self, a: &Type, b: &Type) -> Type {
        if a == b {
            return a.clone();
        }
        if self.accepts(a, b) {
            return b.clone();
        }
        if self.accepts(b, a) {
            return a.clone();
        }
        overlap_types(a, b)
    }

    /// The hidden parameter a reified type is carried in, when `ty` names one
    /// of the reified parameters in scope.
    fn reified_name(&self, ty: &TypeDesc) -> Option<Box<str>> {
        let name = match ty {
            TypeDesc::Named(name, _) => name,
            TypeDesc::Pure(DukaType {
                kind: TypeKind::Param(name),
                ..
            }) => name,
            _ => return None,
        };
        self.tables
            .reified_frames
            .iter()
            .rev()
            .any(|frame| frame.iter().any(|n| n == name))
            .then(|| format!("{REIFIED_PARAM_PREFIX}{name}").into_boxed_str())
    }

    /// Records the dictionaries a call has to append: one per reified parameter
    /// of the callee, solved by this call.
    ///
    /// The signature says which parameters are reified, so this works for a
    /// method or for a call written before the declaration as well as for a
    /// plain function. `supplied` is how many arguments the call wrote: the
    /// slots of omitted defaults have to be filled before the dictionaries,
    /// because they are appended and a default reads a missing argument as nil.
    fn record_reified_call(
        &mut self,
        span: Span,
        supplied: usize,
        spread: bool,
        ft: &FunctionType,
        solution: &solver::Solution,
    ) {
        let reified: Vec<&TypeVar> = ft
            .type_vars
            .iter()
            .filter(|v| v.behavior == TypeVarBehavior::Reified)
            .collect();
        if reified.is_empty() {
            return;
        }
        if spread {
            // The dictionaries go after the arguments, and a spread is
            // multi-valued only as the last one.
            self.err(
                DukaSemanticError::InvalidUsage(
                    cpar::REIFIED.into(),
                    "a call carrying a reified type cannot spread its last argument".to_owned(),
                ),
                span,
            );
            return;
        }
        let types: Vec<Type> = reified
            .iter()
            .map(|v| {
                solution
                    .bindings
                    .get(v.name.as_ref())
                    .cloned()
                    .unwrap_or(Type::Any)
            })
            .collect();
        let pad = ft.params.len().saturating_sub(supplied);
        self.tables.reified_calls.push((span, pad, types.into()));
    }

    /// The fact `is.<T>(x)` contributes to the branch it guards: `x` is the
    /// part of what it was that is a `T`.
    fn narrow_is(&mut self, target: &Expr, want: &Type) {
        let NodeKind::Access(path) = &target.0 else {
            return;
        };
        let Some((root, steps, _)) = member_steps(path) else {
            return;
        };
        let declared = self.declared_type(&root).unwrap_or(Type::Any);
        let narrowed = if steps.is_empty() {
            self.overlap(&declared, want)
        } else {
            match narrow_by_type_path(&declared, &steps, want) {
                Some(n) => n,
                None => return,
            }
        };
        if narrowed.kind == TypeKind::Never {
            return;
        }
        if narrowed == declared {
            return;
        }
        self.tables
            .pending
            .push((target.1, Constraint::Is(Subject::Local(root), narrowed)));
    }

    fn concept_truth(&mut self, cond: &Expr, _span: Span, params: &[Box<str>]) -> bool {
        if type_expr_names_type_param(cond, params) {
            return true;
        }
        if std::env::var("DUKA_DEBUG_CONCEPT").is_ok() {
            eprintln!("DBGCONCEPT cond={cond:?} params={params:?}");
        }
        let value = self.resolve_type_value(&TypeDesc::Expr(Box::new(cond.clone())));
        matches!(
            concept_outcome(&value),
            ConceptOutcome::Ok(_) | ConceptOutcome::Deferred(_)
        )
    }

    fn ensure_of(body: &FuncBody) -> Option<Box<Expr>> {
        body.2
            .as_ref()
            .and_then(|r| r.ensure.as_ref().map(|(e, _)| e.clone()))
    }

    fn apply(&mut self, c: &Constraint) {
        fn name(s: &Subject) -> Option<&Box<str>> {
            match s {
                Subject::Local(n) | Subject::TypeParam(n) => Some(n),
                Subject::Arg(_) => None,
            }
        }
        let narrow = |me: &mut Self, p: &str, t: Type| {
            let declared = me.declared_type(p).unwrap_or(Type::Any);
            // a fact narrower than the declaration is a narrowing; one that
            // asks for more than the declaration allows is not
            if me.accepts(&declared, &t) {
                me.establish(p, t);
            }
        };
        match &(c) {
            Constraint::IsNot(s, t) => {
                let Some(p) = name(&s).cloned() else { return };
                let declared = self.declared_type(&p).unwrap_or(Type::Any);
                // excluding one literal at a time has to build on what was
                // already excluded: `x ~= true and x ~= nil` is one value left,
                // not whichever of the two exclusions was read last
                let base = self
                    .fact(&p)
                    .filter(|f| self.accepts(&declared, f))
                    .unwrap_or_else(|| declared.clone());
                narrow(self, &p, without(&base, &t));
            }
            Constraint::Is(s, t) | Constraint::Instance(s, t) => {
                if let Some(p) = name(&s) {
                    narrow(self, p, t.clone());
                }
            }
            // the subject is a sub type of what the constraint carries, so that
            // super type is what the flow can hold on to
            Constraint::Sub(s, t) => {
                if let Some(p) = name(&s) {
                    narrow(self, p, t.clone());
                }
            }
            // a member that is asked for picks out of a union the members that
            // have it, and a type that cannot have it is not inhabited at all
            Constraint::Has(s, t) => {
                let Some(p) = name(&s).cloned() else { return };
                let declared = self.declared_type(&p).unwrap_or(Type::Any);
                let kept: Vec<Type> = match &declared {
                    DukaType {
                        kind: TypeKind::Union(us),
                        ..
                    } => us
                        .iter()
                        .filter(|m| has_member(m, &t, self.env.objects))
                        .cloned()
                        .collect(),
                    other if has_member(other, &t, self.env.objects) => vec![other.clone()],
                    _ => vec![],
                };
                narrow(self, &p, Type::from_union_kept(kept));
            }
            // nothing can be it, so nothing from here on is reached
            Constraint::Never(s) => {
                if let Some(p) = name(&s) {
                    narrow(self, p, Type::Never);
                }
            }
            Constraint::And(cs) => {
                for c in cs {
                    self.apply(&c);
                }
            }
            _ => {}
        }
    }

    fn resolve_module_type(&self, name: &str) -> Option<&'a ModuleType> {
        crate::analyzer::modules::resolve_module_type(
            self.env.modules,
            name,
            self.env.source.name.path(),
            self.env.provider?,
        )
    }

    fn resolve_userdata_display(&mut self, td: &TypeDesc) -> Option<String> {
        let init = EvalCtxInit {
            source: self.env.source.clone(),
            contributed: Rc::new(RefCell::new(Vec::new())),
            viewer: self.env.viewer.clone(),
            type_fns: self.env.type_fns,
            inline_type_fns: self.env.inline_type_fns,
            objects: self.env.objects,
            enums: self.env.enums,
            userdata_types: self.env.userdata_types,
            aliases: self.env.aliases,
            type_values: self.env.type_values,
            results: self.env.call_cache.clone(),
            modules: Some(self.env.modules),
            provider: self.env.provider,
            report_errors: false,
            module: self.env.module.clone(),
        };
        let self_ty = self.current_self().map(tv);
        let mut hook = |t: &TypeDesc| match t {
            TypeDesc::TypeOf(expr, _) => Some(tv!(self.infer_expr(expr))),
            TypeDesc::Named(name, _) => self.lookup_type(name).map(tv),
            _ => None,
        };
        let mut ev = EvalCtx::new(init)
            .with_hook(Some(&mut hook))
            .with_self_ty(self_ty);
        match &(ev.eval_type(td).without_tag()).kind {
            TypeKind::Ext(TypeLeaf::UserData(d)) => Some(d.payload.display()),
            // other if is_unit_descriptor(&DukaType::new(other.clone())) => {
            //     units_of(&DukaType::new(other.clone())).map(|units| format!("<{units}>"))
            // }
            _ => None,
        }
    }

    fn resolve_display(&mut self, td: &TypeDesc) -> Option<String> {
        let init = EvalCtxInit {
            source: self.env.source.clone(),
            contributed: Rc::new(RefCell::new(Vec::new())),
            viewer: self.env.viewer.clone(),
            type_fns: self.env.type_fns,
            inline_type_fns: self.env.inline_type_fns,
            objects: self.env.objects,
            enums: self.env.enums,
            userdata_types: self.env.userdata_types,
            aliases: self.env.aliases,
            type_values: self.env.type_values,
            results: self.env.call_cache.clone(),
            modules: Some(self.env.modules),
            provider: self.env.provider,
            report_errors: false,
            module: self.env.module.clone(),
        };
        let self_ty = self.current_self().map(tv);
        let mut hook = |t: &TypeDesc| match t {
            TypeDesc::TypeOf(expr, _) => Some(tv!(self.infer_expr(expr))),
            TypeDesc::Named(name, _) => self.lookup_type(name).map(tv),
            _ => None,
        };
        let mut ev = EvalCtx::new(init)
            .with_hook(Some(&mut hook))
            .with_self_ty(self_ty);
        let val = ev.eval_type(td);
        match &(val).kind {
            closurep!(c) => {
                let params = c
                    .params()
                    .iter()
                    .map(|p| match p {
                        TypeFnParam::Name((n, _), _) => n.to_string(),
                        TypeFnParam::Typed((n, _), t, _) => format!("{}: {}", n, t),
                        TypeFnParam::Kinded((n, _), k, _, _) => format!("{}: {}", n, k),
                        TypeFnParam::Var(_, Some((n, _))) => format!("...{}", n),
                        TypeFnParam::Var(..) => "...".to_owned(),
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let ret = typevalue::closure_return(c)
                    .into_iter()
                    .map(|t| t.to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                let arrow = if ret.is_empty() { "" } else { " -> " };
                Some(format!("type fn({params}){arrow}{ret}"))
            }
            _ => None,
        }
    }
}

impl TypeCheckerCtx<'_> {
    fn fn_type_ret(
        &mut self,
        body: &FuncBody,
        attrs: &Attrs,
        inferred: Option<&InferredReturns>,
    ) -> Type {
        let FuncBody(_, type_params, ret, _, _) = body;
        let names: Vec<&str> = type_params
            .iter()
            .map(|TypeParam((n, _), ..)| n.as_str())
            .collect();
        let bound: Vec<Box<str>> = body
            .3
            .iter()
            .filter_map(|c| match c {
                WhereClause::Bind(names, _, _) => Some(names),
                _ => None,
            })
            .flat_map(|names| destructuring::bind(names, &Type::Any))
            .filter_map(|b| match b {
                Bind::Named(name, _) => Some(name.0.clone().into_boxed_str()),
                _ => None,
            })
            .collect();
        let bound_names: Vec<&str> = bound.iter().map(|b| b.as_ref()).collect();
        // `...X` reads X as a type expression: a builtin type name is the type
        // of every trailing value, while a where-bound pack keeps the bind path
        // so the solver can expand it at the call site.
        let mut splice_ty: Option<Type> = None;
        let declared: (Box<[Type]>, bool, Option<Box<str>>) = match ret {
            Some(r) => (
                if r.ensure.is_some() && r.tys.is_empty() {
                    // `: ensure C(T)` leaves the return type out on purpose, but
                    // it does not leave the function returning nothing: a
                    // postcondition is a claim about the value returned, and the
                    // value is a boolean. Reading the empty list as "no declared
                    // returns" would leave `return t ~= nil` unchecked and the
                    // function's own type claiming it returns nothing.
                    Box::from([Type::Bool])
                } else {
                    let quiet = !type_params.is_empty() || !body.3.is_empty();
                    r.tys
                        .iter()
                        .map(|t| {
                            let normalized = normalize_generic_names(t, &names);
                            self.check_type_names_with(&normalized, &mut bound.clone());
                            if quiet {
                                self.resolve_type_quiet(&normalized)
                            } else {
                                self.resolve_type(&normalized)
                            }
                        })
                        .collect()
                },
                r.var_arg,
                r.var_arg_bind.as_ref().and_then(|(name, span)| {
                    let builtin = Type::from_keyword(name.as_str());
                    if builtin.is_some() {
                        splice_ty = builtin;
                        return None;
                    }
                    if !type_params.iter().any(|TypeParam((n, _), .., mode, _)| {
                        n == name && *mode == TypeParamMode::Pack
                    }) && !bound_names.contains(&name.as_str())
                    {
                        self.err(DukaSemanticError::UnknownType(name.clone().into()), *span);
                    }
                    Some(name.clone().into_boxed_str())
                }),
            ),
            None => match inferred {
                // a return that does not always fill the last position is only
                // allowed to vary because the function declares `...`
                Some(r) => (r.types.clone(), r.var_arg && body.has_var_arg(), None),
                None => ([].into(), false, None),
            },
        };
        // written slots win, the protocol fills an absent declaration; `ret`
        // is read because `declared` may hold what the body inferred
        let written = matches!(&ret, Some(r) if r.ensure.is_some() || !r.tys.is_empty());
        let (returns, return_var_arg, return_var_arg_bind) = match attributes::get_returns(attrs) {
            Some(AttrReturns::Result) if !written => ([Type::Bool].into(), true, None),
            Some(AttrReturns::Result) => declared,
            Some(AttrReturns::Exit) => ([].into(), false, None),
            None => declared,
        };
        let return_var_arg = if let Some(ty) = splice_ty {
            Some(Box::new(ty))
        } else if return_var_arg || return_var_arg_bind.is_some() {
            Some(Box::new(Type::Any))
        } else {
            None
        };
        // The variables the signature declares travel with it, so a call site
        // can solve for them without knowing where the signature was written.
        let mut type_vars: Vec<TypeVar> = vec![];
        for TypeParam((name, _), bound, default, mode, prefer_literal) in type_params.iter() {
            type_vars.push(TypeVar {
                name: name.clone().into_boxed_str(),
                bound: bound.as_ref().map(|b| {
                    Box::new(to_vars(
                        &self.resolve_type(&normalize_generic_names(b, &names)),
                        &names,
                    ))
                }),
                default: default.as_ref().map(|d| {
                    Box::new(to_vars(
                        &self.resolve_type(&normalize_generic_names(d, &names)),
                        &names,
                    ))
                }),

                behavior: prefer_literal.into_type_var(),
                mode: mode.type_var(),
            });
        }
        let effects = match attributes::get_effects(attrs) {
            Ok(v) => v,
            Err((atom, reason, span)) => {
                self.err(
                    DukaSemanticError::AttributeInvalidArg(
                        catt::EFFECTS.into(),
                        atom.into(),
                        reason.into(),
                    ),
                    span,
                );
                None
            }
        };
        // a contract that claims an effect the project disabled is not one the
        // file can keep, even if no body ever performs it
        self.check_effect_policy(effects.as_ref(), body_span(body));
        Type::Function(Some(FunctionType {
            params: body
                .named_params()
                .enumerate()
                .map(|(idx, (name, ty))| match ty {
                    Some(t) => {
                        let normalized = normalize_generic_names(t, &names);
                        self.check_type_names(&normalized);
                        let resolved = self.resolve_type(&normalized);
                        to_vars(&resolved, &names)
                    }
                    None => {
                        // the signature this literal is being given may supply
                        // the parameter, which is what makes an unannotated
                        // callback parameter legal
                        let seeded = self
                            .seeds
                            .ctx_params
                            .get(&body_span(body))
                            .and_then(|p| p.get(idx))
                            .cloned()
                            .filter(|t| *t != Type::Unknown);
                        match seeded {
                            Some(found) => to_vars(&found, &names),
                            None if self.env.strict.implicit_any => {
                                // `noImplicitAny`: a parameter written with no
                                // annotation is not a quiet `any` -- say so, and
                                // let the name read as `unknown` instead
                                self.err(
                                    DukaSemanticError::ImplicitAnyParam(name.0.clone().into()),
                                    name.1,
                                );
                                Type::Unknown
                            }
                            None => Type::Any,
                        }
                    }
                })
                .collect(),
            required_params: {
                let named = body.0.iter().filter(|p| p.name().is_some()).count();
                let defaults = body.0.iter().filter(|p| p.default().is_some()).count();
                (defaults > 0).then_some(named - defaults)
            },
            var_arg: body.has_var_arg(),
            var_arg_bind: body.var_arg_bind().map(|(name, span)| {
                if !type_params
                    .iter()
                    .any(|TypeParam((n, _), .., mode, _)| n == name && *mode == TypeParamMode::Pack)
                {
                    self.err(DukaSemanticError::UnknownType(name.clone().into()), *span);
                }
                name.clone().into_boxed_str()
            }),
            returns: returns.iter().map(|t| to_vars(t, &names)).collect(),
            return_var_arg: return_var_arg.map(|t| Box::new(to_vars(&t, &names))),
            return_var_arg_bind,
            type_vars: type_vars.into(),
            decl: make_fn_decl(body),
            effects,
        }))
    }

    fn merge_callee_effects(&mut self, sig: &Type, span: Span) {
        if self.returns.eff_collect.is_empty() {
            return;
        }
        // A callable may be reached through a union of signatures. Every arm is
        // a possible callee, so all their effects have to reach the collector --
        // taking only the first would silently drop the rest.
        match &(sig).kind {
            TypeKind::Union(ts) => {
                for t in ts.iter() {
                    if let Some(ft) = Self::as_function(t) {
                        self.merge_fn_effect_set(&ft, span);
                    }
                }
            }
            _ => {
                if let Some(ft) = Self::as_function(sig) {
                    self.merge_fn_effect_set(&ft, span);
                }
            }
        }
    }

    /// The collector a body starts from.
    ///
    /// Nothing is known to have happened yet, and everything the project left
    /// disabled is already denied, so a use of one is reported where it is
    /// written rather than only at the end of the body.
    fn effect_root(&self) -> EffectSet {
        let mut set = EffectSet::default();
        if let Some(policy) = self.env.effects {
            set.no = policy.denied_mask();
        }
        set
    }

    /// Reports the effects a written `@effects(...)` claims but the project has
    /// not enabled.
    fn check_effect_policy(&mut self, effects: Option<&EffectSet>, span: Span) {
        let (Some(policy), Some(effects)) = (self.env.effects, effects) else {
            return;
        };
        let denied = policy.denied_mask();
        for atom in EFFECT_ATOMS {
            if effects.yes_has(*atom) && denied.contains(*atom) {
                self.err(DukaSemanticError::EffectDenied(atom.name().into()), span);
            }
        }
    }

    fn merge_callee_fn_effects(&mut self, ft: &FunctionType, span: Span) {
        self.merge_fn_effect_set(ft, span);
    }

    fn merge_fn_effect_set(&mut self, ft: &FunctionType, span: Span) {
        let Some(effects) = &ft.effects else {
            return;
        };
        let Some(set) = self.returns.eff_collect.last_mut() else {
            return;
        };
        let mut denied = Vec::new();
        for atom in EFFECT_ATOMS {
            if effects.yes_has(*atom) && set.with(*atom).is_err() {
                denied.push(*atom);
            }
        }
        for e in denied {
            self.err(DukaSemanticError::EffectDenied(e.name().into()), span);
        }
    }

    fn record_global_write(&mut self, name: &str, span: Span) {
        if self.returns.eff_collect.is_empty() {
            return;
        }
        let holder = self.scopes.types.iter().rposition(|f| f.contains_key(name));
        if holder == Some(0)
            && let Some(set) = self.returns.eff_collect.last_mut()
            && let Err(e) = set.with(Effect::Mutable)
        {
            self.err(DukaSemanticError::EffectDenied(e.name().into()), span);
        }
    }

    fn merge_inferred_effects(&mut self, ty: &mut Type, span: Span) {
        if self.returns.inferred_effects.is_empty() {
            return;
        }
        let TypeKind::Function(Some(ft)) = &mut ty.kind else {
            return;
        };
        self.resolve_effects(&mut ft.effects, span);
    }

    fn merge_fn_effects(&mut self, sig: &mut FunctionType, span: Span) {
        if self.returns.inferred_effects.is_empty() {
            return;
        }
        self.resolve_effects(&mut sig.effects, span);
    }

    fn resolve_effects(&mut self, effects: &mut Option<EffectSet>, span: Span) {
        let Some(inferred) = self.returns.inferred_effects.get(&span) else {
            return;
        };
        let inferred = *inferred;
        if inferred == EffectSet::default() {
            return;
        }
        let mut written = effects.unwrap_or_default();
        for atom in EFFECT_ATOMS.iter() {
            if written.no_has(*atom) && inferred.yes_has(*atom) {
                self.err(
                    DukaSemanticError::AttributeInvalidArg(
                        "effects".into(),
                        atom.name().into(),
                        "the body has it, so the denial cannot hold".into(),
                    ),
                    span,
                );
            }
        }
        written.merge(&inferred);
        *effects = Some(written);
    }
}

/// Rewrites every mention of a declared type parameter into `Type::Param`, the
/// match is exhaustive on purpose: a missing arm would silently turn the
/// parameter into `Any` instead of failing to compile
pub fn normalize_generic_names(tv: &TypeDesc, names: &[&str]) -> TypeDesc {
    match tv {
        TypeDesc::Pure(_)
        | TypeDesc::TypeOf(..)
        | TypeDesc::Splice(..)
        | TypeDesc::SelfType(_)
        | TypeDesc::Pattern(..) => tv.clone(),
        TypeDesc::Qualified(is_enum, name, args, span) => TypeDesc::Qualified(
            *is_enum,
            name.clone(),
            args.iter()
                .map(|a| normalize_generic_names(a, names))
                .collect(),
            *span,
        ),
        // a name in a type-level expression is a parameter too, and leaving it
        // alone would resolve it to `any` at every use
        TypeDesc::Expr(expr) => {
            TypeDesc::Expr(Box::new(normalize_generic_names_in_expr(expr, names)))
        }
        TypeDesc::Named(name, _) if names.contains(&name.as_ref()) => {
            TypeDesc::Pure(Type::Param(name.clone()))
        }
        TypeDesc::Named(..) => tv.clone(),
        TypeDesc::Generic(name, args, span) => TypeDesc::Generic(
            name.clone(),
            args.iter()
                .map(|t| normalize_generic_names(t, names))
                .collect(),
            *span,
        ),
        // An application is an expression now, so the type parameters named inside it are
        // reached by the same normalisation as every other name in an expression --
        // `normalize_generic_names_in_expr` below. A second rule for the same
        // names would be a second thing to keep in step with the first.
        TypeDesc::Array(e) => TypeDesc::Array(
            e.as_deref()
                .map(|e| Box::new(normalize_generic_names(e, names))),
        ),
        TypeDesc::Table(k, v) => TypeDesc::Table(
            k.as_deref()
                .map(|k| Box::new(normalize_generic_names(k, names))),
            v.as_deref()
                .map(|v| Box::new(normalize_generic_names(v, names))),
        ),
        TypeDesc::Union(ts) => TypeDesc::Union(
            ts.iter()
                .map(|t| normalize_generic_names(t, names))
                .collect(),
        ),
        TypeDesc::TypeTuple(ts, rest) => TypeDesc::TypeTuple(
            ts.iter()
                .map(|t| normalize_generic_names(t, names))
                .collect(),
            *rest,
        ),
        TypeDesc::TypeTable(ts) => TypeDesc::TypeTable(
            ts.iter()
                .map(|f| {
                    TypeField::new(f.key.clone(), f.span, normalize_generic_names(&f.ty, names))
                })
                .collect(),
        ),
        TypeDesc::Function(ft) => TypeDesc::Function(ft.as_ref().map(|ft| {
            FunctionSig {
                params: ft
                    .params
                    .iter()
                    .map(|t| normalize_generic_names(t, names))
                    .collect(),
                var_arg: ft.var_arg,
                returns: ft
                    .returns
                    .iter()
                    .map(|t| normalize_generic_names(t, names))
                    .collect(),
                return_var_arg: ft.return_var_arg,
                return_var_arg_bind: ft.return_var_arg_bind.clone(),
                effects: ft.effects,
            }
        })),
        TypeDesc::AnyTypeKind(_) => tv.clone(),
        TypeDesc::ShapeTypeKind(shape, args, span) => TypeDesc::ShapeTypeKind(
            *shape,
            args.iter()
                .map(|t| normalize_generic_names(t, names))
                .collect(),
            *span,
        ),
        TypeDesc::ConstLitKind(bound, span) => TypeDesc::ConstLitKind(
            bound
                .as_deref()
                .map(|b| Box::new(normalize_generic_names(b, names))),
            *span,
        ),
        TypeDesc::FnLit(fparams, body) => {
            let mut cloned = body.as_ref().clone();
            let FuncBody(_, _, ret, _, _) = &mut cloned;
            let mut fparams = fparams.clone();
            for p in fparams.iter_mut() {
                if let TypeFnParam::Typed(_, t, _) = p {
                    *t = normalize_generic_names(t, names);
                }
            }
            if let Some(r) = ret.as_mut() {
                for t in r.tys.iter_mut() {
                    *t = normalize_generic_names(t, names);
                }
            }
            TypeDesc::FnLit(fparams, Box::new(cloned))
        }
        TypeDesc::NonNil(inner) => {
            TypeDesc::NonNil(Box::new(normalize_generic_names(inner, names)))
        }
        TypeDesc::Nilable(inner) => {
            TypeDesc::Nilable(Box::new(normalize_generic_names(inner, names)))
        }
        TypeDesc::Rec(inner) => TypeDesc::Rec(Box::new(normalize_generic_names(inner, names))),
    }
}

/// The same rewrite inside a type-level expression. A bare name can only appear
/// as a `TypeLit`, so that is the only place a parameter can hide; the walk is
/// over the whole tree because an expression can nest records in calls.
fn normalize_generic_names_in_expr(expr: &Expr, names: &[&str]) -> Expr {
    let mut cloned = expr.clone();
    let mut rewrite = NormalizeGenericNames { names };
    rewrite.walk(&mut cloned);
    cloned
}

struct NormalizeGenericNames<'a> {
    names: &'a [&'a str],
}

impl NormalizeGenericNames<'_> {
    /// Rewrites every `TypeLit` in the expression tree. `Expr` has no
    /// `VisitorMut` derive, so the walk is spelled out over the node kinds a
    /// type-level expression may hold; a kind the gate refuses is not here.
    fn walk(&mut self, expr: &mut Expr) {
        match &mut expr.0 {
            NodeKind::TypeLit(td) => *td = normalize_generic_names(td, self.names),
            NodeKind::Call(callee, args) => {
                self.walk(callee);
                for arg in args.iter_mut() {
                    self.walk(arg);
                }
            }
            NodeKind::Unary(inner, _) => self.walk(inner),
            NodeKind::Binary(l, r, _) => {
                self.walk(l);
                self.walk(r);
            }
            _ => (),
        }
    }
}

impl<'a> TypeCheckerCtx<'a> {
    /// Records which calls are operands of a `|>`.
    ///
    /// The walk is post-order, so a call is reached before the pipe that holds
    /// it is; the set is built up front so the statement reading can tell them
    /// apart.
    fn mark_pipe_operands(&mut self, chunk: &DukaChunk) {
        struct Mark<'b>(&'b mut std::collections::HashSet<Span>);
        impl Visitor for Mark<'_> {
            fn visit_node(&mut self, node: &Expr) {
                match &node.0 {
                    NodeKind::Binary(_, r, BinOp::Pipeline(_)) => {
                        if matches!(r.0, NodeKind::Call(..)) {
                            self.0.insert(r.1);
                        }
                    }
                    NodeKind::Binary(l, _, BinOp::PipelineL) => {
                        if matches!(l.0, NodeKind::Call(..)) {
                            self.0.insert(l.1);
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut mark = Mark(&mut self.tables.pipe_operands);
        chunk.visit(&mut mark);
    }

    fn infer_pipe_fold(&mut self, stem: &Node, head: &Node, op: &BinOp) -> Type {
        let (path, span, written_args) = match (&stem.0, stem.1) {
            (NodeKind::Call(callee, args), span) => match &**callee {
                Node(NodeKind::Access(path), _) => (path.as_ref().clone(), span, args.iter()),
                other => (
                    Path::Expr(Box::new(Node(other.0.clone(), span))),
                    span,
                    args.iter(),
                ),
            },
            (NodeKind::Access(path), span) => (path.as_ref().clone(), span, [].iter()),
            _ => return Type::Any,
        };
        let mut folded: Vec<Expr> = Vec::with_capacity(written_args.len() + 1);
        if matches!(op, BinOp::Pipeline(_)) {
            folded.push(head.clone());
        }
        folded.extend(written_args.cloned());
        if !matches!(op, BinOp::Pipeline(_)) {
            folded.push(head.clone());
        }
        match self.infer_call(&path, span, &folded) {
            Some((a, Some(_))) if a.is_empty() => Type::Any,
            Some((v, _)) => v.into_iter().next().unwrap_or(Type::Nil),
            None => Type::Any,
        }
    }
}

/// The type a plain alias declaration stands for, when it can be read without
/// evaluating a type function.
///
/// This is only used to name a type that is already in hand, so a declaration
/// that computes is left alone: the expansion it would produce is not something
/// this can know before the evaluator runs.
fn alias_type(desc: &TypeDesc) -> Option<Type> {
    match desc {
        TypeDesc::Pure(ty) => Some(ty.clone()),
        TypeDesc::Union(parts) => {
            let mut acc = Type::Never;
            for part in parts.iter() {
                acc = acc | alias_type(part)?;
            }
            Some(acc)
        }
        TypeDesc::Array(inner) => {
            let inner = match inner.as_deref() {
                Some(inner) => Some(Box::new(alias_type(inner)?)),
                None => None,
            };
            Some(Type::Array(inner))
        }
        TypeDesc::Table(key, value) => {
            let key = match key.as_deref() {
                Some(key) => Some(Box::new(alias_type(key)?)),
                None => None,
            };
            let value = match value.as_deref() {
                Some(value) => Some(Box::new(alias_type(value)?)),
                None => None,
            };
            Some(Type::Table(key, value, None))
        }
        TypeDesc::TypeTuple(parts, rest) => {
            let parts = parts.iter().map(alias_type).collect::<Option<Vec<_>>>()?;
            Some(Type::TypeTuple(
                parts,
                if *rest {
                    Some(Box::new(Type::Any))
                } else {
                    None
                },
            ))
        }
        TypeDesc::Nilable(inner) => Some(alias_type(inner)? | Type::Nil),
        TypeDesc::NonNil(inner) => alias_type(inner),
        TypeDesc::Function(None) => Some(Type::Function(None)),
        TypeDesc::Function(Some(ft)) => {
            // a signature whose members each answer is as much in hand as a
            // union of them would be; one that does not answer leaves the
            // whole declaration to the evaluator
            let params = ft
                .params
                .iter()
                .map(alias_type)
                .collect::<Option<Box<_>>>()?;
            let returns = ft
                .returns
                .iter()
                .map(alias_type)
                .collect::<Option<Box<_>>>()?;
            Some(Type::Function(Some(FunctionType {
                params,
                var_arg: ft.var_arg,
                returns,
                return_var_arg: ft.return_var_arg.then(|| Box::new(Type::Any)),
                return_var_arg_bind: ft
                    .return_var_arg_bind
                    .as_ref()
                    .map(|(name, _)| name.as_str().into()),
                effects: ft.effects,
                ..Default::default()
            })))
        }
        _ => None,
    }
}

/// What a splice answers: the slots, and the type the sequence may go on with.
/// A union of tuples merges slot by slot, and a member that stops early
/// contributes `nil` to the places it does not reach.
fn splice_tail(ty: &Type) -> Option<(Vec<Type>, Option<Box<Type>>)> {
    fn slot_at(slots: &[Type], rest: &Option<Box<Type>>, i: usize) -> Type {
        match slots.get(i) {
            Some(t) => t.clone(),
            None => rest.as_deref().cloned().unwrap_or(Type::Nil),
        }
    }
    match &(ty).kind {
        TypeKind::Tuple(items, rest) => Some((items.to_vec(), rest.clone())),
        TypeKind::Recursive(inner) => splice_tail(inner),
        TypeKind::Union(us) => {
            let mut acc: Option<(Vec<Type>, Option<Box<Type>>)> = None;
            for u in us.iter() {
                let (slots, rest) = splice_tail(u)?;
                let Some((out, out_rest)) = &mut acc else {
                    acc = Some((slots, rest));
                    continue;
                };
                let n = out.len().max(slots.len());
                for i in 0..n {
                    let merged = slot_at(out, out_rest, i) | slot_at(&slots, &rest, i);
                    if i < out.len() {
                        out[i] = merged;
                    } else {
                        out.push(merged);
                    }
                }
                if out_rest.is_some() || rest.is_some() {
                    let tail = slot_at(out, out_rest, n) | slot_at(&slots, &rest, n);
                    *out_rest = Some(Box::new(tail));
                }
            }
            acc
        }
        _ => None,
    }
}

fn for_var_types(ty: &Type, count: usize) -> Option<Vec<Type>> {
    if count == 0 {
        return Some(vec![]);
    }
    match &(ty).kind {
        TypeKind::Array(inner) => {
            let mut vars = vec![inner.as_deref().cloned().unwrap_or(Type::Any)];
            vars.resize(count, Type::Nil);
            Some(vars)
        }
        TypeKind::Table(key, value, _) => {
            let key = key.as_deref().cloned().unwrap_or(Type::Any);
            let value = value.as_deref().cloned().unwrap_or(Type::Any);
            let mut vars = if count == 1 {
                vec![value]
            } else {
                vec![key, value]
            };
            vars.resize(count, Type::Nil);
            Some(vars)
        }
        TypeKind::Tuple(items, rest) => {
            let mut elem: Option<Type> = None;
            for t in items.iter().chain(rest.as_deref()) {
                elem = Some(match elem {
                    Some(e) => e | t.clone(),
                    None => t.clone(),
                });
            }
            let mut vars = vec![elem.unwrap_or(Type::Nil)];
            vars.resize(count, Type::Nil);
            Some(vars)
        }
        TypeKind::Record(fields, _) => {
            let mut value: Option<Type> = None;
            for (_, t) in fields.iter() {
                value = Some(match value {
                    Some(v) => v | (**t).clone(),
                    None => (**t).clone(),
                });
            }
            let mut vars = if count == 1 {
                vec![value.unwrap_or(Type::Any)]
            } else {
                vec![Type::String, value.unwrap_or(Type::Any)]
            };
            vars.resize(count, Type::Nil);
            Some(vars)
        }
        TypeKind::Union(types) => {
            let mut combined: Option<Vec<Type>> = None;
            for ty in types.iter() {
                let Some(vars) = for_var_types(ty, count) else {
                    continue;
                };
                match &mut combined {
                    Some(acc) => {
                        for (slot, var) in acc.iter_mut().zip(vars) {
                            *slot = slot.clone() | var;
                        }
                    }
                    None => combined = Some(vars),
                }
            }
            combined
        }
        TypeKind::Recursive(inner) => for_var_types(inner, count),
        TypeKind::Function(Some(ft)) => {
            let mut vars: Vec<Type> = ft.returns.iter().skip(1).cloned().collect();
            vars.resize(count, Type::Any);
            Some(vars)
        }
        _ => None,
    }
}

#[derive(Debug)]
/// The facts an `if` saw on the way in and on the way out of each of its
/// branches, kept so the branches can be joined when the whole `if` is done.
struct IfJoin {
    entry: Vec<HashMap<Box<str>, Type>>,
    branches: Vec<Vec<HashMap<Box<str>, Type>>>,
    else_branch: Option<Vec<HashMap<Box<str>, Type>>>,
    /// Where the `facts` stack stood under the branch's block. Two clauses of
    /// one `match` are read at the same height; a nested `match` is deeper.
    depth: usize,
}

/// Fills [`TypeCheckerCtx::ctx_params`] before the walk reaches a function
/// literal.
///
/// The walk visits a statement after its children, so by the time a `local f:
/// fn(int) = function(x) ... end` is handled, the literal's body has already
/// been checked. This pass runs first and only records what each literal is
/// being given; the body walk then reads it like an annotation.
struct SeedContextualParams<'a, 'b>(&'a mut TypeCheckerCtx<'b>);

impl Visitor for SeedContextualParams<'_, '_> {
    fn visit_node(&mut self, node: &Stmt) {
        let ctx = &mut *self.0;
        match &(node.0) {
            NodeKind::Define(names, exprs, _, _) => {
                let (tys, _) = ctx.infer_expr_list(&exprs);

                for (idx, (((name, name_span), attrs, ty), _)) in names.iter().enumerate() {
                    if attributes::has_declare(attrs) {
                        continue;
                    }

                    if let Some(t) = ty {
                        let wanted = ctx.resolve_type_quiet(t);
                        if let Some(expr) = exprs.get(idx) {
                            ctx.seed_lambda(expr, &wanted);
                            if let NodeKind::Function(body, _) = &expr.0 {
                                ctx.seeds.seed_self.insert(
                                    body_span(body),
                                    (name.as_str().into(), *name_span, wanted.clone()),
                                );
                            }
                        }
                        ctx.seeds.seed_sigs.insert(name.as_str().into(), wanted);
                        continue;
                    }

                    if let Some(expr) = exprs.get(idx)
                        && let NodeKind::Function(body, fattrs) = &expr.0
                    {
                        let sig = ctx.fn_type_ret(body, fattrs, None);
                        ctx.seeds.seed_self.insert(
                            body_span(body),
                            (name.as_str().into(), *name_span, sig.clone()),
                        );
                        ctx.seeds.seed_sigs.insert(name.as_str().into(), sig);
                        continue;
                    }

                    if let Some(t) = tys.get(idx) {
                        ctx.seeds
                            .seed_sigs
                            .entry(name.as_str().into())
                            .or_insert_with(|| t.clone());
                    }
                }
            }
            NodeKind::FunctionDecl(path, attrs, body, _) => {
                if let Path::Base((name, name_span)) = path {
                    // A method's signature can write `Self`; the body's owner
                    // is what that name stands for while the signature is read.
                    let self_ctx = ctx
                        .env
                        .method_owner
                        .get(&objects::func_body_span(body))
                        .copied()
                        .map(|(id, _)| ctx.object_type_with_params(id));
                    if let Some(t) = self_ctx.clone() {
                        ctx.scopes.self_ctx_stack.push(Some(t));
                    }
                    let sig = ctx.fn_type_ret(&body, &attrs, None);
                    if self_ctx.is_some() {
                        ctx.scopes.self_ctx_stack.pop();
                    }
                    ctx.seeds.seed_self.insert(
                        body_span(&body),
                        (name.as_str().into(), *name_span, sig.clone()),
                    );
                    ctx.seeds.seed_sigs.insert(name.as_str().into(), sig);
                }
            }
            NodeKind::Assign(targets, exprs) => {
                for (target, expr) in targets.iter().zip(exprs.iter()) {
                    if let Path::Base((name, _)) = target
                        && let Some(wanted) = ctx.lookup_type(name)
                    {
                        ctx.seed_lambda(expr, &wanted);
                    }
                }
            }
            NodeKind::Destructing(names, expr, _) => {
                let value = ctx.infer_expr(&expr);
                let mut handled = false;
                if let Destructuring::Variant(_, _, terms) = names
                    && let TypeKind::Enum {
                        id,
                        module,
                        variant: Some(v),
                        ..
                    } = &(value).kind
                {
                    let en = match module {
                        Some(m) => ctx
                            .env
                            .modules
                            .get(m.as_ref())
                            .and_then(|m| m.analysis.enums.get(*id)),
                        None => ctx.env.enums.get(*id),
                    };
                    if let Some(en) = en
                        && let Some(info) =
                            en.variants.iter().find(|x| x.name.as_ref() == v.as_ref())
                    {
                        for (idx, term) in terms.iter().enumerate() {
                            if let DestructingTerm::Bind(name, _, _) = term
                                && let Some(param) = info.params.as_ref().and_then(|ps| ps.get(idx))
                            {
                                let ty = ctx.resolve_type_quiet(param);
                                ctx.seeds.seed_sigs.insert(name.0.clone().into(), ty);
                            }
                        }
                        handled = true;
                    }
                }
                if !handled {
                    for bind in destructuring::bind(&names, &value) {
                        if let Bind::Named((name, _), Some(ty)) = bind {
                            ctx.seeds.seed_sigs.insert(name.as_str().into(), ty);
                        }
                    }
                }
            }
            NodeKind::Call(callee, args) => {
                if !args.iter().any(|a| matches!(&a.0, NodeKind::Function(..))) {
                    return;
                }
                let NodeKind::Access(path) = &callee.0 else {
                    return;
                };
                let Some(params) = ctx.callee_params(path) else {
                    return;
                };
                for (arg, param) in args.iter().zip(params.iter()) {
                    if *param != Type::Unknown {
                        ctx.seed_lambda(arg, param);
                    }
                }
            }
            _ => {}
        }
    }
}

impl<'a> Visitor for TypeCheckerCtx<'a> {
    fn visit_if_clause_block(&mut self, clause: &IfClause, enter: bool) {
        if !enter {
            // the branch's frame is still on top; what it narrowed is one of
            // the paths the join has to take into account
            if !self.returns.collect_mode
                && let Some(join) = self.joins.if_joins.last_mut()
            {
                join.branches.push(self.scopes.facts.clone());
            }
            return;
        }
        if !self.returns.collect_mode {
            // the first clause of an `if` starts a new join; one met while its
            // own `if` is walking the clause group is another branch of it
            let continuation = self
                .joins
                .if_windows
                .last()
                .is_some_and(|height| *height + 1 == self.scopes.facts.len());
            if !continuation {
                self.joins.if_joins.push(IfJoin {
                    entry: self.scopes.facts.clone(),
                    branches: vec![],
                    else_branch: None,
                    depth: 0,
                });
            }
        }
        let cond = &clause.1;
        let saved = std::mem::take(&mut self.out.errors);
        self.infer_condition_calls(cond);
        self.out.errors = saved;

        if let Some(conds) = self.joins.clause_conds.last()
            && let Some(pos) = conds.iter().position(|c| c.1 == cond.1)
        {
            let mut negated = vec![];
            for earlier in &conds[..pos] {
                negated.extend(self.condition_facts(earlier, false));
            }
            for c in negated {
                self.apply(&c);
            }
        }
        let guarantees = self.condition_facts(cond, true);
        for c in guarantees {
            self.apply(&c);
        }
    }

    /// Keeps the conditions of an `if` while the clauses after the first are
    /// walked, so a later clause can read the earlier ones as having failed.
    fn visit_if_clauses_block(&mut self, if_: &If, enter: bool) {
        if enter {
            self.joins.clause_conds.push(
                std::iter::once(&if_.0)
                    .chain(if_.1.iter())
                    .map(|clause| clause.1.clone())
                    .collect(),
            );
            self.joins.if_windows.push(self.scopes.facts.len());
        } else {
            self.joins.if_windows.pop();
            self.joins.clause_conds.pop();
        }
    }

    /// Puts what failing the conditions proves at the head of the `else`.
    fn visit_if_else_block(&mut self, if_: &If, enter: bool) {
        if if_.2.is_none() {
            return;
        }
        if !enter {
            // the else's frame is still on top, so this is the last path to
            // join
            if !self.returns.collect_mode
                && let Some(join) = self.joins.if_joins.last_mut()
            {
                join.else_branch = Some(self.scopes.facts.clone());
            }
            return;
        }
        for clause in std::iter::once(&if_.0).chain(if_.1.iter()) {
            let guarantees = self.condition_facts(&clause.1, false);
            for c in guarantees {
                self.apply(&c);
            }
        }
    }

    /// The same joining for a `match`: each clause is a path, and the `else`
    /// is the last one when it is written.
    fn visit_match_clause_block(&mut self, _clause: &MatchClause, enter: bool) {
        if self.returns.collect_mode {
            return;
        }
        if !enter {
            // the clause's frame is still on top
            if let Some(join) = self.joins.match_joins.last_mut() {
                join.branches.push(self.scopes.facts.clone());
            }
            return;
        }
        let depth = self.scopes.facts.len().saturating_sub(1);

        let continuation = self
            .joins
            .match_joins
            .last()
            .is_some_and(|join| join.depth == depth);
        if !continuation {
            self.joins.match_joins.push(IfJoin {
                entry: self.scopes.facts.clone(),
                branches: vec![],
                else_branch: None,
                depth,
            });
        }
    }

    fn visit_match_else_block(&mut self, m: &Match, enter: bool) {
        if m.2.is_none() || self.returns.collect_mode {
            return;
        }
        if !enter && let Some(join) = self.joins.match_joins.last_mut() {
            join.else_branch = Some(self.scopes.facts.clone());
        }
    }

    /// Puts what a loop's condition proves at the head of its body.
    fn visit_loop_stmt_block(&mut self, kind: &NodeKind, enter: bool) {
        if !enter {
            let Some((block, label)) = loop_parts(kind) else {
                return;
            };
            if self.returns.collect_mode {
                let tys = break_types_of(self, block, label);
                self.returns.collected_do_values.insert(do_span(block), tys);
            }
            return;
        }
        if let NodeKind::ForGeneric(paths, exprs, ..) = kind {
            self.declare_for_vars(paths, exprs);
            return;
        }
        if let NodeKind::ForNumeric(path, start, _, _, _, _) = kind
            && let Path::Base((name, span)) = path
        {
            let ty = self
                .tables
                .expr_types
                .get(&start.1)
                .cloned()
                .unwrap_or_else(|| {
                    let saved = std::mem::take(&mut self.out.errors);
                    let ty = self.infer_expr(start);
                    self.out.errors = saved;
                    ty
                });
            self.declare_with_display(name, *span, ty.clone(), ty);
            return;
        }
        let cond = match kind {
            NodeKind::While(cond, ..) => &**cond,
            NodeKind::ForNumeric(_, _, cond, ..) => &**cond,
            _ => return,
        };
        let guarantees = self.condition_facts(cond, true);
        for c in guarantees {
            self.apply(&c);
        }
    }

    fn visit_node(&mut self, stmt: &Stmt) {
        if let NodeKind::While(cond, blk, ..) = &stmt.0
            && matches!(cond.0, NodeKind::Literal(ConstValue::Bool(true)))
            && !has_break(blk)
        {
            self.warn(DukaSemanticError::MayNotTerminate, stmt.1);
        }

        if let NodeKind::TypeFunction(_, _, body) = &stmt.0
            && let Some(ra) = &body.2
            && ra.ensure.is_some()
        {
            self.warn(
                DukaSemanticError::InvalidUsage(
                    "ensure".into(),
                    "cannot use ensure in type-context function as return annotation".to_owned(),
                ),
                ra.span,
            );
        }

        if let NodeKind::FunctionDecl(_, _, body, _) = &stmt.0
            && let Some(ra) = &body.2
            && ra.concept
        {
            self.warn(
                DukaSemanticError::InvalidUsage(
                    "concept".into(),
                    "concepts are not available in value-context function".to_owned(),
                ),
                ra.span,
            );
        }

        // the whole `if` has been walked, so its branches can be joined
        if let NodeKind::If(_) = &stmt.0 {
            self.apply_if_join();
        }
        // and the same for a `match`
        if let NodeKind::Match(_) = &stmt.0 {
            self.apply_match_join();
        }

        if !stmt.0.is_stmt_only() {
            let outer = std::mem::replace(&mut self.mode.final_args, false);
            let inferred = self.infer_expr(stmt);
            self.mode.final_args = outer;
            self.tables.expr_types.insert(stmt.1, inferred);
            if self.returns.collect_mode
                && let NodeKind::Function(body, _) = &stmt.0
                && body.2.is_none()
                && let Some(returns) = self.returns.finished_returns.pop()
                && !returns.types.is_empty()
            {
                self.returns
                    .collected_closures
                    .insert(body_span(body), returns);
            }
        }
        match &(stmt.0) {
            NodeKind::Define(names, exprs, is_global, _) => {
                if *is_global
                    && let Some(set) = self.returns.eff_collect.last_mut()
                    && let Err(e) = set.with(Effect::Mutable)
                {
                    self.err(DukaSemanticError::EffectDenied(e.name().into()), stmt.1);
                }
                // the written annotations are resolved before the values are
                // read, so the declaration below never has to look at them
                // twice
                let declared: Vec<Option<Type>> = names
                    .iter()
                    .map(|(((_, _), attrs, ty), _)| {
                        ty.as_ref()
                            .filter(|_| !attributes::has_declare(attrs))
                            .map(|t| {
                                self.check_type_names(t);
                                self.resolve_type(t)
                            })
                    })
                    .collect();

                let (tys, var_arg) = self.infer_expr_list(&exprs);
                for (idx, (((name, span), attrs, ty), _)) in names.iter().enumerate() {
                    if attributes::has_declare(attrs) {
                        if exprs.get(idx).is_some() {
                            self.err(
                                DukaSemanticError::DeclaredIsNotBuilt(name.as_str().into()),
                                exprs.get(idx).map(|e| e.1).unwrap_or(*span),
                            );
                        }
                        // `@declare` names a value the runtime provides, so the
                        // type it is declared with is the whole of it
                        let declared = match ty {
                            Some(t) => {
                                self.check_type_names(t);
                                self.resolve_type(t)
                            }
                            None => Type::Any,
                        };
                        self.declare(name, *span, declared);
                        continue;
                    }

                    let actual = if let Some(ty) = tys.get(idx) {
                        let cv = exprs.get(idx).and_then(const_value_of);
                        (ty.clone(), cv)
                    } else {
                        // past the slots the call names, the tail says what a
                        // value is if there is one; the sequence may have
                        // stopped before this place, so it may also be nothing
                        match &var_arg {
                            Some(tail) => ((**tail).clone() | Type::Nil, None),
                            None => (Type::Nil, None),
                        }
                    };
                    let declared = declared
                        .get(idx)
                        .cloned()
                        .flatten()
                        .as_ref()
                        .map(|d| Self::fill_generic_args(d, &actual.0));

                    let has_value =
                        exprs.get(idx).is_some() || tys.get(idx).is_some() || var_arg.is_some();

                    if has_value
                        && !self.from_implicit_unknown(exprs.get(idx))
                        && let Some(declared) = &declared
                    {
                        let checked = type_has_pattern(declared)
                            .then(|| pattern_check_actual(exprs.get(idx), &actual.0))
                            .flatten()
                            .unwrap_or_else(|| actual.0.clone());
                        if !self.accepts_value(declared, &checked, actual.1.as_ref()) {
                            let asked_for =
                                ty.as_ref()
                                    .and_then(|desc| desc.span())
                                    .map(|where_written| {
                                        (
                                            "the type it was asked to be is written here".into(),
                                            where_written,
                                        )
                                    });
                            self.err_opt_related(
                                DukaSemanticError::TypeMismatchEqual(
                                    self.display_type(declared),
                                    self.display_type(&actual.0),
                                ),
                                exprs.get(idx).map(|e| e.1).unwrap_or(*span),
                                asked_for,
                            );
                        }
                    }

                    let lowered = class_named(self, name.as_str())
                        .or_else(|| enum_named(self, name.as_str()));
                    match declared.or(lowered) {
                        Some(ty) => {
                            let nil_ok = self.accepts_value(&ty, &Type::Nil, None);
                            let display = self.display_type(&ty);
                            self.declare(name, *span, ty);

                            if !has_value {
                                if nil_ok {
                                    self.establish(name, Type::Nil);
                                } else {
                                    self.err(
                                        DukaSemanticError::DeclaredWithoutValue(
                                            name.as_str().into(),
                                            display,
                                        ),
                                        *span,
                                    );
                                }
                            }
                        }
                        None if self.env.strict.implicit_any
                            && exprs.is_empty()
                            && tys.get(idx).is_none()
                            && var_arg.is_none() =>
                        {
                            self.err(
                                DukaSemanticError::ImplicitAnyValue(name.as_str().into()),
                                *span,
                            );
                            self.tables.implicit_unknown.insert(name.as_str().into());
                            self.declare(name, *span, Type::Unknown);
                        }
                        None => self.declare_inferred(
                            name,
                            *span,
                            actual.0,
                            nil_literal_or_none(exprs.get(idx)),
                        ),
                    }
                }
            }
            NodeKind::Destructing(names, expr, _) => {
                let value = self.infer_expr(&expr);
                if let Destructuring::Variant(path, ..) = names
                    && let TypeKind::Enum {
                        variant: Some(actual),
                        ..
                    } = &(value).kind
                    && let Some(want) = path_last_name(&path)
                    && want != *actual
                {
                    self.err(
                        DukaSemanticError::InvalidEnumVariant(
                            want,
                            format!("cannot destructure variant {actual}"),
                        ),
                        expr.1,
                    );
                }
                self.declare_destructured(&names, &value);
            }
            NodeKind::Assign(targets, exprs) => {
                let (tys, var_arg) = self.infer_expr_list(&exprs);
                for (idx, target) in targets.iter().enumerate() {
                    let actual = if let Some(ty) = tys.get(idx) {
                        let cv = exprs.get(idx).and_then(const_value_of);
                        (ty.clone(), cv)
                    } else {
                        // past the slots the call names, the tail says what a
                        // value is if there is one; the sequence may have
                        // stopped before this place, so it may also be nothing
                        match &var_arg {
                            Some(tail) => ((**tail).clone() | Type::Nil, None),
                            None => (Type::Nil, None),
                        }
                    };
                    if let Path::Base((name, span)) = target {
                        if self.lookup_type(name).is_none() {
                            self.record_global_write(name, *span);
                            self.declare_inferred(
                                name,
                                *span,
                                actual.0,
                                nil_literal_or_none(exprs.get(idx)),
                            );
                            continue;
                        }

                        self.forget(name);
                        self.record_global_write(name, *span);
                    }

                    if let Some((owner, key, key_span)) = assign_target(target) {
                        self.assign_into(
                            owner,
                            key,
                            &actual.0,
                            exprs.get(idx).map(|e| e.1).unwrap_or(key_span),
                        );
                        continue;
                    }

                    if let Path::Base((name, sp)) = target {
                        if let Some(declared) = self.lookup_type(name)
                            && declared.is_readonly().is_some()
                        {
                            self.err(
                                DukaSemanticError::AssignReadonlyValue(
                                    name.clone().into_boxed_str(),
                                ),
                                *sp,
                            );
                            continue;
                        }
                        // A constant is refused before anything is written; for
                        // any other name the write is checked against the type
                        // the checker holds, which is the one scope-correct
                        // answer -- the symbol table it was asked of resolves
                        // from the outer scope and knows no parameter.
                        if self.is_const_symbol(name) == Some(true) {
                            self.err(
                                DukaSemanticError::AssignReadonlyValue(
                                    name.clone().into_boxed_str(),
                                ),
                                *sp,
                            );
                            continue;
                        }

                        let accepted = match self.lookup_type(name) {
                            Some(declared) => {
                                let checked = type_has_pattern(&declared)
                                    .then(|| pattern_check_actual(exprs.get(idx), &actual.0))
                                    .flatten()
                                    .unwrap_or_else(|| actual.0.clone());
                                if !self.from_implicit_unknown(exprs.get(idx))
                                    && !self.accepts_value(&declared, &checked, actual.1.as_ref())
                                {
                                    self.err(
                                        DukaSemanticError::TypeMismatchAssign(
                                            self.display_type(&actual.0),
                                            self.display_type(&declared),
                                        ),
                                        exprs.get(idx).map(|e| e.1).unwrap_or(*sp),
                                    );
                                    false
                                } else {
                                    true
                                }
                            }
                            None => false,
                        };
                        // the value now is what was written, metatable and all:
                        // `z = {a = false}` ends the `__len` `z` used to have.
                        // A `nil` is a value too, and the branches of an `if`
                        // have to be joined from what each one left behind.
                        if accepted {
                            self.establish(name, actual.0.clone());
                        }
                    }
                }
            }
            NodeKind::Return(items, ..) => {
                if self.returns.collect_mode {
                    let (collected, _) = self.infer_expr_list(&items);
                    if let Some(buf) = self.returns.ret_collect.last_mut() {
                        buf.merge(&collected);
                    }
                }
                let ret = self.scopes.ret_stack.last().cloned().flatten();

                // if ret.is_none() -> void

                let (tys, var_arg_get) = self.infer_expr_list(&items);
                if let Some((fixeds, var_arg)) = ret {
                    if tys.len() < fixeds.len() && var_arg_get.is_none() {
                        self.err(
                            DukaSemanticError::TypeMismatchReturn(
                                fixeds
                                    .iter()
                                    .map(|f| f.to_string())
                                    .chain(var_arg.is_some().then(|| "...".to_owned()))
                                    .collect::<Vec<_>>()
                                    .join(", "),
                                format!("{} values", tys.len()),
                            ),
                            stmt.1,
                        );
                    }
                    for (idx, ty) in tys.into_iter().enumerate() {
                        let cv = items.get(idx).and_then(const_value_of);
                        let expected = match fixeds.get(idx).cloned() {
                            Some(t) => t,
                            // past the named slots, the tail says what a value
                            // is; with no tail there is nowhere for it to go
                            None => match &var_arg {
                                Some(tail) => (**tail).clone(),
                                None => break,
                            },
                        };

                        if mentions_param(&expected) {
                            self.generic_return_rejected(&expected, &ty, stmt.1);
                            continue;
                        }

                        let checked = type_has_pattern(&expected)
                            .then(|| pattern_check_actual(items.get(idx), &ty))
                            .flatten()
                            .unwrap_or_else(|| ty.clone());

                        if !self.from_implicit_unknown(items.get(idx))
                            && !self.accepts_value(&expected, &checked, cv.as_ref())
                        {
                            self.err(
                                DukaSemanticError::TypeMismatchReturn(
                                    self.display_type(&expected),
                                    self.display_type(&ty),
                                ),
                                items.get(idx).map(|e| e.1).unwrap_or(stmt.1),
                            );
                        }
                    }
                }
            }
            NodeKind::FunctionDecl(path, attrs, body, _) => {
                if attributes::has_declare(&attrs)
                    && let Some(r) = body.2.as_ref()
                {
                    let declared = r.span;
                    self.out.errors.retain(|e| {
                        !matches!(
                            e.kind,
                            DukaErrorKind::Semantic(DukaSemanticError::NotAllReturn)
                        ) || e.span != declared
                    });
                }
                if let Path::Base((name, span)) = path {
                    self.scopes.types.push(HashMap::new());
                    self.scopes.facts.push(HashMap::new());
                    for TypeParam((ty_par, par_span), ..) in body.1.iter() {
                        self.declare(
                            ty_par,
                            *par_span,
                            Type::Param(ty_par.clone().into_boxed_str()),
                        );
                    }
                    self.run_where(
                        &body.3,
                        &body
                            .1
                            .iter()
                            .map(|TypeParam((n, _), ..)| n.clone().into_boxed_str())
                            .collect::<Vec<_>>(),
                    );
                    let bounds = body
                        .1
                        .iter()
                        .map(|TypeParam((_, _), bound, ..)| {
                            bound.as_ref().map(|b| self.resolve_type(b))
                        })
                        .collect::<Box<[_]>>();
                    let binds = body
                        .3
                        .iter()
                        .filter_map(|clause| match clause {
                            WhereClause::Bind(names, value, _) => {
                                Some((names.clone(), self.resolve_type(value)))
                            }
                            _ => None,
                        })
                        .collect::<Box<[_]>>();

                    let ensure = Self::ensure_of(&body);
                    if !body.1.is_empty() || !body.3.is_empty() || ensure.is_some() {
                        self.tables.generic_fns.insert(
                            name.clone().into_boxed_str(),
                            GenericDecl {
                                params: body.1.clone(),
                                bounds,
                                binds,
                                constraints: body.3.clone(),
                                ensure,
                                returns: body.2.clone(),
                            },
                        );
                    }

                    let self_ctx = self
                        .env
                        .method_owner
                        .get(&objects::func_body_span(body))
                        .copied()
                        .map(|(id, _)| self.object_type_with_params(id));
                    if let Some(t) = self_ctx.clone() {
                        self.scopes.self_ctx_stack.push(Some(t));
                    }
                    let mut ty = match &body.2 {
                        Some(_) => self.fn_type_ret(&body, &attrs, None),
                        None => {
                            let inferred =
                                self.returns.inferred_returns.get(name.as_str()).cloned();
                            match inferred {
                                Some(r) => self.fn_type_ret(&body, &attrs, Some(&r)),
                                None => self.fn_type_ret(&body, &attrs, None),
                            }
                        }
                    };
                    if self_ctx.is_some() {
                        self.scopes.self_ctx_stack.pop();
                    }
                    self.merge_inferred_effects(&mut ty, body_span(&body));
                    self.scopes.facts.pop();
                    self.scopes.types.pop();

                    if attributes::has_declare(&attrs) && !body.4.0.is_empty() {
                        self.err(
                            DukaSemanticError::DeclaredIsNotBuilt(name.as_str().into()),
                            body_span(&body),
                        );
                    }
                    self.declare(&name, *span, ty);
                }
                // A reified parameter is available at runtime through a hidden
                // parameter, whatever the function is -- a method or a variant
                // constructor as much as a plain one.
                if !self.returns.collect_mode && !body.has_var_arg() {
                    let names: Vec<Box<str>> = body
                        .1
                        .iter()
                        .filter(|TypeParam(_, _, _, mode, behavior)| {
                            *behavior == TypeParamBehavior::Reified && *mode == TypeParamMode::Fixed
                        })
                        .map(|TypeParam((n, _), ..)| {
                            format!("{REIFIED_PARAM_PREFIX}{n}").into_boxed_str()
                        })
                        .collect();
                    if !names.is_empty() {
                        self.rewrites.push_reified_params(stmt, names.into());
                    }
                }
                if self.returns.collect_mode
                    && let Some(returns) = self.returns.finished_returns.pop()
                    && let Path::Base((name, _)) = path
                    && body.2.is_none()
                    && !returns.types.is_empty()
                {
                    self.returns
                        .collected_returns
                        .insert(name.clone().into_boxed_str(), returns);
                }
            }
            NodeKind::Expr(expr) => {
                self.infer_expr(&expr);
            }
            NodeKind::TypeAlias((name, span), ty) => {
                if let Some(frame) = self.scopes.types.last_mut() {
                    frame.remove(name.0.0.as_str());
                }

                let resolved = self.resolve_type(&ty);
                let display = self.resolve_userdata_display(&ty).unwrap_or_else(|| {
                    if resolved == Type::Any || resolved == Type::Function(None) {
                        self.resolve_display(&ty)
                            .unwrap_or_else(|| resolved.to_string())
                    } else {
                        resolved.to_string()
                    }
                });

                if !self.returns.collect_mode {
                    let id = self.env.viewer.table().symbol_at_span(*span).map(|s| s.id);
                    self.tables.backfills.push((
                        id,
                        *span,
                        display.into_boxed_str(),
                        Some(resolved),
                    ));
                }
            }
            NodeKind::TypeFunction((_, span), params, _) => {
                if !self.returns.collect_mode {
                    let id = self.env.viewer.table().symbol_at_span(*span).map(|s| s.id);
                    self.tables.backfills.push((
                        id,
                        *span,
                        format!(
                            "function({})",
                            std::iter::repeat_n("type", params.len())
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                        .into_boxed_str(),
                        None,
                    ));
                }
            }
            NodeKind::Call(callee, args) => {
                if !self.tables.pipe_operands.contains(&stmt.1)
                    && let Node(NodeKind::Access(path), span) = &**callee
                {
                    if let Some(rewritten) = self.is_rewrite(stmt, path, args) {
                        if !self.returns.collect_mode {
                            self.rewrite(stmt, rewritten);
                        }
                        return;
                    }

                    if let Some(rewritten) = self.reify_rewrite(stmt, path, args) {
                        if !self.returns.collect_mode {
                            self.rewrite(stmt, rewritten);
                        }
                        return;
                    }

                    if !self.returns.collect_mode
                        && let Some((targ, _)) = reflect_of_parts(path)
                    {
                        if let Some(hidden) = self.reified_name(targ) {
                            // A reified parameter is carried by the call as a
                            // dictionary, so the reflection reads that instead
                            // of describing an erased parameter. A call that
                            // did not carry one (a method call today) reads
                            // `nil`, and falls back to the description of
                            // `any` rather than crashing on a nil table.
                            let fallback = reflect_desc(&Type::Any);
                            self.rewrite(
                                stmt,
                                NodeKind::Binary(
                                    Box::new(Node(
                                        NodeKind::Access(Box::new(Path::Base((
                                            hidden.to_string(),
                                            stmt.1,
                                        )))),
                                        stmt.1,
                                    )),
                                    Box::new(Node(fallback, stmt.1)),
                                    BinOp::Or,
                                ),
                            );
                        } else {
                            // The answer is deferred: the post-adapter computes
                            // it after every scope and type has been analysed.
                            let ty = self.resolve_type(targ);
                            self.rewrites.push_reflect(stmt, ty);
                        }
                        return;
                    }

                    self.infer_call(&path, *span, &args);

                    if !self.returns.collect_mode
                        && let Some((pad, types)) = self
                            .tables
                            .reified_calls
                            .iter()
                            .find(|(at, _, _)| *at == span.cover(path.get_span()))
                            .map(|(_, pad, types)| (*pad, types.clone()))
                    {
                        // The callee declared reified parameters: what this call
                        // solved them to is appended as dictionaries once the
                        // whole analysis is done.
                        self.rewrites.push_reified_args(stmt, pad, types);
                    }

                    if let Path::Base((name, _)) = path.as_ref()
                        && name == cpar::ASSERT
                        && let Some(cond) = args.first()
                    {
                        let saved = std::mem::take(&mut self.out.errors);
                        let facts = self.condition_facts(cond, true);
                        self.out.errors = saved;
                        for c in facts {
                            self.apply(&c);
                        }
                    }
                }
            }
            NodeKind::Export(inner) => {
                for (name, _) in exported_names(&inner.0) {
                    let ty = self
                        .lookup_type(&name)
                        .or_else(|| self.object_id_of(&name).map(|id| self.object_of(id)))
                        .or_else(|| enum_named(self, &name));
                    if let Some(ty) = ty {
                        if let Some(attribute) = self
                            .env
                            .viewer
                            .lookup_anywhere(&name)
                            .map(|sym| sym.attributes.clone())
                        {
                            self.out.export_attributes.insert(name.clone(), attribute);
                        }
                        self.out.export_members.insert(name, ty);
                    }
                }
            }
            NodeKind::Table(fields) => {
                for field in fields {
                    let (val, ty) = match field {
                        Field::KeyValue(_, val, Some(ty)) => (val, ty),
                        Field::NameValue(_, val, Some(ty)) => (val, ty),
                        _ => continue,
                    };

                    let got = self.infer_expr(&val);
                    let span = val.1;
                    self.check_type_names(&ty);
                    let declared = self.resolve_type(&ty);
                    if !declared.accepts(&got) {
                        self.err(
                            DukaSemanticError::TypeMismatchEqual(
                                self.display_type(&declared),
                                self.display_type(&got),
                            ),
                            span,
                        );
                    }
                }
            }
            _ => {}
        }

        match &stmt.0 {
            NodeKind::Unary(e, op) => {
                if let UnOp::BitNot = op
                    && let Node(NodeKind::Literal(ConstValue::Float(_)), span) = &**e
                {
                    self.err(
                        DukaSemanticError::TypeMismatchEqual(
                            Type::Int.to_string(),
                            Type::Float.to_string(),
                        ),
                        *span,
                    );
                }
            }
            NodeKind::Binary(a, b, op) => {
                if matches!(
                    op,
                    BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::ShiftL | BinOp::ShiftR
                ) {
                    let both_literal =
                        matches!(a.0, NodeKind::Literal(_)) && matches!(b.0, NodeKind::Literal(_));
                    if both_literal {
                        for operand in [a.as_ref(), b.as_ref()] {
                            if matches!(operand.0, NodeKind::Literal(ConstValue::Float(_))) {
                                self.err(
                                    DukaSemanticError::TypeMismatchEqual(
                                        Type::Int.to_string(),
                                        Type::Float.to_string(),
                                    ),
                                    operand.1,
                                );
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn visit_func_block(&mut self, block: &FuncBody, enter: bool) {
        if enter {
            // `Self` names the class the method was declared on, for a static
            // method too. A closure nested in a body inherits it.
            let owner = self
                .env
                .method_owner
                .get(&objects::func_body_span(block))
                .copied();
            let self_ctx = owner
                .map(|(id, _)| self.object_type_with_params(id))
                .or_else(|| self.current_self());
            self.scopes.self_ctx_stack.push(self_ctx);
            // The body is walked before the statement that declares its own
            // function, so the name it is declared under is put in scope here:
            // a recursive call has to find the signature being walked.
            if let Some((name, name_span, ty)) =
                self.seeds.seed_self.get(&body_span(block)).cloned()
            {
                self.declare(&name, name_span, ty);
            }
            let mut reified = vec![];
            for TypeParam((name, span), bound, _, mode, behavior) in block.1.iter() {
                self.declare(name, *span, Type::Param(name.clone().into_boxed_str()));
                // The bound goes into the parameter's own frame, under a name nothing can
                // collide with. The frame is what scopes it.
                if let Some(bound) = bound {
                    let bound = self.resolve_type(bound);
                    self.declare(&bound_key(name), *span, bound);
                }
                if *behavior == TypeParamBehavior::Reified {
                    if *mode == TypeParamMode::Pack {
                        self.err(
                            DukaSemanticError::InvalidUsage(
                                cpar::REIFIED.into(),
                                "a reified parameter takes one type, not a pack".to_owned(),
                            ),
                            *span,
                        );
                    } else if block.has_var_arg() {
                        // The dictionary is appended after the arguments, so a
                        // vararg would collect it as one of its own values.
                        self.err(
                            DukaSemanticError::InvalidUsage(
                                cpar::REIFIED.into(),
                                "a reified parameter cannot be combined with a vararg parameter"
                                    .to_owned(),
                            ),
                            *span,
                        );
                    } else {
                        reified.push(name.clone().into_boxed_str());
                    }
                }
            }
            self.tables.reified_frames.push(reified);

            for clause in &block.3 {
                match clause {
                    WhereClause::Bind(names, value, _) => {
                        let ty = self.resolve_type(value);
                        for bind in destructuring::bind(names, &ty) {
                            if let destructuring::Bind::Named(name, found) = bind {
                                self.declare(&name.0, name.1, found.unwrap_or_else(|| ty.clone()));
                            }
                        }
                    }
                    // A concept's outputs are known only once the call solves
                    // its arguments, so the body reads them as `any`. The call
                    // re-evaluates the clause with the solved types; the name is
                    // still in scope here so the body can be read at all.
                    WhereClause::Match(names, ..) => {
                        for name in destructuring::names(names) {
                            self.declare(&name.0, name.1, Type::Any);
                        }
                    }
                    WhereClause::Bound(..) | WhereClause::Require(..) => {}
                }
            }
            let ret = block.2.as_ref().and_then(|r| {
                let tys: Vec<Type> = if r.ensure.is_some() && r.tys.is_empty() {
                    vec![Type::Bool]
                } else {
                    r.tys.iter().map(|t| self.resolve_type(t)).collect()
                };

                if (tys.is_empty() || matches!(tys.as_slice(), [t] if t.kind == TypeKind::Never))
                    && !r.var_arg
                {
                    None
                } else {
                    if !block.4.always_returns() {
                        self.err(DukaSemanticError::NotAllReturn, r.span);
                    }
                    let tail = r
                        .var_arg_bind
                        .as_ref()
                        .and_then(|(name, _)| Type::from_keyword(name.as_str()))
                        .unwrap_or(Type::Any);
                    Some((tys, r.var_arg.then(|| Box::new(tail))))
                }
            });

            self.scopes.ret_stack.push(ret);
            self.scopes.where_stack.push(block.3.clone());
            self.declare_params(block);
            if let Some((id, false)) = owner {
                let ty = self.object_type_with_params(id);
                self.declare("self", Span::EMPTY, ty);
            }
            // a promise made about a name of the caller's is not about any name
            // of this body's, so nothing pending goes in with it
            self.tables.pending.clear();
            if self.returns.collect_mode {
                self.returns.ret_collect.push(InferredReturns::default());
                self.returns.eff_collect.push(EffectSet::default());
            } else {
                // the main walk checks as it goes: the collector already knows
                // what this project will not allow
                let root = self.effect_root();
                self.returns.eff_collect.push(root);
            }
        } else {
            if self.returns.collect_mode {
                let collected = self.returns.ret_collect.pop().unwrap_or_default();
                self.returns.finished_returns.push(collected);
                // keyed here rather than by the statement that happens to hold
                // the body: a closure passed as an argument is never one of
                // those, and its effects still have to be recorded
                let eff = self.returns.eff_collect.pop().unwrap_or_default();
                self.returns.collected_effects.insert(body_span(block), eff);
            } else {
                self.returns.eff_collect.pop();
            }
            self.scopes.ret_stack.pop();
            self.scopes.where_stack.pop();
            self.scopes.self_ctx_stack.pop();
            self.tables.reified_frames.pop();
        }
    }

    fn visit_block(&mut self, enter: bool) {
        if enter {
            self.scopes.types.push(HashMap::new());
            self.scopes.facts.push(HashMap::new());
            self.env.viewer.enter();
        } else {
            self.env.viewer.exit();
            self.scopes.facts.pop();
            self.scopes.types.pop();
        }
    }

    fn visit_do_stmt_block(&mut self, kind: &NodeKind, enter: bool) {
        if enter {
            return;
        }
        let NodeKind::Do(block, _, label) = kind else {
            return;
        };
        if self.returns.collect_mode {
            let tys = break_types_of(self, block, label.as_ref().map(|n| n.0.as_str()));
            self.returns.collected_do_values.insert(do_span(block), tys);
        }
    }
}

impl TypeCheckerCtx<'_> {
    #[inline(always)]
    fn feature_enabled(&self, name: &str) -> bool {
        self.env
            .features
            .as_ref()
            .is_none_or(|f| f.is_enabled(name))
    }

    #[inline(always)]
    fn infer_expr(&mut self, Node(kind, span): &Expr) -> Type {
        self.infer_expr_kind(kind, *span)
    }

    fn infer_expr_list(&mut self, list: &[Expr]) -> Multi {
        let mut res = vec![];
        let mut va = None;
        if let Some((last, rest)) = list.split_last() {
            for e in rest {
                res.push(self.infer_expr_kind(&e.0, e.1));
            }
            let (mut ts, var_arg) = self.infer_expr_kind_multi(&last.0, last.1);
            res.append(&mut ts);
            va = var_arg;
        }
        (res, va)
    }

    fn infer_expr_kind_multi(&mut self, kind: &NodeKind, span: Span) -> Multi {
        match kind {
            NodeKind::VarArg => (vec![], Some(Box::new(Type::Any))),
            NodeKind::Call(callee, args) => {
                if let Node(NodeKind::Access(path), span) = &**callee
                    && let Some(a) = self.infer_call(path, *span, args)
                {
                    return a;
                }
                // a callee that is itself a call (`f()()`) is not a path, so it
                // is asked what it evaluates to rather than what it names
                if !matches!(callee.0, NodeKind::Access(_))
                    && let Some(a) = self.infer_call(&Path::Expr(callee.clone()), callee.1, args)
                {
                    return a;
                }
                (vec![Type::Any], Some(Box::new(Type::Any)))
            }
            // a `do` is worth several values when its `break` carries them, so
            // it answers as a tuple rather than as one type
            NodeKind::Do(block, _, label) => (
                do_value(self, block, label.as_ref().map(|n| n.0.as_str())),
                None,
            ),
            NodeKind::While(..) | NodeKind::ForNumeric(..) | NodeKind::ForGeneric(..) => {
                let mut tys = loop_value(self, kind);
                if tys.is_empty() {
                    tys.push(Type::Never);
                }
                (tys, None)
            }
            ek => (vec![self.infer_expr_kind(ek, span)], None),
        }
    }

    fn infer_expr_kind(&mut self, kind: &NodeKind, span: Span) -> Type {
        match kind {
            NodeKind::Literal(lit) => lit.type_of(),
            NodeKind::Do(block, _, label) => {
                let mut tys = do_value(self, &block, label.as_ref().map(|n| n.0.as_str()));
                match tys.len() {
                    0 => Type::Nil,
                    1 => tys.swap_remove(0),
                    _ => Type::TypeTuple(tys, None),
                }
            }
            NodeKind::While(..) | NodeKind::ForNumeric(..) | NodeKind::ForGeneric(..) => {
                let mut tys = loop_value(self, kind);
                match tys.len() {
                    0 => Type::Never,
                    1 => tys.swap_remove(0),
                    _ => Type::TypeTuple(tys, None),
                }
            }
            NodeKind::Table(fields) => {
                if fields.is_empty() {
                    return Type::Table(None, None, None);
                }
                if !fields.iter().all(|f| matches!(f, Field::Value(_))) {
                    let mut vec = vec![];
                    for f in fields {
                        match f {
                            Field::NameValue(n, _, Some(ty)) => {
                                self.check_type_names(&ty);
                                let e = self.resolve_type(&ty);
                                vec.push((
                                    ConstValue::String(n.0.as_bytes().to_vec().into_boxed_slice()),
                                    Box::new(e),
                                ))
                            }
                            Field::NameValue(n, v, None) => {
                                let e = self.infer_expr_kind(&v.0, v.1);
                                vec.push((
                                    ConstValue::String(n.0.as_bytes().to_vec().into_boxed_slice()),
                                    Box::new(e),
                                ))
                            }
                            _ => return Type::Table(None, None, None),
                        }
                    }
                    return Type::TypeTable(vec, None);
                }
                let last = fields.len().saturating_sub(1);
                let mut elems = vec![];
                for (idx, f) in fields.iter().enumerate() {
                    let Field::Value(e) = f else { continue };
                    if idx == last {
                        let (mut ts, _) = self.infer_expr_kind_multi(&e.0, e.1);
                        elems.append(&mut ts);
                    } else {
                        elems.push(self.infer_expr(e));
                    }
                }
                Type::TypeTuple(elems, None)
            }
            NodeKind::Array(items) => {
                let (elems, rest) = self.infer_expr_list(&items);
                Type::TypeTuple(elems, rest)
            }
            NodeKind::Function(body, attrs) => {
                // a closure has no name to key its inferred returns on, so they
                // are held by where it was written
                let inferred = self
                    .returns
                    .inferred_closures
                    .get(&body_span(&body))
                    .cloned();
                let mut ft = self.fn_type_ret(&body, &attrs, inferred.as_ref());
                if !matches!(ft.kind, TypeKind::Function(Some(_))) {
                    return Type::Any;
                }
                self.merge_inferred_effects(&mut ft, body_span(&body));
                ft
            }
            NodeKind::Access(path) => self.infer_access(&path),
            // An `if` in expression position -- the shape a `match` desugars
            // into -- answers with what its branches hand back: each block's
            // trailing expression, joined.
            NodeKind::If(if_) => self.infer_if_expr(&if_),
            NodeKind::Call(callee, args) => match &**callee {
                Node(NodeKind::Access(path), span) => match self.infer_call(&path, *span, &args) {
                    Some((a, Some(_))) if a.is_empty() => Type::Any,
                    Some((v, _)) => v.into_iter().next().unwrap_or(Type::Nil),
                    None => Type::Never,
                },
                // a callee that is itself a call (`f()()`) is not a path, so it
                // is asked what it evaluates to rather than what it names
                _ => match self.infer_call(&Path::Expr(callee.clone()), callee.1, &args) {
                    Some((a, Some(_))) if a.is_empty() => Type::Any,
                    Some((v, _)) => v.into_iter().next().unwrap_or(Type::Nil),
                    None => Type::Any,
                },
            },
            NodeKind::Unary(e, op) => {
                let ty = self.infer_expr(&e);
                match &(op) {
                    UnOp::Minus => {
                        if let Some(p) = ty.pattern()
                            && matches!(&p.base.kind, TypeKind::Int | TypeKind::Float)
                        {
                            negate_pattern(&p).unwrap_or_else(|| p.base.clone())
                        } else {
                            match &(ty).kind {
                                TypeKind::Int | TypeKind::Float => ty,
                                TypeKind::Unknown => Type::Unknown,
                                other => self
                                    .meta_result(
                                        &DukaType::new(other.clone()),
                                        MetaMethod::Unm.name(),
                                        span,
                                    )
                                    .unwrap_or_else(|| {
                                        operator_fallback(&[&DukaType::new(other.clone())])
                                    }),
                            }
                        }
                    }
                    UnOp::Length => match &(ty).kind {
                        TypeKind::String => Type::Int,
                        TypeKind::Unknown => Type::Unknown,
                        other => match self.meta_result(
                            &DukaType::new(other.clone()),
                            MetaMethod::Len.name(),
                            span,
                        ) {
                            // a length is a count: a `__len` that names no return
                            // still hands the operator one
                            Some(ty) if ty.kind == TypeKind::Any => Type::Int,
                            Some(ty) => ty,
                            None => operator_fallback(&[&DukaType::new(other.clone())]),
                        },
                    },
                    UnOp::Not => match &ty.kind {
                        TypeKind::Bool | TypeKind::Unknown => Type::Bool,
                        _ => Type::Any,
                    },
                    UnOp::BitNot => match &(ty).kind {
                        TypeKind::Int | TypeKind::Bool => ty,
                        TypeKind::Enum { .. } if self.is_flags_enum(&ty) => ty,
                        TypeKind::Unknown => Type::Unknown,
                        other => self
                            .meta_result(
                                &DukaType::new(other.clone()),
                                MetaMethod::BNot.name(),
                                span,
                            )
                            .unwrap_or_else(|| operator_fallback(&[&DukaType::new(other.clone())])),
                    },
                }
            }
            NodeKind::Binary(a, b, op) => match &(op) {
                BinOp::Concat => {
                    let lt = self.infer_expr(&a);
                    let rt = self.infer_expr(&b);
                    if matches!(lt.kind, TypeKind::Unknown) || matches!(rt.kind, TypeKind::Unknown)
                    {
                        return Type::Unknown;
                    }
                    self.meta_binary(&lt, &rt, MetaMethod::Concat.name(), span)
                        .unwrap_or(Type::String)
                }
                BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::ShiftL | BinOp::ShiftR => {
                    let lt = self.infer_expr(&a);
                    let rt = self.infer_expr(&b);
                    match (&lt.kind, &rt.kind) {
                        (TypeKind::Int, TypeKind::Int) => Type::Int,
                        (TypeKind::Bool, TypeKind::Bool) => Type::Bool,
                        (TypeKind::Enum { .. }, TypeKind::Enum { .. })
                            if self.is_flags_enum(&lt) && self.is_flags_enum(&rt) =>
                        {
                            lt.clone()
                        }
                        // a bit operator cannot read bits off `unknown`
                        (TypeKind::Unknown, _) | (_, TypeKind::Unknown) => Type::Unknown,
                        _ => self
                            .meta_binary(&lt, &rt, binop_metamethod(&op).unwrap_or(""), span)
                            .unwrap_or(Type::Any),
                    }
                }
                BinOp::Add
                | BinOp::Sub
                | BinOp::Multiply
                | BinOp::Divide
                | BinOp::IDivide
                | BinOp::Mod
                | BinOp::Pow => {
                    let lt = self.infer_expr(&a);
                    let rt = self.infer_expr(&b);
                    let right_cv = const_value_of(&b);
                    let left_cv = const_value_of(&a);
                    self.numeric_binary(&op, &lt, &rt, b.1, left_cv.as_ref(), right_cv.as_ref())
                }
                BinOp::Pipeline(_) | BinOp::PipelineL => match op {
                    BinOp::Pipeline(_) => self.infer_pipe_fold(&b, &a, &op),
                    _ => self.infer_pipe_fold(&a, &b, &op),
                },
                _ => Type::Bool,
            },
            _ => Type::Any,
        }
    }

    /// The value an `if` read as an expression answers with: the union of
    /// what each branch hands back.
    ///
    /// A branch hands back its trailing expression; a branch that leaves (a
    /// `return`, or nothing written after it) contributes nothing, and when
    /// there is no `else` the condition falling through is a `nil`.
    fn infer_if_expr(&mut self, if_: &If) -> Type {
        // Reading a branch's value walks its statements again, this time
        // without the condition's facts: they belonged to the frame the
        // ordinary walk popped. What those statements say has already been
        // reported there, so this second reading only contributes types.
        let saved_errors = std::mem::take(&mut self.out.errors);
        let saved_reported = std::mem::take(&mut self.out.reported_unknown_types);
        let mut parts = vec![];
        for clause in std::iter::once(&if_.0).chain(if_.1.iter()) {
            self.visit_block(true);
            // What the condition proves has to be re-established for this
            // second reading: the frame that held it was popped with the walk.
            for c in self.condition_facts(&clause.1, true) {
                self.apply(&c);
            }
            let ty = self.infer_branch_value(&clause.0);
            self.visit_block(false);
            parts.push(ty);
        }
        match &if_.2 {
            Some(els) => {
                self.visit_block(true);
                for clause in std::iter::once(&if_.0).chain(if_.1.iter()) {
                    for c in self.condition_facts(&clause.1, false) {
                        self.apply(&c);
                    }
                }
                let ty = self.infer_branch_value(els);
                self.visit_block(false);
                parts.push(ty);
            }
            None => parts.push(Type::Nil),
        }
        self.out.errors = saved_errors;
        self.out.reported_unknown_types = saved_reported;
        parts.retain(|t| *t != Type::Never);
        if parts.is_empty() {
            Type::Never
        } else {
            Type::from_union_kept(parts)
        }
    }

    fn fill_generic_args(declared: &Type, actual: &Type) -> Type {
        match (&declared.kind, &actual.kind) {
            (
                TypeKind::Enum {
                    id,
                    name,
                    args,
                    module,
                    variant,
                },
                TypeKind::Enum {
                    id: aid,
                    args: aargs,
                    module: amodule,
                    ..
                },
            ) if id == aid && module == amodule && args.iter().all(|a| a.is_top()) => {
                DukaType::new(TypeKind::Enum {
                    id: *id,
                    name: name.clone(),
                    args: aargs.clone(),
                    module: module.clone(),
                    variant: variant.clone(),
                })
            }
            (
                TypeKind::Object {
                    id,
                    name,
                    base,
                    args,
                    module,
                    mt,
                },
                TypeKind::Object {
                    id: aid,
                    args: aargs,
                    module: amodule,
                    ..
                },
            ) if id == aid && module == amodule && args.iter().all(|a| a.is_top()) => {
                DukaType::new(TypeKind::Object {
                    id: *id,
                    name: name.clone(),
                    base: *base,
                    args: aargs.clone(),
                    module: module.clone(),
                    mt: mt.clone(),
                })
            }
            _ => declared.clone(),
        }
    }

    fn infer_branch_value(&mut self, block: &Block) -> Type {
        // The statements before the value declare the names the value reads.
        // In an expression-position `if`/`match` they have not been walked yet,
        // so their types have to be established before the trailing value is
        // inferred.
        if block.0.len() > 1 {
            for stmt in &block.0[..block.0.len() - 1] {
                stmt.visit(self);
            }
        }
        match block.0.last() {
            Some(Node(NodeKind::Expr(e), _)) => self.infer_expr(e),
            Some(Node(NodeKind::Return(values, _), _)) => values
                .first()
                .map(|e| self.infer_expr(e))
                .unwrap_or(Type::Nil),
            Some(Node(NodeKind::Do(inner, ..), _)) => self.infer_branch_value(inner),
            _ => Type::Never,
        }
    }

    #[inline]
    fn object_id_of(&self, name: &str) -> Option<ObjectId> {
        self.env
            .viewer
            .lookup_anywhere(name)
            .and_then(|sym| match &sym.symbol_type {
                SymbolType::ObjectClass(id) => Some(*id),
                _ => None,
            })
    }

    /// The class a type names, wherever it was declared.
    ///
    /// A class that crossed a `require` carries the module it lives in, and its
    /// id is an index into *that* module's table rather than into this file's.
    /// Both tables are numbered from zero, so answering out of the wrong one
    /// would be a plausible-looking wrong class rather than a failure -- which is
    /// why the answer is looked up by where the class was declared and not by
    /// where the type was read.
    #[inline]
    fn object_class(&self, ty: &Type) -> Option<&ObjectType> {
        let TypeKind::Object { id, module, .. } = &(ty).kind else {
            return None;
        };
        match module {
            None => self.env.objects.get(*id),
            Some(key) => self
                .env
                .modules
                .get(key.as_ref())
                .and_then(|m| m.analysis.objects.get(*id)),
        }
    }

    /// A class id read in the table `recv`'s class was declared in.
    fn class_by_id(&self, recv: &Type, id: ObjectId) -> Option<&ObjectType> {
        let TypeKind::Object { module, .. } = &(recv).kind else {
            return None;
        };
        match module {
            None => self.env.objects.get(id),
            Some(key) => self
                .env
                .modules
                .get(key.as_ref())
                .and_then(|m| m.analysis.objects.get(id)),
        }
    }

    /// A member of the class, its bases included, with the class that declared
    /// it. `Self` in the member's annotation means the declaring class.
    fn class_member_owner(&self, recv: &Type, name: &str) -> Option<(TypeDesc, Type)> {
        let TypeKind::Object {
            id: start,
            args,
            module,
            ..
        } = &(recv).kind
        else {
            return None;
        };
        let mut id = *start;
        let mut class = self.object_class(recv);
        while let Some(c) = class {
            if let Some(m) = c.members.iter().find(|m| m.name.as_ref() == name) {
                let self_ty = TypeKind::Object {
                    id,
                    name: c.name.clone(),
                    base: c.base,
                    args: if id == *start && !args.is_empty() {
                        args.clone()
                    } else {
                        c.type_params
                            .iter()
                            .map(|p| Type::Param(p.name.clone()))
                            .collect()
                    },
                    module: module.clone(),
                    mt: None,
                };
                return Some((m.ty.clone(), DukaType::new(self_ty.clone())));
            }
            class = match c.base {
                Some(base) => {
                    id = base;
                    self.class_by_id(recv, base)
                }
                None => None,
            };
        }
        None
    }

    /// The object a type names, or the one a union offers.
    ///
    /// An annotation is nilable by default, so the type of an instance is
    /// `Point?` and the class is inside the union rather than being the type
    /// itself. A class that cannot be resolved answers nothing: a type naming a
    /// module that is not loaded is not a class here, and saying so is better
    /// than a method lookup that quietly finds nothing.
    fn object_of_type(&self, ty: &Type) -> Option<Type> {
        let found = match &(ty).kind {
            TypeKind::Object { .. } => Some(ty.clone()),
            TypeKind::Union(ts) => ts.iter().find_map(|t| self.object_of_type(t)),
            _ => None,
        }?;
        self.object_class(&found).is_some().then_some(found)
    }

    #[inline]
    fn receiver_object(&mut self, path: &Path) -> Option<Type> {
        match path {
            Path::Base((name, _)) => {
                if let Some(obj) = self
                    .lookup_type(name)
                    .and_then(|ty| self.object_of_type(&ty))
                {
                    return Some(obj);
                }
                self.object_id_of(name).map(|id| self.object_of(id))
            }
            _ => {
                // resolve the chain by type, `a.b:c()` looks `c` up on the type
                // of `a.b` instead of on the root of the chain
                let ty = self.type_of_path(path);
                self.object_of_type(&ty)
            }
        }
    }

    #[inline]
    fn object_of(&self, id: ObjectId) -> Type {
        let obj = &self.env.objects[id];
        DukaType::new(TypeKind::Object {
            id,
            name: obj.name.clone(),
            base: obj.base,
            args: [].into(),
            module: self.env.module.clone(),
            mt: None,
        })
    }

    /// The class a method body is written in, with its own type parameters as
    /// parameters: `Self` inside a body is the class applied to the parameters
    /// the body is generic over.
    fn object_type_with_params(&self, id: ObjectId) -> Type {
        let obj = &self.env.objects[id];
        DukaType::new(TypeKind::Object {
            id,
            name: obj.name.clone(),
            base: obj.base,
            args: obj
                .type_params
                .iter()
                .map(|p| Type::Param(p.name.clone()))
                .collect(),
            module: self.env.module.clone(),
            mt: None,
        })
    }

    #[inline]
    fn return_type_of(&self, sig: &FunctionType) -> Option<Multi> {
        match (sig.returns.len(), &sig.return_var_arg) {
            (0, None) => None,
            (0, Some(t)) => Some((vec![], Some(t.clone()))),
            _ => Some((sig.returns.clone().into_vec(), sig.return_var_arg.clone())),
        }
    }

    #[inline]
    fn find_method(&self, ty: &Type, name: &str) -> Option<ObjectMethod> {
        let TypeKind::Object { id: start, .. } = &(ty).kind else {
            return None;
        };
        let mut id = *start;
        let mut class = self.object_class(ty);
        while let Some(c) = class {
            if let Some(found) = c.methods.iter().find(|m| m.name.as_ref() == name) {
                let mut found = found.clone();
                // a method's signature mentions the class's own variables, so it
                // is filled in with the arguments this application supplied
                if id == *start
                    && let Some(binding) = self.class_binding(ty)
                {
                    found.sig.params = found
                        .sig
                        .params
                        .iter()
                        .map(|t| binding.substitute(t))
                        .collect();
                    found.sig.returns = found
                        .sig
                        .returns
                        .iter()
                        .map(|t| binding.substitute(t))
                        .collect();
                }
                // `Self` in the signature is the class that declared it, with
                // this application's arguments -- a base method keeps its own
                // class rather than becoming the derived one.
                let self_ty = TypeKind::Object {
                    id,
                    name: c.name.clone(),
                    base: c.base,
                    args: if id == *start {
                        match &(ty).kind {
                            TypeKind::Object { args, .. } if !args.is_empty() => args.clone(),
                            _ => c
                                .type_params
                                .iter()
                                .map(|p| Type::Param(p.name.clone()))
                                .collect(),
                        }
                    } else {
                        c.type_params
                            .iter()
                            .map(|p| Type::Param(p.name.clone()))
                            .collect()
                    },
                    module: match &(ty).kind {
                        TypeKind::Object { module, .. } => module.clone(),
                        _ => None,
                    },
                    mt: None,
                };
                found.sig = resolve_self_in_sig(&found.sig, &DukaType::new(self_ty.clone()));
                return Some(found);
            }
            class = match c.base {
                Some(base) => {
                    id = base;
                    self.class_by_id(ty, base)
                }
                None => None,
            };
        }
        None
    }

    fn infer_access(&mut self, path: &Path) -> Type {
        self.type_of_path(path)
    }

    /// Walks a path to the type it denotes, one suffix at a time
    fn type_of_path(&mut self, path: &Path) -> Type {
        match path {
            Path::Base((name, _)) => self.lookup_type(name.as_str()).unwrap_or(Type::Any),
            Path::Expr(expr) => self.infer_expr(expr),
            Path::Chain(receiver, suffix) => {
                let recv = self.type_of_path(receiver);
                self.suffix_type(&recv, suffix)
            }
        }
    }

    fn suffix_type(&mut self, recv: &Type, suffix: &PathSuffix) -> Type {
        // nothing is known about the receiver, so reading anything off it is
        // not a value the checker can describe: it stays unknown instead of
        // quietly becoming `any` and passing every later check
        if *recv == Type::Unknown {
            return Type::Unknown;
        }
        match suffix {
            PathSuffix::Dot((name, _)) => self.member_type(recv, name),
            PathSuffix::Colon((name, _)) => self.method_type(recv, name),
            PathSuffix::Index(index) => self.index_type(recv, index),
            PathSuffix::NilCheck(_) | PathSuffix::TypeArgs(..) => Type::Any,
        }
    }

    /// `obj:method` used as a value keeps the method signature
    fn method_type(&mut self, recv: &Type, name: &str) -> Type {
        if let Some(m) = self.find_method(recv, name) {
            return Type::Function(Some(m.sig));
        }
        self.member_type(recv, name)
    }

    /// The class's own variables, filled in with the arguments this application
    /// supplied.
    ///
    /// A class written without arguments leaves its variables as variables, which is
    /// the honest answer: the field is a function of something nobody has said yet,
    /// and answering `any` here would make every check that reads it pass.
    fn class_binding(&self, recv: &Type) -> Option<solver::Solution> {
        let TypeKind::Object { args, .. } = &(recv).kind else {
            return None;
        };
        let class = self.object_class(recv)?;
        if class.type_params.is_empty() {
            return None;
        }
        Some(solver::Solution {
            bindings: class
                .type_params
                .iter()
                .map(|p| p.name.clone())
                .zip(args.iter().cloned())
                .collect(),
            ..Default::default()
        })
    }

    /// The type of a member of a class, with the class's own variables filled in.
    ///
    /// The two steps are in this order for a reason. The variables are recognised
    /// *before* the annotation is resolved, because a name that is a variable must
    /// not be looked up in the file -- there is nothing there to find, and an
    /// unresolved lookup answers `any`. The arguments go in afterwards, because it
    /// is the resolved type that mentions them.
    fn member_type_of(&mut self, recv: &Type, declared: &TypeDesc, self_ty: Option<&Type>) -> Type {
        let names: Option<Vec<Box<str>>> = self.object_class(recv).and_then(|class| {
            (!class.type_params.is_empty())
                .then(|| class.type_params.iter().map(|p| p.name.clone()).collect())
        });
        let self_ty = self_ty.cloned();
        let resolved = match names {
            Some(names) => {
                let names: Vec<&str> = names.iter().map(|n| &**n).collect();
                self.resolve_type_in(&normalize_generic_names(declared, &names), self_ty)
            }
            None => self.resolve_type_in(declared, self_ty),
        };
        match self.class_binding(recv) {
            Some(binding) => binding.substitute(&resolved),
            None => resolved,
        }
    }

    fn is_flags_enum(&self, ty: &Type) -> bool {
        let TypeKind::Enum { id, module, .. } = &(ty).kind else {
            return false;
        };
        let found = match module {
            Some(mkey) => self
                .env
                .modules
                .get(mkey.as_ref())
                .and_then(|m| m.analysis.enums.get(*id)),
            None => self.env.enums.get(*id),
        };
        found.is_some_and(|en| en.flags)
    }

    /// The type of a variant read off an enum value table (`Color.Red`). The
    /// enum may live in another module (`require("m").Color.Red`), in which case
    /// its variants come from the declaring module's table.
    fn enum_variant_type(
        &mut self,
        id: usize,
        module: Option<&Box<str>>,
        name: &str,
        value: &Type,
        arity: usize,
    ) -> Option<Type> {
        let params = {
            let en = match module {
                Some(mkey) => self.env.modules.get(mkey as &str)?.analysis.enums.get(id),
                None => self.env.enums.get(id),
            }?;
            let variant = en.variants.iter().find(|v| v.name.as_ref() == name)?;
            match &variant.params {
                None => {
                    // A representation enum without flags is a constant: the
                    // variant's value is its repr type, so `Color.Red` reads as
                    // an `int` and the bitwise/comparison operators see one.
                    let repr = en.repr.clone();
                    let flags = en.flags;
                    let object_id = en.object_id;
                    let en_name = en.name.clone();
                    let args: Box<[Type]> = match &(value).kind {
                        TypeKind::Enum { args, .. } => args.clone(),
                        _ => [].into(),
                    };
                    let mod_name = module.map(|m| (*m).clone());
                    return Some(
                        if let Some(repr) = repr
                            && !flags
                        {
                            self.resolve_type_quiet(&repr)
                        } else if let Some(oid) = object_id {
                            Type::new(TypeKind::Object {
                                id: oid,
                                name: en_name,
                                base: None,
                                args,
                                module: mod_name.or_else(|| self.env.module.clone()),
                                mt: None,
                            })
                        } else {
                            value.clone()
                        },
                    );
                }
                Some(p) => p.clone(),
            }
        };
        let mut vars = vec![Type::Any; arity];
        for (i, p) in params.iter().enumerate() {
            if let Some(v) = vars.get_mut(i) {
                *v = self.resolve_type_quiet(p);
            }
        }
        Some(Type::Function(Some(FunctionType {
            params: vars.into(),
            returns: [value.clone()].into(),
            ..Default::default()
        })))
    }

    fn member_type(&mut self, recv: &Type, name: &str) -> Type {
        match &(recv).kind {
            // A recursive table is the table inside, with `Self` standing for
            // the recursive type itself.
            TypeKind::Recursive(inner) => {
                let member = self.member_type(inner, name);
                substitute_self(&member, recv)
            }
            // A member read on a type parameter is a member read on whatever the
            // `where` bound says it may be. Without this the arm below answers
            // `any`, and a bound written to make `offset.x` checkable would
            // check nothing at all.
            TypeKind::Param(var) => match self.lookup_type(&bound_key(var)) {
                Some(bound) => self.member_type(&bound, name),
                None => Type::Any,
            },
            TypeKind::Object { id, .. } => {
                if let Some((ty, owner)) = self.class_member_owner(recv, name) {
                    return self.member_type_of(recv, &ty, Some(&owner));
                }
                if let Some(m) = self.find_method(recv, name) {
                    return Type::Function(Some(m.sig));
                }
                // an object-style enum is a class whose variants are its
                // declared instances; they are not fields of the class table
                if let Some(en) = self.env.enums.iter().find(|en| en.object_id == Some(*id))
                    && let Some(_variant) = en.variants.iter().find(|v| v.name.as_ref() == name)
                {
                    return Type::Object(
                        *id,
                        en.name.clone(),
                        None,
                        [].into(),
                        self.env.module.clone(),
                        None,
                    );
                }
                match &(recv).kind {
                    TypeKind::Object { mt: Some(mt), .. } => self.mt_index_type(mt, name),
                    _ => Type::Any,
                }
            }
            TypeKind::Record(fields, mt) => {
                let key = ConstValue::String(name.as_bytes().to_vec().into_boxed_slice());
                match fields.iter().find(|(k, _)| *k == key) {
                    Some((_, v)) => (**v).clone(),
                    None => match mt {
                        Some(mt) => self.mt_index_type(mt, name),
                        // the record says exactly which members it has, and
                        // this is not one of them: what it holds is not a
                        // value the checker can name, so it gives nothing back
                        None => Type::Unknown,
                    },
                }
            }
            // a userdata is reached through its own metatable first, then the
            // methods its type declares
            TypeKind::UserData { name: ud, mt } => mt
                .as_deref()
                .and_then(|m| type_table_member(m, name))
                .or_else(|| {
                    self.env.userdata_types.get(ud.as_ref()).and_then(|ms| {
                        ms.iter()
                            .find(|(m, _, _)| m.as_ref() == name)
                            .map(|(_, t, _)| t.clone())
                    })
                })
                .unwrap_or(Type::Any),
            TypeKind::Table(Some(k), Some(v), _) if matches!(k.kind, TypeKind::String) => {
                (**v).clone()
            }
            TypeKind::Table(_, Some(v), _) => (**v).clone(),
            // a table that says nothing about its values lends the member
            // through its metatable's `__index`
            TypeKind::Table(_, None, Some(mt)) => self.mt_index_type(mt, name),
            TypeKind::Union(ts) => ts
                .iter()
                .map(|t| self.member_type(t, name))
                .find(|t| *t != Type::Any)
                .unwrap_or(Type::Any),
            TypeKind::Enum {
                id,
                module,
                args,
                variant: Some(v),
                ..
            } if name == csugar::ENUM_VALUE => {
                let en = match module {
                    Some(m) => self
                        .env
                        .modules
                        .get(m.as_ref())
                        .and_then(|m| m.analysis.enums.get(*id)),
                    None => self.env.enums.get(*id),
                };
                let type_names: Vec<&str> = en
                    .map(|e| e.type_params.iter().map(|p| p.name.as_ref()).collect())
                    .unwrap_or_default();
                en.and_then(|en| en.variants.iter().find(|x| x.name.as_ref() == v.as_ref()))
                    .and_then(|info| info.params.as_ref())
                    .map(|params| {
                        Type::TypeTuple(
                            params
                                .iter()
                                .map(|p| {
                                    let name = match p {
                                        TypeDesc::Pure(DukaType {
                                            kind: TypeKind::Param(n),
                                            ..
                                        }) => Some(n.as_ref()),
                                        TypeDesc::Named(n, _) => Some(n.as_ref()),
                                        _ => None,
                                    };
                                    if let Some(name) = name
                                        && let Some(i) =
                                            type_names.iter().position(|tp| *tp == name)
                                        && let Some(ty) = args.get(i)
                                    {
                                        return ty.clone();
                                    }
                                    self.resolve_type_quiet(p)
                                })
                                .collect(),
                            None,
                        )
                    })
                    .unwrap_or(Type::Any)
            }
            TypeKind::Enum {
                id, module, args, ..
            } => {
                if name == csugar::ENUM_VALUE {
                    let en = match module {
                        Some(m) => self
                            .env
                            .modules
                            .get(m.as_ref())
                            .and_then(|m| m.analysis.enums.get(*id)),
                        None => self.env.enums.get(*id),
                    };
                    if let Some(en) = en {
                        fn subst_vars(t: Type, args: &[Type], names: &[&str]) -> Type {
                            match &(t).kind {
                                TypeKind::Var(i) => args.get(*i).cloned().unwrap_or(Type::Any),
                                TypeKind::Param(n) => names
                                    .iter()
                                    .position(|p| *p == n.as_ref())
                                    .and_then(|i| args.get(i))
                                    .cloned()
                                    .unwrap_or(Type::Any),
                                TypeKind::Tuple(items, rest) => Type::TypeTuple(
                                    items
                                        .iter()
                                        .map(|x| subst_vars(x.clone(), args, names))
                                        .collect(),
                                    rest.as_deref()
                                        .map(|r| Box::new(subst_vars(r.clone(), args, names))),
                                ),
                                TypeKind::Union(items) => Type::from_union_kept(
                                    items
                                        .into_iter()
                                        .map(|x| subst_vars(x.clone(), args, names))
                                        .collect(),
                                ),
                                other => DukaType::new(other.clone()),
                            }
                        }
                        let names: Vec<&str> =
                            en.type_params.iter().map(|p| p.name.as_ref()).collect();
                        let arity = en
                            .variants
                            .iter()
                            .filter_map(|v| v.params.as_ref().map(|p| p.len()))
                            .max()
                            .unwrap_or(0);
                        let mut slots: Vec<Vec<Type>> = vec![vec![]; arity];
                        for v in en.variants.iter() {
                            if let Some(params) = &v.params {
                                for (idx, p) in params.iter().enumerate() {
                                    let normalized = normalize_generic_names(p, &names);
                                    let t = subst_vars(
                                        self.resolve_type_quiet(&normalized),
                                        args,
                                        &names,
                                    );
                                    if let Some(slot) = slots.get_mut(idx) {
                                        slot.push(t);
                                    }
                                }
                            }
                        }
                        let fields = slots
                            .into_iter()
                            .map(|parts| {
                                if parts.is_empty() {
                                    Type::Any
                                } else {
                                    Type::from_union_kept(parts)
                                }
                            })
                            .collect();
                        return Type::TypeTuple(fields, None);
                    }
                }
                self.enum_variant_type(*id, module.as_ref(), name, recv, args.len())
                    .unwrap_or(Type::Any)
            }
            _ => Type::Any,
        }
    }

    fn index_type(&mut self, recv: &Type, index: &Expr) -> Type {
        if let Some(inner) = recv.rec_inner() {
            let member = self.index_type(inner, index);
            return substitute_self(&member, recv);
        }
        // a literal key picks one member, a computed one only gives the shape
        if let NodeKind::Literal(ConstValue::String(b)) = &index.0 {
            let name = String::from_utf8_lossy(b);
            if !matches!(&(recv).kind, TypeKind::Record(..)) {
                return self.member_type(recv, &name);
            }
        }
        if let NodeKind::Literal(ConstValue::Int(i)) = &index.0
            && let TypeKind::Tuple(items, _) = &(recv).kind
            && let Some(ty) = usize::try_from(*i).ok().and_then(|i| items.get(i))
        {
            return ty.clone();
        }
        match &(recv).kind {
            TypeKind::Array(Some(inner)) => (**inner).clone(),
            TypeKind::Record(fields, _) => {
                let mut tys: Vec<Type> = fields.iter().map(|(_, v)| (**v).clone()).collect();
                tys.dedup();
                match tys.len() {
                    0 => Type::Any,
                    1 => tys.pop().unwrap_or(Type::Any),
                    _ => Type::Union(tys.into()),
                }
            }
            TypeKind::Table(_, Some(v), _) => (**v).clone(),
            TypeKind::Union(ts) => {
                let kept: Vec<Type> = ts
                    .iter()
                    .map(|t| self.index_type(t, index))
                    .filter(|t| *t != Type::Any)
                    .collect();
                match kept.len() {
                    0 => Type::Any,
                    _ => Type::from_union_kept(kept),
                }
            }
            _ => Type::Any,
        }
    }

    /// `require` runs the module and hands back its value, a module we cannot
    /// resolve statically stays `Any` instead of failing the whole file
    fn require_value(&mut self, args: &[Expr]) -> Type {
        let Some(Node(NodeKind::Literal(ConstValue::String(b)), _)) = args.first() else {
            return Type::Any;
        };
        let name = String::from_utf8_lossy(b);
        match self.resolve_module_type(&name) {
            Some(module) => module.value_type(),
            None => Type::Any,
        }
    }

    /// What `set_metatable` hands back: the value with the metatable on its type.
    fn set_metatable_value(&mut self, args: &[Expr]) -> Type {
        let val = args
            .first()
            .map(|a| self.infer_expr(a))
            .unwrap_or(Type::Any);
        let mt = match args.get(1).map(|a| self.infer_expr(a)) {
            Some(t) if t.kind == TypeKind::Nil => None,
            other => other,
        };
        let labels = val.labels();
        if !labels.is_empty() {
            let base = without_labels(&val);
            let inner = match &base.kind {
                TypeKind::Table(k, v, _) => {
                    Type::Table(k.clone(), v.clone(), mt.clone().map(Box::new))
                }
                TypeKind::Record(fields, _) => {
                    Type::TypeTable(fields.clone(), mt.clone().map(Box::new))
                }
                TypeKind::Object {
                    id,
                    name,
                    base: object_base,
                    args: targs,
                    module,
                    ..
                } => DukaType {
                    kind: TypeKind::Object {
                        id: *id,
                        name: name.clone(),
                        base: *object_base,
                        args: targs.clone(),
                        module: module.clone(),
                        mt: mt.clone().map(Box::new),
                    },
                    modifiers: base.modifiers.clone(),
                },
                _ => base,
            };
            return with_labels(inner, &labels);
        }
        match &(val).kind {
            TypeKind::Table(k, v, _) => Type::Table(k.clone(), v.clone(), mt.map(Box::new)),
            TypeKind::Object {
                id,
                name,
                base,
                args: targs,
                module,
                ..
            } => Type::new(TypeKind::Object {
                id: *id,
                name: name.clone(),
                base: *base,
                args: targs.clone(),
                module: module.clone(),
                mt: mt.map(Box::new),
            }),
            // a record keeps its own slot, and an undecided value has nothing to
            // say about one either
            TypeKind::Record(fields, _) => Type::TypeTable(fields.clone(), mt.map(Box::new)),
            TypeKind::Enum {
                id,
                name,
                args,
                module,
                variant,
            } => Type::new(TypeKind::Enum {
                id: *id,
                name: name.clone(),
                args: args.clone(),
                module: module.clone(),
                variant: variant.clone(),
            }),
            TypeKind::Any | TypeKind::Union(_) | TypeKind::Param(_) => val,
            other => {
                if let Some(arg) = args.first() {
                    self.err(
                        DukaSemanticError::TypeMismatchArg(
                            "a table or object".to_owned(),
                            other.to_string(),
                        ),
                        arg.1,
                    );
                }
                val.clone()
            }
        }
    }

    /// `get_metatable`: the metatable the type carries, or `nil`.
    fn metatable_of(&mut self, args: &[Expr]) -> Type {
        let val = args
            .first()
            .map(|a| self.infer_expr(a))
            .unwrap_or(Type::Any);
        match &(val).kind {
            TypeKind::Table(_, _, Some(mt))
            | TypeKind::Record(_, Some(mt))
            | TypeKind::Object { mt: Some(mt), .. } => *(*mt).clone(),
            TypeKind::Table(..) | TypeKind::Record(..) | TypeKind::Object { .. } => Type::Nil,
            _ => Type::Any,
        }
    }

    /// `mt.__index`: the member a metatable lends a table or class that lacks it.
    fn mt_index_type(&mut self, mt: &Type, name: &str) -> Type {
        if let Some(inner) = mt.rec_inner() {
            return self.mt_index_type(inner, name);
        }
        let index = match &(mt).kind {
            TypeKind::Record(fields, _) => fields
                .iter()
                .find(|(k, _)| *k == Self::field_key("__index"))
                .map(|(_, v)| (**v).clone()),
            TypeKind::Object { .. } => self
                .class_member_owner(mt, "__index")
                .map(|(d, owner)| self.member_type_of(mt, &d, Some(&owner))),
            _ => None,
        };
        match index.as_ref().map(|t| &t.kind) {
            // `__index` is the table the member is actually on
            Some(TypeKind::Record(fields, _)) => fields
                .iter()
                .find(|(k, _)| *k == Self::field_key(name))
                .map(|(_, v)| (**v).clone())
                .unwrap_or(Type::Any),
            // as a function it can answer anything
            _ => Type::Any,
        }
    }

    fn field_key(name: &str) -> ConstValue {
        ConstValue::String(name.as_bytes().to_vec().into_boxed_slice())
    }

    /// The type a metamethod hands back, when the value declares one.
    /// Numbers with labels. `+` and `-` want the same label; `*` and `/`
    /// combine unit labels. A nominal label has no algebra behind it, so it
    /// refuses to combine: an id is not a quantity.
    fn numeric_binary(
        &mut self,
        op: &BinOp,
        left: &Type,
        right: &Type,
        span: Span,
        left_cv: Option<&ConstValue>,
        right_cv: Option<&ConstValue>,
    ) -> Type {
        // an operand the checker knows nothing about hands back nothing: the
        // result is `unknown` too, not `any`
        if *left == Type::Unknown || *right == Type::Unknown {
            return Type::Unknown;
        }
        // a local is nilable in default, so the operands are unions. `T? + T?`
        // is still `T?`: distribute over the members so the unit survives.
        if (matches!(&(left).kind, TypeKind::Union(_))
            || matches!(&(right).kind, TypeKind::Union(_)))
            && let Some(answer) = self.distribute_numeric(op, left, right, span, right_cv)
        {
            return answer;
        }
        let numeric_base = |ty: &Type| match &(ty.structural_base()).kind {
            TypeKind::Literal(ConstValue::Int(_)) => Type::Int,
            TypeKind::Literal(ConstValue::Float(_)) => Type::Float,
            other => DukaType::new(other.clone()),
        };
        let left_base = numeric_base(left);
        let right_base = numeric_base(right);
        let base = match (&left_base.kind, &right_base.kind) {
            (TypeKind::Float, TypeKind::Float) => Type::Float,
            (TypeKind::Int, TypeKind::Int) => Type::Int,
            (TypeKind::Float, TypeKind::Int) | (TypeKind::Int, TypeKind::Float) => Type::Float,
            _ => {
                return self
                    .meta_binary(left, right, binop_metamethod(op).unwrap_or(""), span)
                    .unwrap_or_else(|| operator_fallback(&[left, right]));
            }
        };
        if let Some(pattern) = affine_pattern(op, left, right, base.clone(), left_cv, right_cv) {
            return pattern;
        }
        let left_unit = left.unit_mark();
        let right_unit = right.unit_mark();
        let left_nominal: Vec<_> = left.nominal_marks().cloned().collect();
        let right_nominal: Vec<_> = right.nominal_marks().cloned().collect();
        let mut labels: Vec<Label> = vec![];

        match op {
            BinOp::Multiply | BinOp::Divide => {
                // A nominal names an identity, not a quantity: it has no
                // algebra to combine.
                if let Some(name) = left_nominal.first().or(right_nominal.first()) {
                    self.err(
                        DukaSemanticError::TypeMismatchArg(
                            "a unit for this operand".to_owned(),
                            format!("the nominal label `{name}`"),
                        ),
                        span,
                    );
                    return Type::Any;
                }
                let divide = matches!(op, BinOp::Divide);
                if let Some(unit) = match (left_unit, right_unit) {
                    (None, None) => None,
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(if divide { b.pow(-1) } else { b }),
                    (Some(a), Some(b)) => Some(if divide { a.div(&b) } else { a.mul(&b) }),
                } {
                    labels.push(Label::Unit(unit));
                }
            }
            BinOp::Pow => {
                if right_unit.is_some() || !right_nominal.is_empty() {
                    self.err(
                        DukaSemanticError::TypeMismatchArg(
                            "a dimensionless exponent".to_owned(),
                            right.to_string(),
                        ),
                        span,
                    );
                    return Type::Any;
                }
                if let Some(name) = left_nominal.first() {
                    self.err(
                        DukaSemanticError::TypeMismatchArg(
                            "a unit for this operand".to_owned(),
                            format!("the nominal label `{name}`"),
                        ),
                        span,
                    );
                    return Type::Any;
                }
                if let Some(unit) = left_unit {
                    match right_cv {
                        Some(ConstValue::Int(n)) => labels.push(Label::Unit(unit.pow(*n as i32))),
                        Some(other) => {
                            self.err(
                                DukaSemanticError::TypeMismatchArg(
                                    "a whole-number exponent for a quantity".to_owned(),
                                    other.to_string(),
                                ),
                                span,
                            );
                            return Type::Any;
                        }
                        None => {
                            self.err(
                                DukaSemanticError::TypeMismatchArg(
                                    "a constant exponent for a quantity".to_owned(),
                                    right.to_string(),
                                ),
                                span,
                            );
                            return Type::Any;
                        }
                    }
                }
            }
            _ => {
                // `+` and `-` keep every label both operands share, and demand
                // that they carry the same set: a unit alone, or any number of
                // nomina, but not a different set on each side.
                if left_unit != right_unit || left_nominal != right_nominal {
                    self.err(
                        DukaSemanticError::TypeMismatchArg(
                            format!(
                                "two operands with the same label for `{}`",
                                binop_metamethod(op).unwrap_or("?")
                            ),
                            format!("{} and {}", left, right),
                        ),
                        span,
                    );
                    return Type::Any;
                }
                if let Some(unit) = left_unit {
                    if !unit.is_empty() {
                        labels.push(Label::Unit(unit));
                    }
                }
                labels.extend(left_nominal.into_iter().map(Label::Nominal));
            }
        }

        let mut out = base;
        for label in labels {
            out.modifiers.push_mark(TypeMark::Label(label));
        }
        out
    }

    /// The branches a numeric operand may take, and whether it may be `nil`.
    /// A type that says nothing (`any`, a variable) is left alone: there is
    /// nothing to distribute over.
    fn numeric_branches(t: &Type) -> Option<(bool, Vec<Type>)> {
        match &(t).kind {
            TypeKind::Union(members) => Some((
                members.iter().any(|m| matches!(&(m).kind, TypeKind::Nil)),
                members
                    .iter()
                    .filter(|m| !matches!(&(m).kind, TypeKind::Nil))
                    .cloned()
                    .collect(),
            )),
            TypeKind::Any | TypeKind::Unknown | TypeKind::Never | TypeKind::Param(_) => None,
            other => Some((false, vec![DukaType::new(other.clone())])),
        }
    }

    fn distribute_numeric(
        &mut self,
        op: &BinOp,
        left: &Type,
        right: &Type,
        span: Span,
        exponent: Option<&ConstValue>,
    ) -> Option<Type> {
        let (left_nil, lefts) = Self::numeric_branches(left)?;
        let (right_nil, rights) = Self::numeric_branches(right)?;
        let mut answers = Vec::new();
        for l in &lefts {
            for r in &rights {
                answers.push(self.numeric_binary(op, l, r, span, None, exponent));
            }
        }
        if left_nil || right_nil {
            answers.push(Type::Nil);
        }
        Some(Type::from_union_kept(answers))
    }

    fn meta_result(&mut self, ty: &Type, name: &str, span: Span) -> Option<Type> {
        let ty = ty.structural_base();
        if ty.is_enum() && name == MetaMethod::Call.name() {
            return Some(ty.clone());
        }
        if let TypeKind::Union(ts) = &(ty).kind {
            return ts.iter().find_map(|t| self.meta_result(t, name, span));
        }
        if matches!(&(ty).kind, TypeKind::Object { .. })
            && let Some(m) = self.find_method(&ty, name)
        {
            self.merge_fn_effect_set(&m.sig, span);
            return Some(Self::first_return(&m.sig));
        }
        let mt = match &(ty).kind {
            TypeKind::Object { mt, .. } | TypeKind::Table(_, _, mt) | TypeKind::Record(_, mt) => mt,
            _ => return None,
        };
        match &(self.member_type(mt.as_deref()?, name)).kind {
            TypeKind::Function(Some(ft)) => {
                self.merge_fn_effect_set(&ft, span);
                Some(Self::first_return(&ft))
            }
            _ => None,
        }
    }

    fn meta_binary(&mut self, l: &Type, r: &Type, name: &str, span: Span) -> Option<Type> {
        if name.is_empty() {
            return None;
        }
        self.meta_result(l, name, span)
            .or_else(|| self.meta_result(r, name, span))
    }

    #[inline]
    fn first_return(sig: &FunctionType) -> Type {
        // an unannotated metamethod says nothing about what it hands back
        sig.returns.first().cloned().unwrap_or(Type::Any)
    }

    /// `a.b.c = value`: the record `owner` gains `key`, then every record on the
    /// way back to the symbol is rebuilt with it
    fn assign_into(&mut self, owner: &Path, key: &str, value: &Type, span: Span) {
        if let Path::Base((name, name_span)) = owner {
            if self
                .env
                .enums
                .iter()
                .any(|e| e.name.as_ref() == name.as_str())
            {
                self.err(
                    DukaSemanticError::AssignReadonlyValue(name.clone().into_boxed_str()),
                    span,
                );
                return;
            }
            self.record_global_write(name, *name_span);
        }
        if self.returns.collect_mode {
            return;
        }
        let recv = self.type_of_path(owner);
        if recv.is_readonly().is_some() {
            self.err(DukaSemanticError::AssignReadonlyValue(key.into()), span);
            return;
        }
        if let Some((ty, owner_ty)) = self.class_member_owner(&recv, key) {
            self.check_member_assign(&recv, &ty, Some(&owner_ty), value, span);
            return;
        }

        let Some(record) = self.record_after_write(&recv, key, value, span, None) else {
            return;
        };
        self.store_path(owner, record, span);
    }

    /// a record type with `key` set to `value`, the declared member type wins
    /// over a mismatching write.
    ///
    /// `self_ty` is what `Self` in the declared field stands for, when the
    /// record is the inside of a recursive table: a write to a `Self` field is
    /// checked against the recursive type itself.
    fn record_after_write(
        &mut self,
        recv: &Type,
        key: &str,
        value: &Type,
        span: Span,
        self_ty: Option<&Type>,
    ) -> Option<Type> {
        let ckey = ConstValue::String(key.as_bytes().to_vec().into_boxed_slice());
        let entry = || (ckey.clone(), Box::new(value.clone()));
        let mut mt = None;
        let mut fields = match &(recv).kind {
            TypeKind::Recursive(inner) => {
                let rec = recv.clone();
                let written = self.record_after_write(inner, key, value, span, Some(&rec))?;
                return Some(Type::Rec(written));
            }
            TypeKind::Table(None, None, _) => vec![entry()],
            TypeKind::Record(fields, held) => {
                mt = held.clone();
                let mut fields = fields.clone();
                match fields.iter_mut().find(|(k, _)| *k == ckey) {
                    Some((_, slot)) => {
                        let merged = {
                            let declared = &**slot;
                            // `Self` is the recursive table the write is made
                            // to, so the value is checked against that type.
                            let checked = match self_ty {
                                Some(self_ty) => substitute_self(declared, self_ty),
                                None => declared.clone(),
                            };
                            match (&checked.kind, &value.kind) {
                                (TypeKind::Record(..), TypeKind::Record(..)) => {
                                    Box::new(self.merge_record(&checked, value))
                                }
                                (TypeKind::Table(None, None, _) | TypeKind::Any, _) => {
                                    Box::new(value.clone())
                                }
                                _ => {
                                    if !self.accepts_value(&checked, value, None) {
                                        self.err(
                                            DukaSemanticError::TypeMismatchEqual(
                                                self.display_type(&checked),
                                                self.display_type(value),
                                            ),
                                            span,
                                        );
                                    }
                                    slot.clone()
                                }
                            }
                        };
                        *slot = merged;
                    }
                    None => fields.push(entry()),
                }
                fields
            }
            _ => return None,
        };
        fields.dedup_by(|a, b| a.0 == b.0);
        Some(Type::TypeTable(fields, mt))
    }

    /// merges a written record into the declared one, a declared member type
    /// wins over the write that disagrees with it
    fn merge_record(&self, declared: &Type, written: &Type) -> Type {
        match (&declared.kind, &written.kind) {
            (TypeKind::Record(declared, _), TypeKind::Record(written, _)) => {
                let mut fields = declared.clone();
                for (key, value) in written {
                    match fields.iter_mut().find(|(k, _)| *k == *key) {
                        Some(slot) => {
                            *slot.1 = self.merge_record(&slot.1, &value);
                        }
                        None => fields.push((key.clone(), value.clone())),
                    }
                }
                Type::TypeTable(fields, None)
            }
            // an open table carries no information, the write refines it
            (TypeKind::Table(None, None, _) | TypeKind::Any, _) => written.clone(),
            _ => declared.clone(),
        }
    }

    /// stores `value` into the record denoted by `path`, refreshing the symbol
    fn store_path(&mut self, path: &Path, value: Type, span: Span) {
        match path {
            Path::Base((name, nspan)) => self.declare(name, *nspan, value),
            Path::Chain(base, PathSuffix::Dot((key, _))) => {
                let recv = self.type_of_path(base);
                if let Some(record) = self.record_after_write(&recv, key, &value, span, None) {
                    self.store_path(base, record, span);
                }
            }
            _ => {}
        }
    }

    /// What a value written to a member has to satisfy.
    ///
    /// The declared type is read through the receiver it is written on, so a
    /// class applied to arguments checks a write against those arguments.
    fn check_member_assign(
        &mut self,
        recv: &Type,
        declared: &TypeDesc,
        self_ty: Option<&Type>,
        value: &Type,
        span: Span,
    ) {
        let declared = self.member_type_of(recv, declared, self_ty);
        if !self.accepts_value(&declared, value, None) {
            self.err(
                DukaSemanticError::TypeMismatchAssign(
                    self.display_type(value),
                    self.display_type(&declared),
                ),
                span,
            );
        }
    }

    /// The tail statement of a module decides what `require` returns
    fn infer_tail(&mut self, tail: &Stmt) -> Option<Type> {
        match &tail.0 {
            NodeKind::Return(items, ..) => {
                let (tys, _) = self.infer_expr_list(items);
                tys.into_iter().next()
            }
            NodeKind::Expr(expr) => Some(self.infer_expr(expr)),
            NodeKind::Call(callee, args) => {
                let Node(NodeKind::Access(path), span) = &**callee else {
                    return None;
                };
                self.infer_call(path, *span, args)
                    .and_then(|(tys, _)| tys.into_iter().next())
            }
            _ => None,
        }
    }

    /// `ExportDesugarer` returns the export table when the module has no tail
    /// expression of its own, so the same rule decides the module value type
    fn module_value(&self, tail: Option<Type>) -> ModuleValue {
        let members = self.out.export_members.clone();
        let attributes = self.out.export_attributes.clone();
        let ty = match tail {
            Some(ty) => ty,
            None if members.is_empty() => Type::Table(None, None, None),
            None => Type::TypeTable(
                members
                    .iter()
                    .map(|(name, ty)| {
                        (
                            ConstValue::String(name.as_bytes().to_vec().into_boxed_slice()),
                            Box::new(ty.clone()),
                        )
                    })
                    .collect(),
                None,
            ),
        };
        ModuleValue {
            ty,
            members,
            attributes,
        }
    }

    /// Annotations are nilable by default, so a callable is often reached
    /// through a union: dig the signature out instead of losing it
    #[inline]
    fn as_function(ty: &Type) -> Option<FunctionType> {
        match &(ty).kind {
            TypeKind::Function(Some(ft)) => Some(ft.clone()),
            TypeKind::Union(ts) => ts.iter().find_map(Self::as_function),
            _ => None,
        }
    }

    /// The variables a signature declares, as the solver wants them.
    ///
    /// The variables travel with the signature, so a builtin that lives in a
    /// module is as solvable as one called by name: the module has no name a
    /// call site can look the builtin up by, and two modules may have a member
    /// of the same name.
    fn signature_vars(ft: &FunctionType) -> Vec<solver::VarDecl> {
        ft.type_vars
            .iter()
            .map(|v| solver::VarDecl {
                name: v.name.clone(),
                bound: v.bound.as_deref().cloned(),
                default: v.default.as_deref().cloned(),
                // a builtin is written in no file a reader can point at
                span: Span::EMPTY,
                mode: v.mode,
                behavior: v.behavior,
            })
            .collect()
    }

    /// The argument types to constrain a call with, which is not always the type
    /// the argument was read as.
    ///
    /// A `literal` variable is filled in from what the argument *is*, so for the
    /// position that fills one the type is read off the argument itself. The
    /// read type has already widened a literal to the type of it, which is the
    /// one thing such a variable does not want.
    ///
    /// An argument with nothing more precise to give -- a variable, a call, a
    /// table -- is left as inferred, so `as_const(x)` answers whatever `x` is
    /// rather than refusing.
    fn literal_actuals(
        &self,
        params: &[Type],
        arg_types: &[Type],
        args: &[Expr],
        vars: &[solver::VarDecl],
    ) -> Vec<Type> {
        let mut actuals = arg_types.to_vec();
        for (idx, formal) in params.iter().enumerate() {
            let Some(name) = param_of(formal) else {
                continue;
            };
            let wants_literal = vars
                .iter()
                .any(|v| v.behavior == TypeVarBehavior::Const && *v.name == **name);
            if !wants_literal {
                continue;
            }
            let literal = match args.get(idx).map(|a| &a.0) {
                Some(NodeKind::Literal(cv)) => Some(Type::Literal(cv.clone())),
                // an array of literals is a literal tuple: it is what lets a
                // pattern like `select([0, 1], ...)` name its indices
                Some(NodeKind::Array(items))
                    if items.iter().all(|i| matches!(i.0, NodeKind::Literal(_))) =>
                {
                    Some(Type::TypeTuple(
                        items
                            .iter()
                            .filter_map(|i| match &i.0 {
                                NodeKind::Literal(cv) => Some(Type::Literal(cv.clone())),
                                _ => None,
                            })
                            .collect(),
                        None,
                    ))
                }
                _ => None,
            };
            if let (Some(ty), Some(slot)) = (literal, actuals.get_mut(idx)) {
                *slot = ty;
            }
        }
        actuals
    }

    /// Checks the `where` list of a call, now that the variables are solved.
    ///
    /// This is the second run of the same clauses. The declaration pass read them
    /// with the variables still unknown, so a concept that mentioned one was an
    /// obligation rather than an answer; here the solution is substituted in and
    /// the question can finally be put.
    ///
    /// A concept that is still undecided after substitution is left alone. The
    /// solution does not always determine every variable -- one that only appears
    /// in a return type, say -- and refusing a call over a variable nobody passed
    /// would be worse than letting it through.
    /// A concrete value returned for a generic slot is refused when the
    /// function's own constraints prove it cannot be that type. Only failures
    /// that can be proven at definition time are reported; everything else is
    /// left for the call site. Returns true when it emitted an error.
    fn generic_return_rejected(&mut self, expected: &Type, actual: &Type, span: Span) -> bool {
        let Some(where_clauses) = self.scopes.where_stack.last().cloned() else {
            return false;
        };
        if where_clauses.is_empty() || mentions_param(actual) {
            return false;
        }
        let params: Vec<Box<str>> = where_clauses
            .iter()
            .filter_map(|c| match c {
                WhereClause::Bound((n, _), _, _) => Some(n.as_str().into()),
                WhereClause::Require(expr, _) | WhereClause::Match(_, expr, _) => {
                    type_param_of_expr(expr)
                }
                WhereClause::Bind(..) => None,
            })
            .collect();
        // The expected type has to *be* one of the constrained params (not
        // merely mention one inside a container) for the value to be checked
        // against that param's constraints.
        let TypeKind::Param(name) = &(expected).kind else {
            return false;
        };
        if !params.iter().any(|p| &**p == &**name) {
            return false;
        }

        self.scopes.types.push(HashMap::new());
        self.scopes
            .types
            .last_mut()
            .expect("a scope was just pushed")
            .insert(name.clone(), actual.clone());
        let mut proved_false = false;
        for clause in where_clauses.iter() {
            match &(clause) {
                WhereClause::Bound((n, _), bound, _) if n.as_str() == &**name => {
                    let bound = self.resolve_type(&bound);
                    if !mentions_param(&bound) && !self.accepts(&bound, actual) {
                        proved_false = true;
                    }
                }
                WhereClause::Require(expr, _)
                    if type_param_of_expr(&expr).as_deref() == Some(name) =>
                {
                    let (ty, _) = self.resolve_type_and_constraints(&TypeDesc::Expr(expr.clone()));
                    if matches!(
                        &(ty).kind,
                        TypeKind::Literal(ConstValue::Bool(false))
                            | TypeKind::Literal(ConstValue::Nil)
                            | TypeKind::Nil
                            | TypeKind::Never
                    ) {
                        proved_false = true;
                    }
                }
                _ => {}
            }
        }
        self.scopes.types.pop();
        if proved_false {
            self.err(
                DukaSemanticError::TypeMismatchReturn(
                    self.display_type(expected),
                    self.display_type(actual),
                ),
                span,
            );
        }
        proved_false
    }

    fn discharge_where(
        &mut self,
        constraints: &[WhereClause],
        solution: &solver::Solution,
        call_span: Span,
    ) -> (Vec<Box<str>>, Vec<(Box<str>, Type)>) {
        let mut held = vec![];
        let mut matched = vec![];
        for clause in constraints {
            match &(clause) {
                WhereClause::Bound((name, _), bound, _) => {
                    let Some(actual) = solution.bindings.get(name.as_str()) else {
                        continue;
                    };
                    let bound = self.resolve_type(&bound);
                    if mentions_param(&bound) {
                        continue;
                    }
                    if !self.accepts(&bound, actual) {
                        self.err(
                            DukaSemanticError::WhereBoundViolated(
                                name.clone().into_boxed_str(),
                                bound.to_string(),
                                actual.to_string(),
                            ),
                            call_span,
                        );
                    }
                }
                WhereClause::Require(cond, _) => {
                    self.scopes.types.push(std::collections::HashMap::new());
                    for (name, ty) in &solution.bindings {
                        self.scopes
                            .types
                            .last_mut()
                            .expect("a scope was just pushed")
                            .insert(name.clone(), ty.clone());
                    }
                    let saved_report_span = self.report_span;
                    self.report_span = Some(call_span);
                    let (value, guarantees) =
                        self.resolve_type_value_with_constraints(&TypeDesc::Expr(cond.clone()));
                    self.report_span = saved_report_span;
                    self.scopes.types.pop();
                    if let ConceptOutcome::Err(reason) = concept_outcome(&value) {
                        let args =
                            match reason {
                                Some(reason) => reason.to_string(),
                                None => match &cond.0 {
                                    NodeKind::Call(_, call_args) => call_args
                                        .iter()
                                        .map(|a| {
                                            solution
                                                .substitute(&self.resolve_type(&TypeDesc::Expr(
                                                    Box::new(a.clone()),
                                                )))
                                                .to_string()
                                        })
                                        .collect::<Vec<_>>()
                                        .join(", "),
                                    _ => String::new(),
                                },
                            };
                        self.err(build_concept_err(&cond.0, Some(&args)), call_span);
                        break;
                    }

                    if let Some(name) = Self::concept_name(&cond) {
                        held.push(name.to_owned().into_boxed_str());
                    }

                    for g in guarantees {
                        self.apply(&g);
                    }
                }
                WhereClause::Match(names, cond, _) => {
                    self.scopes.types.push(std::collections::HashMap::new());
                    for (name, ty) in &solution.bindings {
                        self.scopes
                            .types
                            .last_mut()
                            .expect("a scope was just pushed")
                            .insert(name.clone(), ty.clone());
                    }
                    let saved_report_span = self.report_span;
                    self.report_span = Some(call_span);
                    let (value, guarantees) =
                        self.resolve_type_value_with_constraints(&TypeDesc::Expr(cond.clone()));
                    self.report_span = saved_report_span;
                    self.scopes.types.pop();
                    let ty = match concept_outcome(&value) {
                        ConceptOutcome::Ok(payloads) | ConceptOutcome::Deferred(payloads) => {
                            match payloads.len() {
                                0 => Type::Nil,
                                1 => payloads.into_iter().next().unwrap_or(Type::Nil),
                                _ => Type::TypeTuple(payloads, None),
                            }
                        }
                        ConceptOutcome::Err(reason) => {
                            let rendered = reason.map(|r| r.to_string()).unwrap_or_default();
                            self.err(build_concept_err(&cond.0, Some(&rendered)), call_span);
                            break;
                        }
                    };
                    for bind in destructuring::bind(names, &ty) {
                        if let destructuring::Bind::Named(name, found) = bind {
                            let found = found.unwrap_or_else(|| ty.clone());
                            matched.push((name.0.clone().into_boxed_str(), found.clone()));
                            self.scopes
                                .types
                                .last_mut()
                                .expect("a call scope is open")
                                .insert(name.0.clone().into_boxed_str(), found);
                        }
                    }
                    for g in guarantees {
                        self.apply(&g);
                    }
                }
                WhereClause::Bind(names, value, _) => {
                    let ty = self.resolve_type(&value);
                    for bind in destructuring::bind(&names, &ty) {
                        if let destructuring::Bind::Named(name, found) = bind {
                            self.scopes
                                .types
                                .last_mut()
                                .expect("a call scope is open")
                                .insert(
                                    name.0.clone().into_boxed_str(),
                                    found.unwrap_or_else(|| ty.clone()),
                                );
                        }
                    }
                }
            }
        }
        (held, matched)
    }

    fn check_generic_args(
        &mut self,
        params: &[Type],
        arg_types: &[Type],
        args: &[Expr],
        solution: &solver::Solution,
    ) {
        let params: Vec<Type> = params.iter().map(|p| solution.substitute(p)).collect();
        self.check_args(&params, arg_types, args, Span::EMPTY)
    }

    /// Records what a call promised against the variables it was passed.
    ///
    /// The guarantee was written about a type parameter -- `NonNil(T)` names `T`
    /// -- and the fact has to be about the variable that argument was bound to.
    /// The mapping is read off the signature rather than the expression: the
    /// parameter whose type mentions `T` is the one `T` solved to, so the
    /// position is found by asking which formal the variable appears in.
    ///
    /// The fact is not put into the flow here. `not_nil(x)` answers a bool, and
    /// what it guarantees about `x` only holds where that answer is read as
    /// true, so it waits in `pending` for a condition to pick it up.
    fn apply_ensure(
        &mut self,
        decl: &GenericDecl,
        params: &[Type],
        args: &[Expr],
        solution: &solver::Solution,
        call_span: Span,
    ) {
        let Some(expr) = decl.ensure.as_ref() else {
            return;
        };
        // The concept is read with the type parameters still called what they
        // were declared as. That is the name the guarantee comes back about, and
        // the solution is a separate question -- what the arguments were -- that
        // the mapping below answers.
        self.scopes.types.push(HashMap::new());
        for TypeParam((name, _), ..) in decl.params.iter() {
            self.scopes
                .types
                .last_mut()
                .expect("a scope was just pushed")
                .insert(
                    name.clone().into_boxed_str(),
                    Type::Param(name.clone().into()),
                );
        }
        let (_, guarantees) = self.resolve_type_and_constraints(&TypeDesc::Expr(expr.clone()));
        self.scopes.types.pop();
        for c in guarantees {
            let Some(Subject::TypeParam(t)) = c.subject() else {
                continue;
            };
            let Some(idx) = params.iter().position(|p| mentions_param_named(p, t)) else {
                continue;
            };
            let Some(Node(NodeKind::Access(p), _)) = args.get(idx) else {
                continue;
            };
            let Path::Base((name, _)) = &**p else {
                continue;
            };
            let c = subject_of(&c, Subject::Local(name.clone().into_boxed_str()));
            let c = resolve_against(&c, solution);
            self.tables.pending.push((call_span, c));
        }
    }

    /// Discharges what a builtin says about its own call.
    ///
    /// A `where` list is a list of obligations the call has to meet, and a
    /// constraint is a fact about one of the arguments. Neither is a type, so
    /// neither travels in the signature; both are read here, where the call is
    /// and the arguments are known.
    fn apply_builtin_rules(
        &mut self,
        rules: &BuiltinRules,
        params: &[Type],
        args: &[Expr],
        solution: &solver::Solution,
        call_span: Span,
        returns: &mut Multi,
    ) {
        // the whole clause list is read in one scope: the solution answers the
        // type variables, and a binding written above is visible below
        self.scopes.types.push(HashMap::new());
        for (n, ty) in &solution.bindings {
            self.scopes
                .types
                .last_mut()
                .expect("a scope was just pushed")
                .insert(n.clone(), ty.clone());
        }
        for clause in rules.where_clauses.iter() {
            match &(clause) {
                WhereMeta::Bound { var, ty } => {
                    // the same check the `where U: Point` of a file does
                    let Some(actual) = solution.bindings.get(*var) else {
                        continue;
                    };
                    let bound: Type = ty.clone().into();
                    let bound = solution.substitute(&bound);
                    if mentions_param(&bound) {
                        continue;
                    }
                    if !self.accepts(&bound, actual) {
                        self.err(
                            DukaSemanticError::WhereBoundViolated(
                                (*var).into(),
                                bound.to_string(),
                                actual.to_string(),
                            ),
                            call_span,
                        );
                    }
                }
                WhereMeta::Bind { var, ty } => {
                    // a type-level binding: the value is read here, with the
                    // call's variables solved, so `bind(R: Select(P, T))` sees
                    // the pattern the caller actually passed
                    let ty = self.resolve_type(&Self::doc_type_desc(&ty, call_span));
                    self.scopes
                        .types
                        .last_mut()
                        .expect("a scope is open")
                        .insert((*var).into(), ty);
                }
                WhereMeta::Require { name, args: cargs } => {
                    self.scopes.types.push(HashMap::new());
                    for (n, ty) in &solution.bindings {
                        self.scopes
                            .types
                            .last_mut()
                            .expect("a scope was just pushed")
                            .insert(n.clone(), ty.clone());
                    }
                    let values: Vec<TypeValue> = cargs
                        .iter()
                        .map(|a| {
                            let ty: Type = a.clone().into();
                            tv!(solution.substitute(&ty))
                        })
                        .collect();
                    let ty = self.apply_concept(name, &values, call_span);
                    self.scopes.types.pop();
                    if mentions_param(&ty) {
                        continue;
                    }
                    if matches!(
                        &(ty).kind,
                        TypeKind::Literal(ConstValue::Bool(false))
                            | TypeKind::Literal(ConstValue::Nil)
                            | TypeKind::Nil
                            | TypeKind::Never
                    ) {
                        self.err(
                            DukaSemanticError::WhereNamedConceptFailed(
                                name.to_string().into_boxed_str(),
                            ),
                            call_span,
                        );
                    }
                }
                WhereMeta::Match {
                    var,
                    name,
                    args: cargs,
                } => {
                    self.scopes.types.push(HashMap::new());
                    for (n, ty) in &solution.bindings {
                        self.scopes
                            .types
                            .last_mut()
                            .expect("a scope was just pushed")
                            .insert(n.clone(), ty.clone());
                    }
                    let values: Vec<TypeValue> = cargs
                        .iter()
                        .map(|a| {
                            let ty: Type = a.clone().into();
                            tv!(solution.substitute(&ty))
                        })
                        .collect();
                    let ty = self.apply_concept(name, &values, call_span);
                    self.scopes.types.pop();
                    if mentions_param(&ty) {
                        continue;
                    }
                    if matches!(
                        &(ty).kind,
                        TypeKind::Literal(ConstValue::Bool(false))
                            | TypeKind::Literal(ConstValue::Nil)
                            | TypeKind::Nil
                            | TypeKind::Never
                    ) {
                        self.err(
                            DukaSemanticError::WhereNamedConceptFailed(
                                name.to_string().into_boxed_str(),
                            ),
                            call_span,
                        );
                    } else {
                        self.scopes
                            .types
                            .last_mut()
                            .expect("a scope is open")
                            .insert((*var).into(), ty);
                    }
                }
            }
        }
        for constraint in rules.constraints.iter() {
            let (arg, c) = match constraint {
                ConstraintMeta::Is { arg, ty } => {
                    (*arg, Constraint::Is(Subject::Arg(*arg), ty.clone().into()))
                }
                ConstraintMeta::IsNot { arg, ty } => (
                    *arg,
                    Constraint::IsNot(Subject::Arg(*arg), ty.clone().into()),
                ),
                ConstraintMeta::Sub { arg, ty } => {
                    (*arg, Constraint::Sub(Subject::Arg(*arg), ty.clone().into()))
                }
                ConstraintMeta::Instance { arg, ty } => (
                    *arg,
                    Constraint::Instance(Subject::Arg(*arg), ty.clone().into()),
                ),
                ConstraintMeta::Has { arg, field } => {
                    (*arg, Constraint::Has(Subject::Arg(*arg), (*field).into()))
                }
                ConstraintMeta::Never { arg } => (*arg, Constraint::Never(Subject::Arg(*arg))),
            };
            // The fact is about the argument at the call site, so it is about
            // the name the argument was written as: the flow tracks what it
            // knows about names, not about positions.
            let Some(Node(NodeKind::Access(p), _)) = args.get(arg) else {
                continue;
            };
            let Path::Base((name, _)) = &**p else {
                continue;
            };
            let c = subject_of(&c, Subject::Local(name.clone().into_boxed_str()));
            let c = resolve_against(&c, solution);
            self.tables.pending.push((call_span, c));
        }
        // A return that calls a type function is a question only the call can
        // answer: read it here, with the solved variables and the bindings in
        // scope, rather than at the declaration where they are placeholders.
        // only a `...` position expands: `returns(vararg<Select(P, T)>)` says
        // the tuple the call computed is the list of slots
        if rules.returns.tys.iter().any(DocType::calls_a_type_fn) {
            let last = rules.returns.tys.len().saturating_sub(1);
            let mut tys = vec![];
            let mut var_arg = rules.returns.var_arg.then(|| Box::new(Type::Any));
            for (i, t) in rules.returns.tys.iter().enumerate() {
                let ty = self.resolve_type(&Self::doc_type_desc(t, call_span));
                // a union of tuples is spliced slot by slot too: `Result2`
                // answers `[true, T] | [false, string]`, which is two values
                if rules.returns.var_arg && i == last {
                    match splice_tail(&ty) {
                        Some((items, rest)) => {
                            tys.extend(items);
                            var_arg = rest;
                        }
                        None => tys.push(ty),
                    }
                } else {
                    tys.push(ty);
                }
            }
            *returns = (tys, var_arg);
        }
        self.scopes.types.pop();
        let _ = params;
    }

    /// A `DocType` as the type expression it was written as, so the evaluator
    /// that runs `type function` bodies can read it.
    fn doc_type_desc(ty: &DocType, span: Span) -> TypeDesc {
        match &(ty) {
            DocType::Base(t) => TypeDesc::from_type(t.clone()),
            DocType::StringLiteral(s) => TypeDesc::Pure(Type::Literal(ConstValue::String(
                s.as_bytes().to_vec().into_boxed_slice(),
            ))),
            DocType::Param(name) => TypeDesc::Named((*name).into(), span),
            DocType::UserData(name) => TypeDesc::Pure(Type::UserData((*name).into(), None)),
            DocType::Named(name, args) => {
                // a called type function is an expression, not a generic
                // constructor: the evaluator reaches it through a call node.
                // A qualified name is a module member, so it is a path rather
                // than one flat name (`Units.Sqrt`, `Patterns.GePat`, ...).
                let mut parts = name.split('.');
                let root = parts.next().unwrap_or(name);
                let mut path = Path::Base((root.to_owned(), span));
                for part in parts {
                    path = Path::Chain(Box::new(path), PathSuffix::Dot((part.to_owned(), span)));
                }
                let callee = Node(NodeKind::Access(Box::new(path)), span);
                let args: Box<[Node]> = args
                    .iter()
                    .map(|a| Node(NodeKind::TypeLit(Self::doc_type_desc(a, span)), span))
                    .collect();
                TypeDesc::Expr(Box::new(Node(NodeKind::Call(Box::new(callee), args), span)))
            }
            DocType::Union(ts) => {
                TypeDesc::Union(ts.iter().map(|t| Self::doc_type_desc(t, span)).collect())
            }
            DocType::Array(t) => TypeDesc::Array(Some(Box::new(Self::doc_type_desc(t, span)))),
            DocType::Table(k, v) => TypeDesc::Table(
                k.map(|k| Box::new(Self::doc_type_desc(k, span))),
                v.map(|v| Box::new(Self::doc_type_desc(v, span))),
            ),
            DocType::Bytes => TypeDesc::Pure(Type::String),
            other => TypeDesc::from_type((*other).clone().into_type_with(&|_, _| None)),
        }
    }

    /// Reads a concept a builtin named: a type function applied to types, read
    /// for its truth.
    fn apply_concept(&mut self, name: &str, args: &[TypeValue], span: Span) -> Type {
        let callee = Node(
            NodeKind::Access(Box::new(Path::Base((name.into(), span)))),
            span,
        );
        let args: Box<[Node]> = args
            .iter()
            .map(|a| Node(NodeKind::TypeLit(TypeDesc::from_type(a.to_type())), span))
            .collect();
        let call = Node(NodeKind::Call(Box::new(callee), args), span);
        self.resolve_type(&TypeDesc::Expr(Box::new(call)))
    }

    /// Reads the calls a condition makes, so what they promised is waiting
    /// before the block they guard is walked.    ///
    /// Every call in the condition is read, not only the ones standing where
    /// truth flows through -- the rest are simply never picked up by
    /// `take_condition_facts`, and reading them here costs nothing but the walk.
    fn infer_condition_calls(&mut self, cond: &Expr) {
        struct Calls<'ctx, 'a>(&'ctx mut TypeCheckerCtx<'a>);
        impl Visitor for Calls<'_, '_> {
            fn visit_node(&mut self, expr: &Expr) {
                if let NodeKind::Call(callee, args) = &expr.0
                    && !self.0.tables.pipe_operands.contains(&expr.1)
                    && let Node(NodeKind::Access(path), span) = &**callee
                {
                    // The branch below is checked after its condition, so the
                    // narrowing has to be waiting before the block is walked.
                    if let Some((targ, target)) = is_parts(path, args) {
                        let want = self.0.resolve_type(targ);
                        self.0.narrow_is(target, &want);
                    }
                    self.0.infer_call(path, *span, args);
                }
            }
        }
        cond.visit(&mut Calls(self));
    }

    /// What a block guarded by a condition may take as known.
    ///
    /// `holds` says whether the condition is known to hold -- the block a
    /// condition guards sees it hold, and the `else` sees it fail -- and the
    /// walk follows the operators that carry truth to find what pins the
    /// outcome down: the calls, whose promises are waiting in `pending`, and
    /// comparisons with a literal, which are read here. A promise read the
    /// other way round is read as its negation, where it has one.
    fn condition_facts(&self, cond: &Expr, holds: bool) -> Vec<Constraint> {
        let mut items = vec![];
        truth_items(cond, holds, &mut items);
        // An element claim answers against the type as the batch finds it,
        // while a literal claim folds into what is already known when it is
        // applied. So the element claims go first and the literal ones carve
        // them down: `x ~= nil and x[0] == "a"` has to end with both read,
        // rather than with whichever was written first.
        let mut element_facts = vec![];
        let mut facts = vec![];
        for item in items {
            match &(item) {
                Truth::Call(span, settles) => {
                    for (pending_span, c) in &self.tables.pending {
                        if pending_span.start.at_char < span.start.at_char
                            || pending_span.end.at_char > span.end.at_char
                        {
                            continue;
                        }
                        facts.extend(if *settles { Some(c.clone()) } else { negate(c) });
                    }
                }
                Truth::Const(name, value, is_equal) => {
                    // `==` is a method when either side is table-shaped, and a
                    // metatable may say a table equals anything, so only a type
                    // that cannot hold one is read
                    if !cannot_mask_equality(&self.declared_type(&name).unwrap_or(Type::Any)) {
                        continue;
                    }
                    // `nil` is not a literal type here: the union of a nilable
                    // annotation holds `Type::Nil` itself, and `x == nil` has to
                    // remove that member rather than a singleton that spells it
                    let ty = if *value == ConstValue::Nil {
                        Type::Nil
                    } else {
                        Type::Literal(value.clone())
                    };
                    facts.push(if *is_equal {
                        Constraint::Is(Subject::Local(name.clone()), ty)
                    } else {
                        Constraint::IsNot(Subject::Local(name.clone()), ty)
                    });
                }
                Truth::Element(name, steps, value, is_equal) => {
                    let declared = self.declared_type(&name).unwrap_or(Type::Any);
                    let current = self
                        .fact(&name)
                        .filter(|f| self.accepts(&declared, f))
                        .unwrap_or(declared);
                    if let Some(narrowed) = narrow_by_path(&current, &steps, &value, *is_equal)
                        && narrowed != Type::Never
                        && narrowed != current
                    {
                        element_facts.push(Constraint::Is(Subject::Local(name.clone()), narrowed));
                    }
                }
                Truth::Variant(name, variant, is_equal) => {
                    if !is_equal {
                        continue;
                    }
                    let declared = self.declared_type(&name).unwrap_or(Type::Any);
                    if let TypeKind::Enum {
                        id,
                        name: en,
                        args,
                        module,
                        ..
                    } = &(declared).kind
                    {
                        facts.push(Constraint::Is(
                            Subject::Local(name.clone()),
                            Type::new(TypeKind::Enum {
                                id: *id,
                                name: en.clone(),
                                args: args.clone(),
                                module: module.clone(),
                                variant: Some(variant.clone()),
                            }),
                        ));
                    }
                }
                Truth::Typeof(name, steps, kind, is_equal) => {
                    let declared = self.declared_type(&name).unwrap_or(Type::Any);
                    let current = self
                        .fact(&name)
                        .filter(|f| self.accepts(&declared, f))
                        .unwrap_or(declared);
                    let narrowed = if steps.is_empty() {
                        narrow_by_typeof(&current, kind.as_ref(), *is_equal)
                    } else {
                        // `typeof(x.a) == "int"` narrows that member and keeps
                        // the holder around it, so the branch reads `x.a` as an
                        // `int` while the rest of `x` is unchanged.
                        narrow_by_typeof_path(&current, steps, kind, *is_equal)
                            .unwrap_or(current.clone())
                    };
                    if narrowed != Type::Never && narrowed != current {
                        facts.push(Constraint::Is(Subject::Local(name.clone()), narrowed));
                    }
                }
                Truth::Compare(name, cmp, value) => {
                    let declared = self.declared_type(&name).unwrap_or(Type::Any);
                    let current = self
                        .fact(&name)
                        .filter(|f| self.accepts(&declared, f))
                        .unwrap_or(declared);
                    let narrowed = narrow_by_cmp(&current, *cmp, &value);
                    if narrowed != Type::Never && narrowed != current {
                        facts.push(Constraint::Is(Subject::Local(name.clone()), narrowed));
                    }
                }
            }
        }
        element_facts.append(&mut facts);
        element_facts
    }

    /// Checks what was written against the parameters it was offered to: a
    /// parameter still mentioning a variable is the solver's, and the rest
    /// parameter is collected into a pack by the solver.
    fn check_args(&mut self, params: &[Type], arg_types: &[Type], args: &[Expr], call_span: Span) {
        for (idx, formal) in params.iter().enumerate() {
            let Some(actual) = arg_types.get(idx) else {
                break;
            };
            if mentions_param(formal)
                // `any` is the escape hatch and an empty literal says nothing
                // about its elements yet; everything else -- `unknown` and
                // `nil` included -- is what the parameter has to take. A
                // nilable empty table is not that placeholder: nil is one of
                // the values it may hold, so the parameter still has to take it.
                || matches!(&actual.kind, TypeKind::Any)
                || (!actual.is_nilable()
                    && matches!(
                        &(actual).kind,
                        TypeKind::Array(None)
                            | TypeKind::Table(None, None, None)
                            | TypeKind::Record(..)
                    ))
            {
                continue;
            }
            let cv = match args.get(idx) {
                Some(Node(NodeKind::Literal(cv), _)) => Some(cv.clone()),
                _ => None,
            };
            let checked = type_has_pattern(formal)
                .then(|| pattern_check_actual(args.get(idx), actual))
                .flatten()
                .unwrap_or_else(|| actual.clone());
            if !self.from_implicit_unknown(args.get(idx))
                && !self.accepts_value(formal, &checked, cv.as_ref())
            {
                self.err(
                    DukaSemanticError::TypeMismatchArg(
                        self.display_type(formal),
                        self.display_type(actual),
                    ),
                    args.get(idx).map(|e| e.1).unwrap_or(call_span),
                );
            }
        }
    }

    /// Records what each type parameter of a generic call solved to, and what the
    /// `where` had to say.
    fn record_bindings(
        &mut self,
        call_span: Span,
        decl: &GenericDecl,
        solution: &solver::Solution,
        concepts: &[Box<str>],
        matched: &[(Box<str>, Type)],
    ) {
        if !self.returns.collect_mode {
            let mut bindings: Vec<GenericBinding> = decl
                .params
                .iter()
                .enumerate()
                .filter_map(|(i, param)| {
                    let name = param.0.0.as_str();
                    let value = solution.bindings.get(name)?;
                    // A bound is written in one of two places -- the list after
                    // folded into the list by the parser, so one place to read
                    let bound = decl
                        .bounds
                        .get(i)
                        .and_then(|b| b.as_ref())
                        .map(|b| solution.substitute(b).to_string());
                    Some(GenericBinding {
                        name: name.to_owned().into_boxed_str(),
                        value: value.to_string().into_boxed_str(),
                        bound: bound.map(Into::into),
                        kind: BindingKind::Parameter,
                        value_type: Some(std::sync::Arc::new(value.clone())),
                    })
                })
                .collect();
            // `where type C = E` names a type in the signature above, so it
            // answers alongside the parameters. The right-hand side was resolved
            // while the declaration was in scope, so only the call's own types
            // have to be substituted now.
            for (names, resolved) in decl.binds.iter() {
                let substituted = solution.substitute(resolved);
                // each name is reported with what its own place holds, which for a
                // pattern is not the whole value: `type [C, _] = [V, T]` says
                // `C = V`, and `_` says nothing at all because it binds nothing
                for bind in destructuring::bind(names, &substituted) {
                    let destructuring::Bind::Named(name, found) = bind else {
                        continue;
                    };
                    let found = found.unwrap_or_else(|| substituted.clone());
                    bindings.push(GenericBinding {
                        name: name.0.into_boxed_str(),
                        value: found.to_string().into_boxed_str(),
                        bound: None,
                        kind: BindingKind::TypeBinding,
                        value_type: Some(std::sync::Arc::new(found)),
                    });
                }
            }
            // A concept output is a type the signature and the body read, so it
            // belongs beside the `type` bindings the reader already sees.
            for (name, ty) in matched {
                bindings.push(GenericBinding {
                    name: name.clone(),
                    value: ty.to_string().into_boxed_str(),
                    bound: None,
                    kind: BindingKind::TypeBinding,
                    value_type: Some(std::sync::Arc::new(ty.clone())),
                });
            }
            for name in concepts {
                bindings.push(GenericBinding {
                    name: name.clone(),
                    value: "true".into(),
                    bound: None,
                    kind: BindingKind::Concept,
                    value_type: None,
                });
            }
            if !bindings.is_empty() {
                self.tables.generic_bindings.push((call_span, bindings));
            }
        }
    }

    /// Records what the type variables of a signature solved to.
    fn record_signature_bindings(
        &mut self,
        call_span: Span,
        ft: &FunctionType,
        solution: &solver::Solution,
    ) {
        if self.returns.collect_mode || ft.type_vars.is_empty() {
            return;
        }
        let bindings: Vec<GenericBinding> = ft
            .type_vars
            .iter()
            .filter_map(|var| {
                let value = solution.bindings.get(&var.name)?;
                Some(GenericBinding {
                    name: var.name.clone(),
                    value: value.to_string().into_boxed_str(),
                    bound: var
                        .bound
                        .as_deref()
                        .map(|bound| solution.substitute(bound).to_string().into_boxed_str()),
                    kind: BindingKind::Parameter,
                    value_type: Some(std::sync::Arc::new(value.clone())),
                })
            })
            .collect();
        if !bindings.is_empty() {
            self.tables.generic_bindings.push((call_span, bindings));
        }
    }

    /// The name of an applied concept, which is what a reader wants: a concept
    /// is an expression, not a type, so there is nothing to substitute into.
    fn concept_name(cond: &Expr) -> Option<&str> {
        let path = match &cond.0 {
            NodeKind::Call(callee, _) => match &callee.0 {
                NodeKind::Access(path) => path,
                _ => return None,
            },
            NodeKind::Access(path) => path,
            _ => return None,
        };
        match &**path {
            Path::Base((name, _)) => Some(name.as_str()),
            _ => None,
        }
    }

    /// The solver reports diagnostics against the type parameter's own span,
    /// which is its declaration. That is where the reader cannot act, so every
    /// one of them is re-spanned onto the call that produced it.
    fn report_solution(&mut self, solution: &solver::Solution) {
        for diagnostic in &solution.diagnostics {
            match diagnostic {
                solver::Diagnostic::Ambiguous { name, .. } => {
                    self.err(
                        DukaSemanticError::TypeParamUnresolved(name.clone()),
                        solution.span,
                    );
                }
                solver::Diagnostic::BoundViolated {
                    name,
                    bound,
                    candidate,
                    ..
                } => {
                    self.err(
                        DukaSemanticError::TypeParamBoundViolated(
                            name.clone(),
                            bound.to_string(),
                            candidate.to_string(),
                        ),
                        solution.span,
                    );
                }
                solver::Diagnostic::ArityMismatch {
                    expected, given, ..
                } => {
                    self.err(
                        DukaSemanticError::TypeArgArityMismatch(*expected, *given),
                        solution.span,
                    );
                }
            }
        }
    }

    /// What a call's arguments say about the signature: one constraint per
    /// fixed parameter, and the whole tail for a rest parameter that names a
    /// pack. The tail is read as one tuple because that is what the pack holds,
    /// which is also what a `...T` return hands back.
    #[allow(clippy::too_many_arguments)]
    fn constrain_arguments(
        &self,
        ft: &FunctionType,
        arg_types: &[Type],
        args_var_arg: Option<&Type>,
        args: &[Expr],
        vars: &[solver::VarDecl],
        solver: &mut solver::Solver,
        call_span: Span,
    ) -> Vec<Type> {
        let actuals = self.literal_actuals(&ft.params, arg_types, args, vars);
        solver.constrain_call(&ft.params, &actuals, call_span);
        if let Some(bind) = &ft.var_arg_bind
            && vars
                .iter()
                .any(|v| v.name.as_ref() == bind.as_ref() && v.mode == TypeVarMode::Pack)
        {
            let start = ft.params.len().min(arg_types.len());
            let items = arg_types[start..].to_vec();
            solver.constrain_tail(
                &Type::Param(bind.clone()),
                &Type::TypeTuple(items, args_var_arg.map(|t| Box::new(t.clone()))),
                call_span,
            );
        }
        actuals
    }

    /// Answers a call to a signature that declares type parameters.
    fn decl_of(&self, ft: &FunctionType) -> Option<GenericDecl> {
        let decl = ft.decl.as_ref()?;
        let params = decl
            .params
            .iter()
            .map(|p| {
                TypeParam(
                    (p.name.0.to_string(), p.name.1),
                    p.bound
                        .as_ref()
                        .map(|b| typeexpr::type_expr_to_type_desc(b)),
                    p.default
                        .as_ref()
                        .map(|d| typeexpr::type_expr_to_type_desc(d)),
                    TypeParamMode::from_type_var(p.mode),
                    TypeParamBehavior::from_type_var(p.behavior),
                )
            })
            .collect();
        let constraints = decl
            .wheres
            .iter()
            .filter_map(|w| match w {
                FnWhere::Bound(name, ty) => Some(WhereClause::Bound(
                    (name.to_string(), Span::EMPTY),
                    Box::new(typeexpr::type_expr_to_type_desc(ty)),
                    Span::EMPTY,
                )),
                FnWhere::Require(e) => Some(WhereClause::Require(
                    Box::new(typeexpr::type_expr_to_expr(e)),
                    Span::EMPTY,
                )),
                FnWhere::Match(names, e) => Some(WhereClause::Match(
                    typeexpr::type_destructuring_to_ast(names),
                    Box::new(typeexpr::type_expr_to_expr(e)),
                    Span::EMPTY,
                )),
                FnWhere::Bind(..) => None,
            })
            .collect();
        // A declaration reached through a module has no analysis of its own
        // here, so its bounds are read back from the shared IR. A shape the IR
        // cannot resolve to a concrete type stays `any`, which is a bound that
        // constrains nothing rather than a reason to refuse the call.
        let bounds = decl
            .params
            .iter()
            .map(|p| {
                p.bound
                    .as_ref()
                    .map(|b| typeexpr::type_expr_to_type_desc(b).as_type())
            })
            .collect::<Box<[_]>>();
        let binds = decl
            .wheres
            .iter()
            .filter_map(|w| match w {
                FnWhere::Bind(names, ty) => Some((
                    typeexpr::type_destructuring_to_ast(names),
                    typeexpr::type_expr_to_type_desc(ty).as_type(),
                )),
                _ => None,
            })
            .collect::<Box<[_]>>();
        let ensure = decl
            .ensure
            .as_ref()
            .map(|e| Box::new(typeexpr::type_expr_to_expr(e)));
        let returns = decl.returns.as_ref().map(|r| ReturnAnnotation {
            tys: r.tys.iter().map(typeexpr::type_expr_to_type_desc).collect(),
            var_arg: r.var_arg,
            var_arg_bind: r
                .var_arg_bind
                .as_ref()
                .map(|n| (n.to_string(), Span::EMPTY)),
            span: Span::EMPTY,
            ensure: r
                .ensure
                .as_ref()
                .map(|e| (Box::new(typeexpr::type_expr_to_expr(e)), Span::EMPTY)),
            concept: r.concept,
        });
        Some(GenericDecl {
            params,
            bounds,
            binds,
            constraints,
            ensure,
            returns,
        })
    }

    fn solve_signature(
        &mut self,
        ft: &FunctionType,
        arg_types: &[Type],
        args_var_arg: Option<&Type>,
        args: &[Expr],
        call_span: Span,
        given: Vec<Type>,
        name: Option<&str>,
    ) -> Option<Multi> {
        if ft.type_vars.is_empty() {
            return None;
        }
        let ft = &ft.param_view();
        // The callee's `T` is not the caller's `T`: the signature is renamed
        // for this call and the answer renamed back, so a generic callee cannot
        // capture a name from the scope it is called in.
        let (fresh, back) = solver::freshen(ft);
        let vars = Self::signature_vars(&fresh);
        let mut solver = Solver::new(vars.clone())
            .with_objects(self.env.objects)
            .with_fn_types(self.env.strict.fn_types);
        let actuals = self.constrain_arguments(
            &fresh,
            arg_types,
            args_var_arg,
            args,
            &vars,
            &mut solver,
            call_span,
        );
        let solved = solver.solve(given, call_span);
        // The returns are read while the names are still distinct: `T` in a
        // solved value may be the caller's, and expanding it as the callee's
        // variable would turn `[SSS<T>]` into `SSS<[SSS<T>]>`.
        let mut multi = solved.returns_of(&fresh);
        let mut solution = solved.clone();
        solution.rename_back(&back);
        self.record_reified_call(call_span, args.len(), args_var_arg.is_some(), ft, &solution);
        self.report_solution(&solution);
        self.check_generic_args(&ft.params, &actuals, args, &solution);
        // A member reached through a value has no declaration beside its
        // signature, so the solved variables are read off the signature itself.
        // That is what lets a hover on `push` say what `T` was this time.
        self.record_signature_bindings(call_span, ft, &solution);
        if let Some(decl) = self.decl_of(ft) {
            let (concepts, matched) = self.discharge_where(&decl.constraints, &solution, call_span);
            self.record_bindings(call_span, &decl, &solution, &concepts, &matched);
            self.apply_ensure(&decl, &ft.params, args, &solution, call_span);
        }
        if let Some(name) = name
            && let Some(rules) = self.env.builtin_rules.get(name).cloned()
        {
            self.apply_builtin_rules(&rules, &ft.params, args, &solution, call_span, &mut multi);
        }
        Some(multi)
    }

    /// What a callish call means, which is not a call at all.
    ///
    /// `spawn` starts a coroutine and hands back a handle to it, `go` switches
    /// to one and `yield` gives control back from the running one. A coroutine
    /// is a thing of its own, so it has a type of its own.
    fn infer_callish(&mut self, callish: &str, args: &[Expr], call_span: Span) -> Multi {
        if let Some(set) = self.returns.eff_collect.last_mut()
            && let Err(e) = set.with(Effect::Control)
        {
            self.err(DukaSemanticError::EffectDenied(e.name().into()), call_span);
        }
        match callish {
            ccallish::SPAWN => {
                if let Some(arg) = args.first() {
                    let ty = self.infer_expr(arg);
                    if !matches!(&(ty).kind, TypeKind::Function(..) | TypeKind::Any) {
                        self.err(
                            DukaSemanticError::TypeMismatchArg(
                                "a function".to_owned(),
                                ty.to_string(),
                            ),
                            arg.1,
                        );
                    }
                }
                (vec![Type::Coroutine], None)
            }
            ccallish::GO => {
                if let Some(arg) = args.first() {
                    let ty = self.infer_expr(arg);
                    if !matches!(&(ty).kind, TypeKind::Coroutine | TypeKind::Any) {
                        self.err(
                            DukaSemanticError::TypeMismatchArg(
                                "a coroutine".to_owned(),
                                ty.to_string(),
                            ),
                            arg.1,
                        );
                    }
                }
                (vec![], None)
            }
            // what a coroutine yields is sent to whoever resumed it, and the
            // runtime hands the values back where they are asked for
            ccallish::YIELD => (vec![], Some(Box::new(Type::Any))),
            _ => {
                let _ = call_span;
                (vec![Type::Any], None)
            }
        }
    }

    fn infer_call(&mut self, path: &Path, call_span: Span, args: &[Expr]) -> Option<Multi> {
        if let Path::Base((name, span)) = path {
            match name.as_str() {
                cpar::REQUIRE => {
                    return Some((vec![self.require_value(args)], None));
                }
                cpar::SET_METATABLE => {
                    if let Some(set) = self.returns.eff_collect.last_mut()
                        && set.with(Effect::Mutable).is_err()
                    {
                        self.err(
                            DukaSemanticError::EffectDenied(Effect::Mutable.name().into()),
                            *span,
                        );
                    }
                    return Some((vec![self.set_metatable_value(args)], None));
                }
                cpar::GET_METATABLE => return Some((vec![self.metatable_of(args)], None)),
                _ => {}
            }
        }

        if let Some(callish) = path.is_callish() {
            return Some(self.infer_callish(callish, args, call_span));
        }

        // `reify.<T>()` is the value T names, or a validator for the set it
        // describes. The rewrite replaces the call after checking, so the type
        // has to be the one the replacement will have.
        if self.feature_enabled("reify-type")
            && args.is_empty()
            && let Some((targ, _)) = reify_parts(path)
        {
            let ty = self.resolve_type(targ);
            return Some((vec![reified_type(&ty)], None));
        }

        if args.is_empty() && reflect_of_parts(path).is_some() {
            return Some((vec![Type::Any], None));
        }

        // `is.<T>(x)` answers whether x is a T. What it *narrows* is the
        // branch's business, recorded by the walk; the call itself is a bool.
        if matches!(path, Path::Base((n, _)) if n == cpar::IS)
            || is_parts(path, args).is_some()
            || matches!(path, Path::Chain(base, PathSuffix::TypeArgs(..))
                if matches!(base.as_ref(), Path::Base((n, _)) if n == cpar::IS))
        {
            let _ = self.infer_expr_list(args);
            return Some((vec![Type::Bool], None));
        }

        let (arg_types, args_var_arg) = self.infer_expr_list(args);
        let call_span = call_span.cover(path.get_span());
        match &(path) {
            Path::Base((name, span)) => {
                let sig = self.lookup_type(&name)?;
                // a call through `unknown` cannot read a signature off it, and
                // what comes back is unknown too rather than `any`
                if sig == Type::Unknown {
                    return Some((vec![Type::Unknown], None));
                }
                let Some(ft) = Self::as_function(&sig) else {
                    // a table (or a class instance) with a `__call` is callable:
                    // what the call hands back is what the metamethod returns
                    if let Some(ret) = self.meta_result(&sig, MetaMethod::Call.name(), *span) {
                        return Some((vec![ret], None));
                    }
                    if !callable_shape_unknown(&sig) {
                        let shown = self.display_type(&sig);
                        self.err(DukaSemanticError::NotCallable(shown.into()), call_span);
                    }
                    return Some((vec![Type::Any], None));
                };
                self.merge_callee_effects(&sig, *span);
                self.check_call_arity(&ft, arg_types.len(), args_var_arg.is_some(), call_span);

                // A name bound to a generic function value has no declaration
                // in the name table, but its signature id still points at the
                // where-clauses. Read them off the type so a call through a
                // binding (e.g. a curried function) discharges them too.
                let decl = self
                    .tables
                    .generic_fns
                    .get(name.as_str())
                    .cloned()
                    .or_else(|| self.decl_of(&ft));
                let rules = self.env.builtin_rules.get(name.as_str()).cloned();

                if ft.type_vars.is_empty() && decl.is_none() {
                    self.check_args(&ft.params, &arg_types, args, call_span);

                    if let Some(rules) = &rules {
                        let mut solver = solver::Solver::new(vec![]);
                        let solution = solver.solve(vec![], call_span);

                        let mut returns = (ft.returns.into_vec(), ft.return_var_arg);
                        self.apply_builtin_rules(
                            rules,
                            &ft.params,
                            args,
                            solution,
                            call_span,
                            &mut returns,
                        );
                        return Some(returns);
                    }

                    return Some((ft.returns.into_vec(), ft.return_var_arg));
                }

                let ft = ft.param_view();
                // Renamed for this call: the callee's `T` and the caller's `T`
                // are different variables that happen to share a name.
                let (fresh, back) = solver::freshen(&ft);
                let vars = Self::signature_vars(&fresh);
                let mut solver = solver::Solver::new(vars.clone())
                    .with_objects(self.env.objects)
                    .with_fn_types(self.env.strict.fn_types);
                let actuals = self.constrain_arguments(
                    &fresh,
                    &arg_types,
                    args_var_arg.as_deref(),
                    args,
                    &vars,
                    &mut solver,
                    call_span,
                );
                let solved = solver.solve(vec![], call_span);
                // Read before the names are folded back: the answer may hold
                // the caller's `T` beside the callee's, and only the fresh
                // names tell them apart.
                let mut returns = solved.returns_of(&fresh);
                let mut solution = solved.clone();
                solution.rename_back(&back);
                self.record_reified_call(
                    call_span,
                    args.len(),
                    args_var_arg.is_some(),
                    &ft,
                    &solution,
                );

                self.report_solution(&solution);
                if let Some(decl) = &decl {
                    // a declaration beside the signature is checked against
                    // what the variables solved to, so the argument has to fit
                    // the type it was given
                    self.check_generic_args(&ft.params, &actuals, args, &solution);
                    self.apply_ensure(decl, &ft.params, args, &solution, call_span);
                    // the call reads its own `where`: the solution answers the
                    // variables, a `type` clause is evaluated here, and the
                    // return annotation is read in that same scope. A generic
                    // return is a call-time answer, not the declaration's.
                    self.scopes.types.push(HashMap::new());
                    for (name, ty) in &solution.bindings {
                        self.scopes
                            .types
                            .last_mut()
                            .expect("a scope was just pushed")
                            .insert(name.clone(), ty.clone());
                    }
                    let (concepts, matched) =
                        self.discharge_where(&decl.constraints, &solution, call_span);
                    if let Some(r) = &decl.returns {
                        let tys = r
                            .tys
                            .iter()
                            .map(|t| self.resolve_type(t))
                            .collect::<Vec<_>>();
                        let mut var_arg = r.var_arg.then(|| Box::new(Type::Any));
                        let mut tys = tys;
                        // `: ...Rs` is where a tuple becomes slots; the pack is
                        // what this call solved `Rs` to
                        if let Some(bind) = &r.var_arg_bind {
                            let found =
                                solution.bindings.get(bind.0.as_str()).cloned().or_else(|| {
                                    self.scopes
                                        .types
                                        .last()
                                        .and_then(|f| f.get(bind.0.as_str()).cloned())
                                });
                            if let Some(found) = found {
                                match splice_tail(&found) {
                                    Some((tail, rest)) => {
                                        tys.extend(tail.iter().map(|t| solution.substitute(t)));
                                        var_arg = rest;
                                    }
                                    None => self.err(
                                        DukaSemanticError::CannotSplice(found.to_string()),
                                        call_span,
                                    ),
                                }
                            }
                        }
                        returns = (tys, var_arg);
                    }
                    self.scopes.types.pop();
                    self.record_bindings(call_span, decl, &solution, &concepts, &matched);
                } else {
                    // a signature on its own is checked as it is written: the
                    // parameters that name a variable are the solver's business
                    self.check_generic_args(&ft.params, &actuals, args, &solution);
                }
                if let Some(rules) = rules {
                    self.apply_builtin_rules(
                        &rules,
                        &ft.params,
                        args,
                        &solution,
                        call_span,
                        &mut returns,
                    );
                }

                Some(returns)
            }
            Path::Chain(receiver, PathSuffix::TypeArgs(ty_args, _)) => {
                let given: Vec<Type> = ty_args.iter().map(|a| self.resolve_type(a)).collect();
                // `push.<string>(...)` names a member, not a top-level function:
                // the receiver is read like any other member call and the written
                // type arguments are handed to the same solver.
                match receiver.as_ref() {
                    Path::Chain(inner, PathSuffix::Dot((name, name_span))) => self.member_call(
                        inner,
                        name,
                        *name_span,
                        call_span,
                        &arg_types,
                        args_var_arg.as_deref(),
                        args,
                        true,
                        given,
                    ),
                    Path::Chain(inner, PathSuffix::Colon((name, name_span))) => self.member_call(
                        inner,
                        name,
                        *name_span,
                        call_span,
                        &arg_types,
                        args_var_arg.as_deref(),
                        args,
                        false,
                        given,
                    ),
                    Path::Base((fname, span)) => {
                        let sig = self.lookup_type(fname)?;
                        if sig == Type::Unknown {
                            return Some((vec![Type::Unknown], None));
                        }
                        let Some(ft) = Self::as_function(&sig) else {
                            if let Some(ret) =
                                self.meta_result(&sig, MetaMethod::Call.name(), *span)
                            {
                                return Some((vec![ret], None));
                            }
                            if !callable_shape_unknown(&sig) {
                                let shown = self.display_type(&sig);
                                self.err(DukaSemanticError::NotCallable(shown.into()), call_span);
                            }
                            return Some((vec![Type::Any], None));
                        };
                        self.merge_callee_effects(&sig, *span);
                        self.check_call_arity(
                            &ft,
                            arg_types.len(),
                            args_var_arg.is_some(),
                            call_span,
                        );
                        // The declaration beside the signature is only what the
                        // signature cannot say: the `where` list and the postcondition.
                        let decl = self.tables.generic_fns.get(fname.as_str()).cloned();
                        if ft.type_vars.is_empty() && decl.is_none() {
                            self.check_args(&ft.params, &arg_types, args, call_span);
                            return Some((ft.returns.into_vec(), ft.return_var_arg));
                        }
                        // The variables are the ones the signature declares, and they
                        // are solved for the same way wherever the signature came from.
                        let ft = ft.param_view();
                        // Renamed for this call, so the callee's `T` cannot be read
                        // as the `T` of the scope the call is written in.
                        let (fresh, back) = solver::freshen(&ft);
                        let vars = Self::signature_vars(&fresh);
                        let mut solver = solver::Solver::new(vars.clone())
                            .with_objects(self.env.objects)
                            .with_fn_types(self.env.strict.fn_types);
                        let actuals = self.literal_actuals(&fresh.params, &arg_types, args, &vars);
                        self.constrain_arguments(
                            &fresh,
                            &arg_types,
                            args_var_arg.as_deref(),
                            args,
                            &vars,
                            &mut solver,
                            call_span,
                        );
                        let solved = solver.solve(given, call_span);
                        // Read before the names are folded back: the answer may
                        // hold the caller's `T` beside the callee's, and only the
                        // fresh names tell them apart.
                        let returns_from_sig = solved.returns_of(&fresh);
                        let mut solution = solved.clone();
                        solution.rename_back(&back);
                        self.record_reified_call(
                            call_span,
                            args.len(),
                            args_var_arg.is_some(),
                            &ft,
                            &solution,
                        );
                        self.report_solution(&solution);
                        if let Some(decl) = &decl {
                            // a declaration beside the signature is checked against
                            // what the variables solved to, so the argument has to fit
                            // the type it was given
                            self.check_generic_args(&ft.params, &actuals, args, &solution);
                            self.apply_ensure(decl, &ft.params, args, &solution, call_span);
                            // the `where` is discharged first because a concept is one of the
                            // obligations the answer has to list, and reading it is the only
                            // way to know which of them this call actually discharged
                            let (concepts, matched) =
                                self.discharge_where(&decl.constraints, &solution, call_span);
                            self.record_bindings(call_span, decl, &solution, &concepts, &matched);
                        } else {
                            // a signature on its own is checked as it is written: the
                            // parameters that name a variable are the solver's business
                            self.check_args(&ft.params, &actuals, args, call_span);
                        }

                        Some(returns_from_sig)
                    }
                    _ => Some((vec![Type::Any], None)),
                }
            }
            Path::Chain(receiver, PathSuffix::Colon((mname, mspan))) => {
                let (mname, mspan) = (String::from(mname), *mspan);
                self.member_call(
                    &receiver,
                    &mname,
                    mspan,
                    call_span,
                    &arg_types,
                    args_var_arg.as_deref(),
                    args,
                    false,
                    vec![],
                )
            }

            Path::Chain(receiver, PathSuffix::Dot((name, name_span))) => {
                let (name, name_span) = (String::from(name), *name_span);
                if name == csugar::NEW_FUNC
                    && let Some(obj) = self.receiver_object(&receiver)
                    && self
                        .object_class(&obj)
                        .is_some_and(|c| c.type_params.is_empty())
                {
                    // a factory hands back the class it was read off, whatever
                    // module declared it -- and the arguments are the ones its
                    // `init` takes
                    if let Some(init) = self.find_method(&obj, csugar::INIT_FUNC) {
                        self.check_call_arity(
                            &init.sig,
                            arg_types.len(),
                            args_var_arg.is_some(),
                            call_span,
                        );
                        self.check_args(&init.sig.params, &arg_types, args, call_span);
                    }
                    return Some((vec![obj], None));
                }
                self.member_call(
                    &receiver,
                    &name,
                    name_span,
                    call_span,
                    &arg_types,
                    args_var_arg.as_deref(),
                    args,
                    true,
                    vec![],
                )
            }

            Path::Expr(callee) => {
                let TypeKind::Function(Some(ft)) = &(self.infer_expr(&callee)).kind else {
                    return None;
                };
                self.merge_callee_fn_effects(&ft, callee.1);
                self.check_call_arity(&ft, arg_types.len(), args_var_arg.is_some(), call_span);
                // A signature that declares variables is solved for at the call
                // site, wherever it came from -- including a function reached
                // through a value rather than by name.
                if let Some(multi) = self.solve_signature(
                    &ft,
                    &arg_types,
                    args_var_arg.as_deref(),
                    args,
                    call_span,
                    vec![],
                    None,
                ) {
                    return Some(multi);
                }
                self.check_args(&ft.params, &arg_types, args, call_span);
                Some((ft.returns.clone().into_vec(), ft.return_var_arg.clone()))
            }

            _ => None, // FIXME,
        }
    }

    /// `recv.name(...)`: an object method when the receiver is an object, a
    /// function stored in a record or table otherwise
    fn member_call(
        &mut self,
        receiver: &Path,
        name: &str,
        name_span: Span,
        call_span: Span,
        arg_types: &[Type],
        args_var_arg: Option<&Type>,
        args: &[Expr],
        receiver_written: bool,
        given: Vec<Type>,
    ) -> Option<Multi> {
        if let Some(obj) = self.receiver_object(receiver)
            && let Some(mut m) = self.find_method(&obj, name)
        {
            self.merge_fn_effects(&mut m.sig, m.body_span);
            self.merge_callee_fn_effects(&m.sig, name_span);
            // a method of a class in another module is recorded against that
            // module's table, which is where its `ObjectType` lives
            if let TypeKind::Object {
                id, module: None, ..
            } = &(obj).kind
            {
                self.tables.links.push(MethodLink {
                    call_span,
                    name_span,
                    decl_span: m.span,
                    owner: *id,
                });
            }
            // a method called through a class name is measured with the
            // receiver in front of the parameters it was written with
            // a static method is a plain function that happens to sit on the class, so
            // only an instance method called with `.` has the receiver written
            // out in front of its parameters
            let sig = Self::signature_as_called(&m.sig, receiver_written && !m.is_static);
            self.check_call_arity(&sig, arg_types.len(), args_var_arg.is_some(), call_span);
            self.check_args(&sig.params, arg_types, args, call_span);
            if let Some(multi) = self.solve_signature(
                &sig,
                arg_types,
                args_var_arg,
                args,
                call_span,
                given,
                Some(name),
            ) {
                return Some(multi);
            }
            return self.return_type_of(&m.sig);
        }
        let recv = self.type_of_path(receiver);
        if recv == Type::Unknown {
            return Some((vec![Type::Unknown], None));
        }

        let bang_missing = match &(recv).kind {
            TypeKind::UserData { name: ud, mt } if ud.as_ref() == ctype::BANG_TRAIT => !mt
                .as_deref()
                .is_some_and(|m| type_table_member(m, name).is_some()),
            _ => false,
        };
        if bang_missing {
            self.err(
                DukaSemanticError::NoSuchMember(ctype::BANG_TRAIT.into(), name.into()),
                name_span,
            );
            return None;
        }
        let member = self.member_type(&recv, name);
        let Some(ft) = Self::as_function(&member) else {
            if let Some(ret) = self.meta_result(&member, MetaMethod::Call.name(), name_span) {
                return Some((vec![ret], None));
            }
            if !callable_shape_unknown(&member) {
                let shown = self.display_type(&member);
                self.err(DukaSemanticError::NotCallable(shown.into()), name_span);
            }
            return None;
        };
        self.merge_callee_effects(&member, name_span);
        // A userdata's instance methods take the receiver as their first
        // argument, and the `:` form hands the receiver over itself: what is
        // written after the colon is the rest of the arguments. A static method
        // has no receiver to skip, because it was written without one.
        //
        // A table method written `function(Self, ...)` is the same shape: `:`
        // hands it the table, so the `Self` parameter is the receiver.
        let static_method = match &(recv).kind {
            TypeKind::UserData { name: ud, .. } => {
                self.env.userdata_types.get(ud.as_ref()).is_some_and(|ms| {
                    ms.iter()
                        .any(|(m, _, is_static)| m.as_ref() == name && *is_static)
                })
            }
            _ => false,
        };
        let table_receiver = !receiver_written
            && recv.rec_inner().is_some()
            && ft.params.first().is_some_and(|p| p == &recv);
        let ft = if (!receiver_written
            && matches!(&(recv).kind, TypeKind::UserData { .. })
            && !static_method)
            || table_receiver
        {
            FunctionType {
                params: ft.params.iter().skip(1).cloned().collect(),
                ..ft
            }
        } else {
            ft
        };
        self.check_call_arity(&ft, arg_types.len(), args_var_arg.is_some(), call_span);
        if ft.type_vars.is_empty() {
            self.check_args(&ft.params, arg_types, args, call_span);
        }
        // A member that declares type parameters is solved for like any other
        // call: `array.pop` answers the element type of the array it was given.
        if let Some(multi) = self.solve_signature(
            &ft,
            arg_types,
            args_var_arg,
            args,
            call_span,
            given,
            Some(name),
        ) {
            return Some(multi);
        }
        let mut multi = (ft.returns.into_vec(), ft.return_var_arg);
        if let Some(rules) = self.env.builtin_rules.get(name).cloned() {
            let mut solver = solver::Solver::new(vec![]);
            let solution = solver.solve(vec![], call_span);
            self.apply_builtin_rules(&rules, &ft.params, args, solution, call_span, &mut multi);
        }
        Some(multi)
    }

    /// A signature as the call site sees it, which is not always the signature as
    /// it was written.
    ///
    /// An instance method called with `.` is handed the receiver as its first
    /// argument -- `A.init(self, a)` is how a subclass runs its parent's
    /// initializer -- so its parameters are measured one further along than the
    /// same method called with `:`. The receiver has no type: it is the instance
    /// the method works on, not a value handed to it.
    fn signature_as_called(sig: &FunctionType, receiver_written: bool) -> FunctionType {
        if !receiver_written {
            return sig.clone();
        }
        FunctionType {
            params: [Type::Any]
                .into_iter()
                .chain(sig.params.iter().cloned())
                .collect(),
            ..sig.clone()
        }
    }

    fn check_call_arity(&mut self, ft: &FunctionType, got: usize, open_ended: bool, span: Span) {
        if open_ended || !self.mode.final_args {
            return;
        }
        // a signature carries only the named parameters, the rest parameter is
        // `var_arg` and says nothing is required beyond them
        let required = ft
            .required_params
            .unwrap_or(ft.params.len())
            .min(ft.params.len());
        // an argument with no parameter to land in is a mistake in either
        // direction: too few leaves the call short, and too many leaves the
        // surplus with nowhere to go, so it is dropped at runtime rather than
        // refused -- which is why it has to be caught here
        if got < required || (got > ft.params.len() && !ft.var_arg) {
            self.err(
                DukaSemanticError::ArgumentCountMismatch(
                    argument_count(required),
                    argument_count(got),
                ),
                span,
            );
        }
    }
}

/// What a generic signature declared: the variables it solves for, and the
/// `where` list that says what the solution has to satisfy.
#[derive(Debug, Clone)]
struct GenericDecl {
    params: Box<[TypeParam]>,
    /// The bounds as written, resolved while the parameters were in scope.
    /// A call substitutes its solved types into these; resolving them again
    /// there would need the parameters to have leaked into the caller's scope.
    bounds: Box<[Option<Type>]>,
    /// `where type` right-hand sides, resolved while the parameters were in
    /// scope, so a call only has to substitute its own types into them.
    binds: Box<[(Destructuring, Type)]>,
    constraints: Box<[WhereClause]>,
    ensure: Option<Box<Expr>>,
    returns: Option<ReturnAnnotation>,
}

impl std::ops::Deref for GenericDecl {
    type Target = [TypeParam];
    fn deref(&self) -> &[TypeParam] {
        &self.params
    }
}

/// The name a `where` bound is filed under inside a type frame.
///
/// A prefix that cannot be written, so a `where U: Point` cannot shadow a
/// parameter the program actually declared. `Type::Param` already reserves a
/// prefix for its own placeholders, so the two cannot collide either.
#[inline(always)]
fn bound_key(param: &str) -> String {
    format!("{BOUND_PARAM_PREFIX}{param}")
}

const BOUND_PARAM_PREFIX: &str = "\u{1}bound\u{1}";

/// The hidden parameter a reified type travels in. Unspellable, like the bound
/// key, so no declaration can name it and no hover has to hide a user name.
const REIFIED_PARAM_PREFIX: &str = "\u{1}reified\u{1}";

/// The first type parameter a concept expression constrains, if one is named.
fn type_param_of_expr(expr: &Expr) -> Option<Box<str>> {
    struct Walk(Option<Box<str>>);
    impl Visitor for Walk {
        fn visit_node(&mut self, expr: &Expr) {
            if self.0.is_some() {
                return;
            }
            if let NodeKind::TypeLit(td) = &expr.0
                && let Some(name) = type_desc_first_param(td)
            {
                self.0 = Some(name.into());
            }
        }
    }
    let mut w = Walk(None);
    expr.visit(&mut w);
    w.0
}

fn type_desc_first_param(td: &TypeDesc) -> Option<&str> {
    match &(td) {
        TypeDesc::Named(name, _) => Some(&name),
        TypeDesc::Pure(DukaType {
            kind: TypeKind::Param(name),
            ..
        }) => Some(&name),
        _ => None,
    }
}

/// Whether a concept names one of these type parameters.
fn type_expr_names_type_param(expr: &Expr, params: &[Box<str>]) -> bool {
    struct Walk<'a>(&'a [Box<str>], bool);
    impl Visitor for Walk<'_> {
        fn visit_node(&mut self, expr: &Expr) {
            if let NodeKind::TypeLit(td) = &expr.0 {
                self.1 |= type_desc_names_any(td, self.0);
                // A type-level call is held as `TypeDesc::Expr`; the derived
                // TypeDesc visitor does not descend into it.
                if let TypeDesc::Expr(e) = td {
                    self.1 |= type_expr_names_type_param(e, self.0);
                }
            }
            // In a concept expression a bare path names a type: `Addable(T)`
            // mentions the parameter `T`.
            if let NodeKind::Access(path) = &expr.0
                && let Path::Base((name, _)) = &**path
            {
                self.1 |= self.0.iter().any(|p| &**p == &**name);
            }
        }
    }
    let mut w = Walk(params, false);
    expr.visit(&mut w);
    w.1
}

fn type_desc_names_any(td: &TypeDesc, params: &[Box<str>]) -> bool {
    /// Looks for one of the type parameters among the names a type holds.
    struct Walk<'a>(&'a [Box<str>], bool);
    impl Visitor for Walk<'_> {
        fn visit_type_name(&mut self, name: &str, _span: &Span) {
            if self.0.iter().any(|p| p.as_ref() == name) {
                self.1 = true;
            }
        }
    }
    let mut w = Walk(params, false);
    td.visit(&mut w);
    w.1
}

/// Whether a type still mentions a type variable, which only happens inside a
/// generic body where the variable is bound at the call site
fn mentions_param(ty: &Type) -> bool {
    match &(ty).kind {
        TypeKind::Param(_) | TypeKind::Var(_) => true,
        TypeKind::Array(inner) => inner.as_deref().is_some_and(mentions_param),
        TypeKind::Table(k, v, mt) => {
            k.as_deref().is_some_and(mentions_param)
                || v.as_deref().is_some_and(mentions_param)
                || mt.as_deref().is_some_and(mentions_param)
        }
        TypeKind::Union(ts) => ts.iter().any(mentions_param),
        TypeKind::Tuple(ts, rest) => ts.iter().chain(rest.as_deref()).any(mentions_param),
        TypeKind::Record(fields, _) => fields.iter().any(|(_, t)| mentions_param(t)),
        TypeKind::Object { args, .. } => args.iter().any(mentions_param),
        TypeKind::Function(Some(ft)) => ft
            .params
            .iter()
            .chain(ft.returns.iter())
            .any(mentions_param),
        TypeKind::Recursive(inner) => mentions_param(inner),
        _ => false,
    }
}

/// The type variable a parameter is written as, if it is one; `x: C` arrives
/// as `C?` because a written annotation is nilable by default.
fn param_of(ty: &Type) -> Option<&Box<str>> {
    match &(ty).kind {
        TypeKind::Param(name) => Some(name),
        TypeKind::Union(us) => us.iter().find_map(param_of),
        _ => None,
    }
}

fn type_table_member(ty: &Type, name: &str) -> Option<Type> {
    match &(ty).kind {
        TypeKind::Record(fields, _) => fields.iter().find_map(|(key, value)| match key {
            ConstValue::String(key) if key.as_ref() == name.as_bytes() => Some((**value).clone()),
            _ => None,
        }),
        TypeKind::Union(items) => items.iter().find_map(|item| type_table_member(item, name)),
        _ => None,
    }
}

/// `a.b.c = v` splits into the record owner `a.b` and the member `c`
fn assign_target(target: &Path) -> Option<(&Path, &str, Span)> {
    let Path::Chain(owner, PathSuffix::Dot((key, key_span))) = target else {
        return None;
    };
    match owner.as_ref() {
        Path::Base(_) | Path::Chain(..) => Some((owner, key, *key_span)),
        _ => None,
    }
}

/// Names an `export` statement publishes to the importer
fn exported_names(stmt: &NodeKind) -> Vec<(Box<str>, Span)> {
    match stmt {
        NodeKind::Define(names, ..) => names
            .iter()
            .map(|(((name, span), _, _), _)| (name.clone().into_boxed_str(), *span))
            .collect(),
        NodeKind::FunctionDecl(Path::Base((name, span)), ..) => {
            vec![(name.clone().into_boxed_str(), *span)]
        }
        NodeKind::Function(..) => vec![],
        // A class is a value like any other as far as an importer is concerned:
        // `m.Point.new(1)` is a call on something `m.Point` names. It was left out
        // here, which is the only reason `require("m").Point` read as nothing at
        // all rather than as a class.
        NodeKind::Object(obj) => {
            vec![(obj.name.0.clone().into_boxed_str(), obj.name.1)]
        }
        NodeKind::Enum(en) => {
            vec![(en.name.0.clone().into_boxed_str(), en.name.1)]
        }
        NodeKind::Assign(targets, _) => targets
            .iter()
            .filter_map(|target| match target {
                Path::Base((name, span)) => Some((name.clone().into_boxed_str(), *span)),
                Path::Chain(base, PathSuffix::Dot((name, span))) => match base.as_ref() {
                    Path::Base((base, _)) if base == name => {
                        Some((name.clone().into_boxed_str(), *span))
                    }
                    _ => None,
                },
                _ => None,
            })
            .collect(),
        _ => vec![],
    }
}

/// The metamethod that stands in for a binary operator.
fn binop_metamethod(op: &BinOp) -> Option<&'static str> {
    Some(match op {
        BinOp::Add => MetaMethod::Add.name(),
        BinOp::Sub => MetaMethod::Sub.name(),
        BinOp::Multiply => MetaMethod::Mul.name(),
        BinOp::Divide => MetaMethod::Div.name(),
        BinOp::IDivide => MetaMethod::IDiv.name(),
        BinOp::Mod => MetaMethod::Mod.name(),
        BinOp::Pow => MetaMethod::Pow.name(),
        BinOp::Concat => MetaMethod::Concat.name(),
        BinOp::BitAnd => MetaMethod::BAnd.name(),
        BinOp::BitOr => MetaMethod::BOr.name(),
        BinOp::BitXor => MetaMethod::BXor.name(),
        BinOp::ShiftL => MetaMethod::ShL.name(),
        BinOp::ShiftR => MetaMethod::ShR.name(),
        _ => return None,
    })
}

/// Whether a value is the literal `nil`, or absent because the list ran out.
///
/// Both give a name nothing to be: `local a = nil` and `local a` say the name
/// may hold something later, not that it holds nothing but nil. A value the
/// flow narrowed down to nil is not this, and keeps the nil it was proved to be.
fn nil_literal_or_none(expr: Option<&Expr>) -> bool {
    match expr {
        None => true,
        Some(Node(NodeKind::Literal(ConstValue::Nil), _)) => true,
        _ => false,
    }
}

fn argument_count(n: usize) -> String {
    format!("{n} argument{}", if n == 1 { "" } else { "s" })
}

pub(crate) fn substitute_params(ty: &Type, subst: &HashMap<Box<str>, Type>) -> Type {
    let mut out = match &(ty).kind {
        TypeKind::Record(t, mt) => Type::TypeTable(
            t.iter()
                .map(|(k, v)| (k.clone(), Box::new(substitute_params(v, subst))))
                .collect(),
            mt.as_ref().map(|m| Box::new(substitute_params(m, subst))),
        ),
        TypeKind::Tuple(v, rest) => Type::TypeTuple(
            v.iter().map(|t| substitute_params(t, subst)).collect(),
            rest.clone(),
        ),
        //Type::TypeTable()
        TypeKind::Param(name) => subst
            .get(name)
            .cloned()
            .unwrap_or_else(|| Type::Param(name.clone())),
        TypeKind::Array(Some(inner)) => {
            Type::Array(Some(Box::new(substitute_params(inner, subst))))
        }
        TypeKind::Array(None) => Type::Array(None),
        TypeKind::Table(k, v, mt) => Type::Table(
            k.as_deref().map(|k| Box::new(substitute_params(k, subst))),
            v.as_deref().map(|v| Box::new(substitute_params(v, subst))),
            mt.as_deref().map(|m| Box::new(substitute_params(m, subst))),
        ),
        TypeKind::Union(ts) => {
            // a `T | nil` whose `T` solved to `X | nil` is one `X | nil`
            let mut flat: Vec<Type> = vec![];
            for t in ts.iter() {
                match &(substitute_params(t, subst)).kind {
                    TypeKind::Union(inner) => {
                        for member in inner.clone().into_vec() {
                            if !flat.contains(&member) {
                                flat.push(member);
                            }
                        }
                    }
                    other => {
                        let other = DukaType::new(other.clone());
                        if !flat.contains(&other) {
                            flat.push(other);
                        }
                    }
                }
            }
            Type::from_union_kept(flat)
        }
        TypeKind::Object {
            id,
            name,
            base,
            args,
            module,
            mt,
        } => Type::new(TypeKind::Object {
            id: *id,
            name: name.clone(),
            base: *base,
            args: args.iter().map(|t| substitute_params(t, subst)).collect(),
            module: module.clone(),
            mt: mt.as_deref().map(|m| Box::new(substitute_params(m, subst))),
        }),
        TypeKind::Enum {
            id,
            name,
            args,
            module,
            variant,
        } => Type::new(TypeKind::Enum {
            id: *id,
            name: name.clone(),
            args: args.iter().map(|t| substitute_params(t, subst)).collect(),
            module: module.clone(),
            variant: variant.clone(),
        }),
        TypeKind::Function(Some(ft)) => Type::Function(Some(FunctionType {
            params: ft
                .params
                .iter()
                .map(|t| substitute_params(t, subst))
                .collect(),
            required_params: ft.required_params,
            var_arg_bind: ft.var_arg_bind.clone(),
            returns: ft
                .returns
                .iter()
                .map(|t| substitute_params(t, subst))
                .collect(),
            var_arg: ft.var_arg,
            return_var_arg: ft
                .return_var_arg
                .as_ref()
                .map(|t| Box::new(substitute_params(t, subst))),
            return_var_arg_bind: ft.return_var_arg_bind.clone(),
            type_vars: ft.type_vars.clone(),
            decl: ft.decl.clone(),
            effects: ft.effects,
        })),
        TypeKind::Recursive(inner) => Type::Rec(substitute_params(inner, subst)),
        other => DukaType::new(other.clone()),
    };
    // Modifiers belong to the type that carried them: `C?` substituted to `1`
    // is `1?`, and marks or readonly on the parameter survive too.
    if let Some(n) = ty.modifiers.nilability {
        out.modifiers.nilability = Some(n);
    }
    if let Some(i) = ty.modifiers.immutability {
        out.modifiers.immutability = Some(i);
    }
    for mark in ty.modifiers.marks() {
        out.modifiers.push_mark(mark.clone());
    }
    out
}

/// Reads a method signature with `Self` standing for the class that declared
/// it. The substitution stops at a `Rec`, so a table inside the signature keeps
/// its own `Self` instead of becoming the class.
pub(crate) fn resolve_self_in_sig(sig: &FunctionType, self_ty: &Type) -> FunctionType {
    let mut subst = HashMap::new();
    subst.insert(self_marker(), self_ty.clone());
    match &(substitute_back_edges(&Type::Function(Some(sig.clone())), &subst)).kind {
        TypeKind::Function(Some(ft)) => ft.clone(),
        _ => sig.clone(),
    }
}

/// Substitution that stops at a `Rec`. A recursive type is the boundary of
/// itself: the back edge inside its body is already bound, so a substitution
/// made from outside must not reach in. Without that boundary every projection
/// would deepen the type instead of answering with the same recursive type,
/// which is what `LList(int)[1][1]` should be.
pub(crate) fn substitute_back_edges(ty: &Type, subst: &HashMap<Box<str>, Type>) -> Type {
    let mut out = match &(ty).kind {
        TypeKind::Record(t, mt) => Type::TypeTable(
            t.iter()
                .map(|(k, v)| (k.clone(), Box::new(substitute_back_edges(v, subst))))
                .collect(),
            mt.as_ref()
                .map(|m| Box::new(substitute_back_edges(m, subst))),
        ),
        TypeKind::Tuple(v, rest) => Type::TypeTuple(
            v.iter().map(|t| substitute_back_edges(t, subst)).collect(),
            rest.clone(),
        ),
        TypeKind::Param(name) => subst
            .get(name)
            .cloned()
            .unwrap_or_else(|| Type::Param(name.clone())),
        TypeKind::Array(Some(inner)) => {
            Type::Array(Some(Box::new(substitute_back_edges(inner, subst))))
        }
        TypeKind::Array(None) => Type::Array(None),
        TypeKind::Table(k, v, mt) => Type::Table(
            k.as_deref()
                .map(|k| Box::new(substitute_back_edges(k, subst))),
            v.as_deref()
                .map(|v| Box::new(substitute_back_edges(v, subst))),
            mt.as_deref()
                .map(|m| Box::new(substitute_back_edges(m, subst))),
        ),
        TypeKind::Union(ts) => {
            Type::Union(ts.iter().map(|t| substitute_back_edges(t, subst)).collect())
        }
        TypeKind::Object {
            id,
            name,
            base,
            args,
            module,
            mt,
        } => Type::new(TypeKind::Object {
            id: *id,
            name: name.clone(),
            base: *base,
            args: args
                .iter()
                .map(|t| substitute_back_edges(t, subst))
                .collect(),
            module: module.clone(),
            mt: mt
                .as_deref()
                .map(|m| Box::new(substitute_back_edges(m, subst))),
        }),
        TypeKind::Function(Some(ft)) => Type::Function(Some(FunctionType {
            params: ft
                .params
                .iter()
                .map(|t| substitute_back_edges(t, subst))
                .collect(),
            required_params: ft.required_params,
            var_arg_bind: ft.var_arg_bind.clone(),
            returns: ft
                .returns
                .iter()
                .map(|t| substitute_back_edges(t, subst))
                .collect(),
            var_arg: ft.var_arg,
            return_var_arg: ft
                .return_var_arg
                .as_ref()
                .map(|t| Box::new(substitute_back_edges(t, subst))),
            return_var_arg_bind: ft.return_var_arg_bind.clone(),
            type_vars: ft.type_vars.clone(),
            decl: ft.decl.clone(),
            effects: ft.effects,
        })),
        other => DukaType::new(other.clone()),
    };
    if let Some(n) = ty.modifiers.nilability {
        out.modifiers.nilability = Some(n);
    }
    if let Some(i) = ty.modifiers.immutability {
        out.modifiers.immutability = Some(i);
    }
    for mark in ty.modifiers.marks() {
        out.modifiers.push_mark(mark.clone());
    }
    out
}

/// What an expression's truth stands on, one item at a time.
enum Truth {
    /// A call, and whether the truth settles its answer.
    Call(Span, bool),
    /// A name compared with a literal, and whether equality is claimed.
    Const(Box<str>, ConstValue, bool),
    /// A member path compared with a literal: `a[0] == "true"`, `cfg.host ~= nil`.
    Element(Box<str>, Box<[ConstValue]>, ConstValue, bool),
    /// `typeof(x) == "string"`: the name, the member steps into it, the kind it
    /// is compared with, and whether equality is claimed.
    Typeof(Box<str>, Box<[ConstValue]>, Box<str>, bool),
    Variant(Box<str>, Box<str>, bool),
    /// `x > 2` / `x <= 5`: the name, the operator, and the literal.
    Compare(Box<str>, CmpOp, ConstValue),
}

/// The items an expression's truth stands on, and whether that truth settles
/// them one way or the other.
///
/// `holds` says whether the expression is known to hold, and it is carried
/// through the operators that distribute it: `not` flips it, a whole `and` that
/// holds hands it to both sides, and a whole `or` that fails hands the failure
/// to both sides. Where the outcome cannot be pinned on one item -- an `and`
/// that failed may have failed on either side -- nothing is read.
fn truth_items(expr: &Expr, holds: bool, out: &mut Vec<Truth>) {
    match &expr.0 {
        NodeKind::Call(..) => out.push(Truth::Call(expr.1, holds)),
        NodeKind::Unary(e, UnOp::Not) => truth_items(e, !holds, out),
        NodeKind::Binary(a, b, BinOp::And) if holds => {
            truth_items(a, true, out);
            truth_items(b, true, out);
        }
        NodeKind::Binary(a, b, BinOp::Or) if !holds => {
            truth_items(a, false, out);
            truth_items(b, false, out);
        }
        NodeKind::Binary(a, b, op @ (BinOp::Equal | BinOp::NotEqual)) => {
            let is_equal = (*op == BinOp::Equal) == holds;
            // `typeof(x) == "string"` says what kind the value has
            if let Some((root, steps, kind)) =
                typeof_comparison(a, b).or_else(|| typeof_comparison(b, a))
            {
                out.push(Truth::Typeof(root, steps, kind, is_equal));
                return;
            }
            if let Some((root, variant)) =
                variant_comparison(a, b).or_else(|| variant_comparison(b, a))
            {
                out.push(Truth::Variant(root, variant, is_equal));
                return;
            }
            let (path, value) = match (&a.0, &b.0) {
                (NodeKind::Access(p), NodeKind::Literal(v))
                | (NodeKind::Literal(v), NodeKind::Access(p)) => (p, v),
                _ => return,
            };
            // `x == "1"` claims `x is "1"` where it holds and `x is not "1"`
            // where it fails; `x ~= "1"` is the same the other way round
            let Some((root, steps, nil_checked)) = member_steps(path) else {
                return;
            };
            if steps.is_empty() {
                out.push(Truth::Const(root, value.clone(), is_equal));
            } else {
                // `x?[0] == lit` answered with a value, so the base was there
                // to read: a base that was nil would short-circuit to nil and
                // compare against nothing here
                if nil_checked && is_equal && value != &ConstValue::Nil {
                    out.push(Truth::Const(root.clone(), ConstValue::Nil, false));
                }
                out.push(Truth::Element(root, steps, value.clone(), is_equal));
            }
        }
        NodeKind::Binary(
            a,
            b,
            op @ (BinOp::Greater | BinOp::GreaterEqual | BinOp::Less | BinOp::LessEqual),
        ) => {
            // `x > n` holds as itself; when the condition fails the opposite
            // comparison holds. A literal written on the left flips the operator.
            let mut cmp = match op {
                BinOp::Greater => CmpOp::Gt,
                BinOp::GreaterEqual => CmpOp::Ge,
                BinOp::Less => CmpOp::Lt,
                _ => CmpOp::Le,
            };
            if !holds {
                cmp = cmp.not();
            }
            let (path, value) = match (&a.0, &b.0) {
                (NodeKind::Access(p), NodeKind::Literal(v)) => (p, v),
                (NodeKind::Literal(v), NodeKind::Access(p)) => {
                    cmp = cmp.flip();
                    (p, v)
                }
                _ => return,
            };
            let Some((root, steps, _)) = member_steps(path) else {
                return;
            };
            if steps.is_empty() {
                out.push(Truth::Compare(root, cmp, value.clone()));
            }
        }
        _ => {}
    }
}

/// `typeof(x)` compared with a kind name: the name and the kind it is read as.
fn variant_comparison(access: &Expr, literal: &Expr) -> Option<(Box<str>, Box<str>)> {
    let NodeKind::Access(path) = &access.0 else {
        return None;
    };
    let (root, steps, _) = member_steps(path)?;
    if steps.len() != 1 {
        return None;
    }
    let ConstValue::String(key) = &steps[0] else {
        return None;
    };
    if key.as_ref() != csugar::ENUM_TAG.as_bytes() {
        return None;
    }
    let NodeKind::Literal(ConstValue::String(tag)) = &literal.0 else {
        return None;
    };
    let tag = String::from_utf8_lossy(tag);
    let variant = tag
        .rsplit(cpar::TYPE_PATH_DEL)
        .next()?
        .to_owned()
        .into_boxed_str();
    Some((root, variant))
}

fn typeof_comparison(
    call: &Expr,
    literal: &Expr,
) -> Option<(Box<str>, Box<[ConstValue]>, Box<str>)> {
    let NodeKind::Call(callee, args) = &call.0 else {
        return None;
    };
    let NodeKind::Access(path) = &callee.0 else {
        return None;
    };
    let Path::Base((name, _)) = path.as_ref() else {
        return None;
    };
    if name != cpar::TYPEOF {
        return None;
    }
    let [Node(NodeKind::Access(arg), _)] = &args[..] else {
        return None;
    };
    let (root, steps, _) = member_steps(arg)?;
    let NodeKind::Literal(ConstValue::String(kind)) = &literal.0 else {
        return None;
    };
    Some((
        root,
        steps,
        String::from_utf8_lossy(kind).into_owned().into_boxed_str(),
    ))
}

/// What a `typeof` test leaves of a value's type: the members of that kind when
/// equality holds, and the rest when it fails.
fn narrow_by_typeof(current: &Type, kind: &str, is_equal: bool) -> Type {
    let nil = current.is_nilable();
    let (core, _) = current.strip_nilability();
    let members: Vec<Type> = match &(core).kind {
        TypeKind::Union(us) => us.to_vec(),
        other => vec![DukaType::new(other.clone())],
    };
    let mut kept: Vec<Type> = members
        .into_iter()
        .filter_map(|member| match &(member).kind {
            // nothing is known about these, so a kind test does not settle them
            TypeKind::Any | TypeKind::Param(_) | TypeKind::Never => Some(member),
            // `typeof(x) == "int"` on `unknown` is what turns an `unknown`
            // into an `int`: the test is the only thing that names it, so a
            // match &(is a narrowing to the type the kind stands for
            TypeKind::Unknown if is_equal => typeof_kind_type(kind),
            TypeKind::Unknown => Some(Type::Unknown),
            _ => (member_matches_typeof(&member, kind) == is_equal).then_some(member),
        })
        .collect();
    // The nil member was folded into the modifier; it answers `typeof == "nil"`.
    if nil && (member_matches_typeof(&Type::Nil, kind) == is_equal) {
        kept.push(Type::Nil);
    }
    Type::from_union_kept(kept)
}

/// Whether calling this type is something the checker cannot judge: the escape
/// hatch, the top, an unresolved type parameter and a union may all be a
/// function at runtime, so none of them is called "not callable".
fn callable_shape_unknown(ty: &Type) -> bool {
    match &(ty).kind {
        TypeKind::Any
        | TypeKind::Unknown
        | TypeKind::Param(_)
        | TypeKind::Never
        | TypeKind::Union(_)
        | TypeKind::Recursive(_) => true,
        _ => false,
    }
}

/// The answer an operator gives when it has no numeric meaning and the type
/// carries no metamethod.
///
/// A concrete type that cannot take the operator is a value the expression
/// does not produce, so it reads as `unknown` and the next checked use says
/// so. `any`, an unresolved type parameter and a union are left as `any`: the
/// checker does not know enough about them to call the expression wrong.
fn operator_fallback(types: &[&Type]) -> Type {
    let opaque = types.iter().any(|t| match &t.kind {
        // `Never` is not a value an operand can have: it comes from a call the
        // checker could not resolve, and treating it as a concrete type would
        // make the next line complain about a name that is simply still being
        // defined (a recursive function reads every use before its own
        // declaration is walked).
        TypeKind::Any
        | TypeKind::Param(_)
        | TypeKind::Union(_)
        | TypeKind::Unknown
        | TypeKind::Never => true,
        _ => false,
    });
    if opaque { Type::Any } else { Type::Unknown }
}

fn literal_type(e: &Expr) -> Option<Type> {
    const_value_of(e).map(Type::Literal)
}

fn const_value_of(e: &Expr) -> Option<ConstValue> {
    match &e.0 {
        NodeKind::Literal(cv) => Some(cv.clone()),
        NodeKind::Unary(inner, UnOp::Minus) => match &inner.0 {
            NodeKind::Literal(ConstValue::Int(n)) => Some(ConstValue::Int(-n)),
            NodeKind::Literal(ConstValue::Float(f)) => Some(ConstValue::Float(-f)),
            _ => None,
        },
        _ => None,
    }
}

fn type_has_pattern(ty: &Type) -> bool {
    if ty.pattern_mark().is_some() {
        return true;
    }
    match &(ty).kind {
        TypeKind::Array(Some(inner)) => type_has_pattern(inner),
        TypeKind::Record(fields, _) => fields.iter().any(|(_, v)| type_has_pattern(v)),
        TypeKind::Union(us) => us.iter().any(type_has_pattern),
        TypeKind::Tuple(items, rest) => {
            items.iter().any(type_has_pattern) || rest.as_deref().is_some_and(type_has_pattern)
        }
        _ => false,
    }
}

enum PatternLinear {
    Int { mul: DukaInt, add: DukaInt },
    Float { mul: DukaFloat, add: DukaFloat },
}

fn apply_pattern_linear(pat: &Pattern, base: Type, linear: PatternLinear) -> Option<Type> {
    let pred = match (&pat.pred, linear) {
        (Pred::Int(p), PatternLinear::Int { mul, add }) => {
            let mapped = p.try_map(
                |x| x.checked_mul(mul).and_then(|x| x.checked_add(add)),
                mul < 0,
            )?;
            Pred::Int(mapped)
        }
        (Pred::Num(p), PatternLinear::Float { mul, add }) => {
            let mapped = p.try_map(|x| Some(DukaFloatWrapper::from(x.0 * mul + add)), mul < 0.0)?;
            Pred::Num(mapped)
        }
        (Pred::Num(p), PatternLinear::Int { mul, add }) => {
            let mapped = p.try_map(
                |x| {
                    Some(DukaFloatWrapper::from(
                        x.0 * mul as DukaFloat + add as DukaFloat,
                    ))
                },
                mul < 0,
            )?;
            Pred::Num(mapped)
        }
        _ => return None,
    };
    Some(Type::Pattern(Box::new(Pattern { base, pred })))
}

fn affine_pattern(
    op: &BinOp,
    left: &Type,
    right: &Type,
    base: Type,
    left_cv: Option<&ConstValue>,
    right_cv: Option<&ConstValue>,
) -> Option<Type> {
    let (pat, cv, on_left) = if let Some(p) = left.pattern()
        && let Some(cv) = right_cv
    {
        (p, cv, false)
    } else if let Some(p) = right.pattern()
        && let Some(cv) = left_cv
    {
        (p, cv, true)
    } else {
        return None;
    };
    let linear = match cv {
        ConstValue::Int(c) => match (&pat.pred, op, on_left) {
            (Pred::Int(_), BinOp::Add, _) => PatternLinear::Int { mul: 1, add: *c },
            (Pred::Int(_), BinOp::Sub, false) => PatternLinear::Int {
                mul: 1,
                add: c.checked_neg()?,
            },
            (Pred::Int(_), BinOp::Sub, true) => PatternLinear::Int { mul: -1, add: *c },
            (Pred::Int(_), BinOp::Multiply, _) if *c != 0 => PatternLinear::Int { mul: *c, add: 0 },
            (_, BinOp::Add, _) => PatternLinear::Float {
                mul: 1.0,
                add: *c as DukaFloat,
            },
            (_, BinOp::Sub, false) => PatternLinear::Float {
                mul: 1.0,
                add: -(*c as DukaFloat),
            },
            (_, BinOp::Sub, true) => PatternLinear::Float {
                mul: -1.0,
                add: *c as DukaFloat,
            },
            (_, BinOp::Multiply, _) => PatternLinear::Float {
                mul: *c as DukaFloat,
                add: 0.0,
            },
            (_, BinOp::Divide, false) if *c != 0 => PatternLinear::Float {
                mul: 1.0 / *c as DukaFloat,
                add: 0.0,
            },
            _ => return None,
        },
        ConstValue::Float(c) => match (op, on_left) {
            (BinOp::Add, _) => PatternLinear::Float { mul: 1.0, add: *c },
            (BinOp::Sub, false) => PatternLinear::Float { mul: 1.0, add: -c },
            (BinOp::Sub, true) => PatternLinear::Float { mul: -1.0, add: *c },
            (BinOp::Multiply, _) => PatternLinear::Float { mul: *c, add: 0.0 },
            (BinOp::Divide, false) if *c != 0.0 => PatternLinear::Float {
                mul: 1.0 / c,
                add: 0.0,
            },
            _ => return None,
        },
        _ => return None,
    };
    apply_pattern_linear(&pat, base, linear)
}

fn negate_pattern(pat: &Pattern) -> Option<Type> {
    let linear = match pat.pred {
        Pred::Int(_) => PatternLinear::Int { mul: -1, add: 0 },
        Pred::Num(_) => PatternLinear::Float {
            mul: -1.0,
            add: 0.0,
        },
        Pred::Text(_)
        | Pred::Quant(..)
        | Pred::All(_)
        | Pred::Any(_)
        | Pred::Member(_)
        | Pred::NotMember(_)
        | Pred::Field(..) => return None,
    };
    apply_pattern_linear(pat, pat.base.clone(), linear)
}

fn pattern_check_actual(expr: Option<&Expr>, inferred: &Type) -> Option<Type> {
    let Node(kind, _) = expr?;
    match (kind, &inferred.kind) {
        (NodeKind::Array(items), TypeKind::Tuple(elems, rest)) => {
            let checked = items
                .iter()
                .zip(elems)
                .map(|(e, ty)| literal_type(e).unwrap_or_else(|| ty.clone()))
                .collect();
            Some(Type::TypeTuple(checked, rest.clone()))
        }
        (NodeKind::Table(fields), TypeKind::Record(tys, mt)) => {
            let checked: Vec<_> = tys
                .iter()
                .map(|(k, ty)| {
                    let lit = fields.iter().find_map(|f| match (f, k) {
                        (Field::NameValue(n, v, _), ConstValue::String(k))
                            if n.0.as_bytes() == k.as_ref() =>
                        {
                            literal_type(v)
                        }
                        _ => None,
                    });
                    (k.clone(), Box::new(lit.unwrap_or_else(|| (**ty).clone())))
                })
                .collect();
            Some(Type::TypeTable(checked, mt.clone()))
        }
        _ => None,
    }
}

/// The type a `typeof` kind test proves, for the members that had no type to
/// read the answer off -- `unknown` first of all.
///
/// `None` for a kind the checker has no type for, which leaves the value
/// `unknown` rather than guessing at it.
fn typeof_kind_type(kind: &str) -> Option<Type> {
    match kind {
        "nil" => Some(Type::Nil),
        "string" => Some(Type::String),
        "int" => Some(Type::Int),
        "float" => Some(Type::Float),
        "number" => Some(Type::Union([Type::Int, Type::Float].into())),
        "bool" | "boolean" => Some(Type::Bool),
        "function" => Some(Type::Function(None)),
        "coroutine" => Some(Type::Coroutine),
        "array" | "list" => Some(Type::Array(None)),
        "table" | "object" => Some(Type::Table(None, None, None)),
        _ => None,
    }
}

/// Whether a value of this type answers `typeof` with `kind`.
fn member_matches_typeof(t: &Type, kind: &str) -> bool {
    match kind {
        "nil" => matches!(&(t).kind, TypeKind::Nil),
        "string" => matches!(
            &(t).kind,
            TypeKind::String | TypeKind::Literal(ConstValue::String(..))
        ),
        "int" => matches!(
            &(t).kind,
            TypeKind::Int | TypeKind::Literal(ConstValue::Int(..))
        ),
        "float" | "number" => matches!(
            &(t).kind,
            TypeKind::Float
                | TypeKind::Int
                | TypeKind::Literal(ConstValue::Float(..))
                | TypeKind::Literal(ConstValue::Int(..))
        ),
        "bool" | "boolean" => matches!(
            &(t).kind,
            TypeKind::Bool | TypeKind::Literal(ConstValue::Bool(..))
        ),
        "function" => matches!(&(t).kind, TypeKind::Function(..)),
        "table" | "object" => {
            matches!(
                &(t).kind,
                TypeKind::Table(..) | TypeKind::Record(..) | TypeKind::Object { .. }
            )
        }
        "array" | "list" => matches!(&(t).kind, TypeKind::Array(..) | TypeKind::Tuple(..)),
        "coroutine" => matches!(&(t).kind, TypeKind::Coroutine),
        // a userdata answers with its own type name
        other => matches!( &(t).kind, TypeKind::UserData { name, .. } if **name == *other),
    }
}

/// The root name a path stands on, the literal keys down to the member, and
/// whether a `?` nil-check sits in the chain; any other suffix answers nothing.
/// The type argument and the value argument of `is.<T>(x)`, when both were
/// written exactly once. A call that is not an `is`, or that was written with
/// the wrong number of parts, is not this.
fn is_parts<'p, 'a>(path: &'p Path, args: &'a [Expr]) -> Option<(&'p TypeDesc, &'a Expr)> {
    let Path::Chain(base, PathSuffix::TypeArgs(targs, _)) = path else {
        return None;
    };
    let Path::Base((name, _)) = base.as_ref() else {
        return None;
    };
    if name != cpar::IS {
        return None;
    }
    match (&targs[..], args) {
        ([targ], [arg]) => Some((targ, arg)),
        _ => None,
    }
}

/// The type argument of `reify.<T>`, with the span of the name.
fn reify_parts(path: &Path) -> Option<(&TypeDesc, Span)> {
    generic_parts(path, cpar::REIFY)
}

/// The type argument of `reflect.of.<T>()`. The pseudo function lives in the
/// `reflect` module, so the call is a member of it rather than a keyword.
fn reflect_of_parts(path: &Path) -> Option<(&TypeDesc, Span)> {
    let Path::Chain(head, PathSuffix::TypeArgs(targs, sp)) = path else {
        return None;
    };
    let Path::Chain(base, PathSuffix::Dot((name, _))) = head.as_ref() else {
        return None;
    };
    if name != "of" || !matches!(base.as_ref(), Path::Base((n, _)) if n == cpar::REFLECT) {
        return None;
    }
    match &targs[..] {
        [targ] => Some((targ, *sp)),
        _ => None,
    }
}

fn generic_parts<'p>(path: &'p Path, name: &str) -> Option<(&'p TypeDesc, Span)> {
    let Path::Chain(base, PathSuffix::TypeArgs(targs, sp)) = path else {
        return None;
    };
    let Path::Base((n, _)) = base.as_ref() else {
        return None;
    };
    if n != name {
        return None;
    }
    match &targs[..] {
        [targ] => Some((targ, *sp)),
        _ => None,
    }
}

/// What `reify.<T>()` is: the value of a literal type, and a validator for
/// anything else.
///
/// The validator takes what the type constrains -- a pattern's base, not the
/// pattern itself -- because proving the pattern is the validator's job, not
/// its caller's.
fn reified_type(ty: &Type) -> Type {
    match &ty.kind {
        TypeKind::Literal(cv) => cv.type_of(),
        TypeKind::Nil => Type::Nil,
        _ => {
            let param = ty.pattern().map(|p| p.base).unwrap_or_else(|| ty.clone());
            Type::Function(Some(FunctionType {
                params: [param].into(),
                returns: [Type::Bool].into(),
                ..Default::default()
            }))
        }
    }
}

pub(crate) fn reflect_const(ty: &Type) -> ConstValue {
    reflect_const_at(ty, 0)
}

fn reflect_const_at(ty: &Type, depth: usize) -> ConstValue {
    // Past this depth a type is named but not walked, so a recursive type
    // describes itself once instead of forever.
    const MAX_DEPTH: usize = 8;
    let key = |name: &str| ConstValue::String(name.as_bytes().to_vec().into_boxed_slice());

    let nilable = ty.is_nilable();
    let immutable = ty.is_readonly().is_some();
    let (core, _) = ty.strip_nilability();
    let mut args: Vec<ConstValue> = vec![];
    let mut fields: Vec<(ConstValue, ConstValue)> = vec![];
    let mut variants: Vec<ConstValue> = vec![];
    let mut marks: Vec<ConstValue> = vec![];
    let mut value = ConstValue::Nil;

    if depth <= MAX_DEPTH {
        match &core.kind {
            TypeKind::Literal(cv) => value = cv.clone(),
            TypeKind::Union(items) => {
                args = items
                    .iter()
                    .map(|t| reflect_const_at(t, depth + 1))
                    .collect();
            }
            TypeKind::Array(inner) => {
                args = inner
                    .as_deref()
                    .map(|t| vec![reflect_const_at(t, depth + 1)])
                    .unwrap_or_default();
            }
            TypeKind::Table(k, v, _) => {
                for t in [k.as_deref(), v.as_deref()].into_iter().flatten() {
                    args.push(reflect_const_at(t, depth + 1));
                }
            }
            TypeKind::Tuple(items, rest) => {
                args = items
                    .iter()
                    .map(|t| reflect_const_at(t, depth + 1))
                    .chain(rest.iter().map(|t| reflect_const_at(t, depth + 1)))
                    .collect();
            }
            TypeKind::Record(fs, _) => {
                fields = fs
                    .iter()
                    .map(|(name, t)| (name.clone(), reflect_const_at(t, depth + 1)))
                    .collect();
            }
            TypeKind::Object { args: ta, .. } | TypeKind::Enum { args: ta, .. } => {
                args = ta.iter().map(|t| reflect_const_at(t, depth + 1)).collect();
                if let TypeKind::Enum {
                    variant: Some(v), ..
                } = &core.kind
                {
                    variants = vec![ConstValue::String(v.as_bytes().to_vec().into())];
                }
            }
            TypeKind::Function(Some(ft)) => {
                for t in ft.params.iter().chain(ft.returns.iter()) {
                    args.push(reflect_const_at(t, depth + 1));
                }
            }
            TypeKind::Recursive(inner) => {
                args = vec![reflect_const_at(inner, depth + 1)];
            }
            _ => {}
        }
    }
    for mark in core.modifiers.marks() {
        let text = match mark {
            TypeMark::Label(Label::Unit(u)) => u.to_string(),
            TypeMark::Label(Label::Nominal(n)) => n.0.to_string(),
            TypeMark::Pattern(p) => p.to_string(),
        };
        marks.push(ConstValue::String(text.into_bytes().into_boxed_slice()));
    }
    let kind = reflect_kind(ty);
    ConstValue::Table(
        vec![
            (
                key("kind"),
                ConstValue::String(String::from(kind).into_bytes().into_boxed_slice()),
            ),
            (key("nilable"), ConstValue::Bool(nilable)),
            (key("immutable"), ConstValue::Bool(immutable)),
            (key("args"), ConstValue::Array(args.into())),
            (key("fields"), ConstValue::Table(fields.into())),
            (key("variants"), ConstValue::Array(variants.into())),
            (key("marks"), ConstValue::Array(marks.into())),
            (key("value"), value),
        ]
        .into(),
    )
}

/// The description as an AST value, for the post-adapter that writes it back
/// into the program.
pub(crate) fn reflect_desc(ty: &Type) -> NodeKind {
    NodeKind::Literal(reflect_const(ty))
}

fn reflect_kind(ty: &Type) -> Box<str> {
    match &ty.kind {
        TypeKind::Nil => "nil",
        TypeKind::Bool => "bool",
        TypeKind::Int => "int",
        TypeKind::Float => "float",
        TypeKind::String => "string",
        TypeKind::Array(_) => "array",
        TypeKind::Table(..) => "table",
        TypeKind::Object { .. } => "object",
        TypeKind::Enum { .. } => "enum",
        TypeKind::Function(_) => "function",
        TypeKind::Coroutine => "coroutine",
        TypeKind::UserData { .. } => "userdata",
        TypeKind::Param(_) => "param",
        TypeKind::Var(_) => "var",
        TypeKind::Literal(_) => "literal",
        TypeKind::Tuple(..) => "tuple",
        TypeKind::Record(..) => "record",
        TypeKind::Recursive(_) => "recursive",
        TypeKind::Union(_) => "union",
        TypeKind::Any => "any",
        TypeKind::Unknown => "unknown",
        TypeKind::Never => "never",
        TypeKind::Ext(_) => "ext",
    }
    .into()
}

/// `function(x) return <check> end`, the value a reified set becomes.
fn validator(param: (String, Span), check: Expr, span: Span) -> NodeKind {
    NodeKind::Function(
        FuncBody(
            [Param::Named(param, None, None)].into(),
            [].into(),
            None,
            [].into(),
            Box::new(Block(
                [Node(NodeKind::Return([check].into(), false), span)].into(),
            )),
        ),
        [].into(),
    )
}

/// Whether reading the expression twice reads it the same way. A name or a
/// literal has no effects; a call may.
fn is_stable(expr: &Expr) -> bool {
    matches!(expr.0, NodeKind::Access(_) | NodeKind::Literal(_))
}

/// `local name = value`
fn define_once(name: (String, Span), value: Expr, span: Span) -> Node {
    Node(
        NodeKind::Define(
            [((name, [].into(), None), span)].into(),
            [value].into(),
            false,
            false,
        ),
        span,
    )
}

/// `break value`
fn break_with(value: NodeKind, span: Span) -> Node {
    Node(
        NodeKind::Break(None, [Node(value, span)].into(), false),
        span,
    )
}

/// The conjunction of the checks, or the single one when there is only it.
fn and_all(mut checks: Vec<Expr>) -> NodeKind {
    let mut acc = checks.remove(0);
    for next in checks {
        let span = acc.1.cover(next.1);
        acc = Node(
            NodeKind::Binary(Box::new(acc), Box::new(next), BinOp::And),
            span,
        );
    }
    acc.0
}

/// The disjunction of the checks. Nothing to check is no reason to refuse:
/// an empty one is a test that always passes.
fn or_all(mut checks: Vec<Expr>) -> Expr {
    let Some(mut acc) = checks.pop() else {
        return Node(NodeKind::Literal(ConstValue::Bool(true)), Span::EMPTY);
    };
    for next in checks {
        let span = acc.1.cover(next.1);
        acc = Node(
            NodeKind::Binary(Box::new(acc), Box::new(next), BinOp::Or),
            span,
        );
    }
    acc
}

/// Whether the type is something the checker cannot see through: an escape
/// hatch, a type parameter, or a variable the solver has not filled in.
fn mentions_unresolved(t: &Type) -> bool {
    match &t.kind {
        TypeKind::Any | TypeKind::Unknown | TypeKind::Param(_) | TypeKind::Var(_) => true,
        TypeKind::Union(us) => us.iter().any(mentions_unresolved),
        _ => false,
    }
}

/// What a runtime type test can see, and what it cannot.
enum IsTest {
    /// The checker already knows the answer.
    Known(bool),
    /// The runtime can tell, and this is the test.
    Check(Expr),
    /// Nothing at runtime tells `what` apart from a value that is not it.
    Opaque(Box<str>),
}

/// The part of a type a runtime test cannot see.
enum WitnessGap {
    /// No value is of this type.
    Impossible,
    /// This part has no runtime representation.
    Opaque(Box<str>),
}

/// Builds into `out` the checks that are true exactly when the value is of
/// `ty`, as far as the runtime can tell.
///
/// What the runtime holds is a value's kind, a userdata's name, a literal, and
/// the table behind a record -- so those are what a test can ask. A type
/// parameter, an unresolved variable and a recursive alias are erased, and a
/// test that pretended otherwise would answer for a type it never saw.
fn is_test_expr(ty: &Type, target: &Expr, out: &mut Vec<Expr>) -> Result<(), WitnessGap> {
    if ty.is_nilable() {
        let (core, _) = ty.strip_nilability();
        let mut inner = vec![];
        match is_test_expr(&core, target, &mut inner) {
            Ok(()) => {
                inner.push(Node(type_to_checker(Type::Nil, target.clone()), target.1));
                out.push(or_all(inner));
                return Ok(());
            }
            Err(WitnessGap::Impossible) => {
                out.push(Node(type_to_checker(Type::Nil, target.clone()), target.1));
                return Ok(());
            }
            Err(gap) => return Err(gap),
        }
    }
    // A pattern is a set of values, and it is carried beside the kind rather
    // than in it: `int & > 5` is an int that also satisfies the predicate. The
    // kind check alone would accept every int, so the predicate is asked too.
    for mark in ty.modifiers.marks() {
        if let TypeMark::Pattern(pred) = mark {
            out.push(pred_check(pred, target, ty)?);
        }
    }
    match &ty.kind {
        // The escape hatch accepts everything, so there is nothing to check.
        TypeKind::Any | TypeKind::Unknown => Ok(()),
        TypeKind::Never => Err(WitnessGap::Impossible),
        TypeKind::Param(name) => Err(WitnessGap::Opaque(
            format!("the type parameter `{name}`").into_boxed_str(),
        )),
        TypeKind::Var(_) => Err(WitnessGap::Opaque("an unresolved type variable".into())),
        TypeKind::Recursive(_) => Err(WitnessGap::Opaque("a recursive type".into())),
        TypeKind::Ext(_) => Err(WitnessGap::Opaque("a type-level value".into())),
        TypeKind::Union(members) => {
            // The test is "any member", so every member has to be testable:
            // one that is not would make the whole test accept its values.
            let mut any = vec![];
            for member in members {
                let mut one = vec![];
                is_test_expr(member, target, &mut one)?;
                if one.is_empty() {
                    return Ok(());
                }
                any.push(or_all(one));
            }
            out.push(or_all(any));
            Ok(())
        }
        TypeKind::Record(fields, _) => {
            out.push(Node(
                type_to_checker(Type::Table(None, None, None), target.clone()),
                target.1,
            ));
            for (key, field) in fields {
                let read = field_read(target, key)?;
                is_test_expr(field, &read, out)?;
            }
            Ok(())
        }
        TypeKind::Tuple(items, _) => {
            out.push(Node(
                type_to_checker(Type::Array(None), target.clone()),
                target.1,
            ));
            for (i, item) in items.iter().enumerate() {
                let read = index_read(target, i)?;
                is_test_expr(item, &read, out)?;
            }
            Ok(())
        }
        // The runtime sees the table behind these, and nothing that says
        // which object or enum it is. That is the whole test there is.
        TypeKind::Object { .. } | TypeKind::Enum { .. } | TypeKind::Table(..) => {
            out.push(Node(
                type_to_checker(Type::Table(None, None, None), target.clone()),
                target.1,
            ));
            Ok(())
        }
        TypeKind::Nil
        | TypeKind::Bool
        | TypeKind::Int
        | TypeKind::Float
        | TypeKind::String
        | TypeKind::Array(_)
        | TypeKind::Function(_)
        | TypeKind::Coroutine
        | TypeKind::UserData { .. }
        | TypeKind::Literal(_) => {
            out.push(Node(type_to_checker(ty.clone(), target.clone()), target.1));
            Ok(())
        }
    }
}

/// The runtime check for one pattern predicate, or the reason there is none.
///
/// A pattern already describes what the runtime can ask: a numeric set, a
/// length, a substring. What it cannot ask -- a regex without the engine, a
/// quantified pattern without a loop -- is reported instead of being answered
/// with a kind check that would accept too much.
fn pred_check(pred: &Pred, target: &Expr, target_ty: &Type) -> Result<Expr, WitnessGap> {
    match pred {
        Pred::All(parts) => {
            let checks = parts
                .iter()
                .map(|p| pred_check(p, target, target_ty))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(and_checks(checks))
        }
        Pred::Any(parts) => {
            let checks = parts
                .iter()
                .map(|p| pred_check(p, target, target_ty))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(or_checks(checks))
        }
        Pred::Int(np) => Ok(or_checks(int_alternatives(np, target))),
        Pred::Num(np) => Ok(or_checks(num_alternatives(np, target))),
        Pred::Text(tp) => text_check(tp, target),
        Pred::Quant(q, inner) => quant_check(*q, inner, target, target_ty),
        Pred::Member(name) => {
            let read = field_read(target, &member_key(name))?;
            Ok(compare(&read, ConstValue::Nil, BinOp::NotEqual))
        }
        Pred::NotMember(name) => {
            let read = field_read(target, &member_key(name))?;
            Ok(compare(&read, ConstValue::Nil, BinOp::Equal))
        }
        Pred::Field(name, inner) => {
            let read = field_read(target, &member_key(name))?;
            let field_ty = target_ty.field(name).unwrap_or(Type::Any);
            let check = pred_check(inner, &read, &field_ty)?;
            // A member that is not there is not a value the field predicate
            // can read: `x.a > 0` on a missing `a` would compare nil with a
            // number. Absence fails the predicate instead.
            Ok(and_checks(vec![
                compare(&read, ConstValue::Nil, BinOp::NotEqual),
                check,
            ]))
        }
    }
}

fn member_key(name: &str) -> ConstValue {
    ConstValue::String(name.as_bytes().to_vec().into_boxed_slice())
}

/// A pattern written on its own stands for a predicate and no base. What it
/// constrains is the value it is tested against, so the base is taken from
/// there while the predicate is kept.
fn attach_patterns(want: &Type, have: &Type) -> Type {
    if !matches!(want.kind, TypeKind::Any) || want.modifiers.marks().is_empty() {
        return want.clone();
    }
    let mut merged = have.clone();
    for mark in want.modifiers.marks() {
        merged.modifiers.push_mark(mark.clone());
    }
    merged
}

/// What one element of a container is, as far as the checker knows.
fn element_of(t: &Type) -> Type {
    match &t.kind {
        TypeKind::Array(Some(elem)) => (**elem).clone(),
        TypeKind::Array(None) => Type::Any,
        TypeKind::Table(_, Some(value), _) => (**value).clone(),
        TypeKind::Tuple(items, rest) => {
            let mut all: Vec<Type> = items.clone();
            if let Some(rest) = rest {
                all.push((**rest).clone());
            }
            Type::from_union_kept(all)
        }
        _ => Type::Any,
    }
}

fn literal(value: ConstValue, span: Span) -> Expr {
    Node(NodeKind::Literal(value), span)
}

fn compare(target: &Expr, value: ConstValue, op: BinOp) -> Expr {
    let span = target.1;
    Node(
        NodeKind::Binary(Box::new(target.clone()), Box::new(literal(value, span)), op),
        span,
    )
}

fn and_checks(checks: Vec<Expr>) -> Expr {
    let mut checks = checks.into_iter();
    let Some(mut acc) = checks.next() else {
        return literal(ConstValue::Bool(true), Span::EMPTY);
    };
    for next in checks {
        let span = acc.1.cover(next.1);
        acc = Node(
            NodeKind::Binary(Box::new(acc), Box::new(next), BinOp::And),
            span,
        );
    }
    acc
}

fn or_checks(checks: Vec<Expr>) -> Expr {
    let mut checks = checks.into_iter();
    let Some(mut acc) = checks.next() else {
        return literal(ConstValue::Bool(false), Span::EMPTY);
    };
    for next in checks {
        let span = acc.1.cover(next.1);
        acc = Node(
            NodeKind::Binary(Box::new(acc), Box::new(next), BinOp::Or),
            span,
        );
    }
    acc
}

/// One alternative per range or single value the numeric set accepts. A range
/// is stored open at both ends, so its check is `x > lo and x < hi`; the
/// inclusive ends are already in the set as singles.
fn int_alternatives(np: &NumPred<DukaInt>, target: &Expr) -> Vec<Expr> {
    let (ranges, singles) = np.members();
    let mut out: Vec<Expr> = singles
        .into_iter()
        .map(|s| compare(target, ConstValue::Int(s), BinOp::Equal))
        .collect();
    for (lo, hi) in ranges {
        let mut bounds = vec![];
        if let Some(lo) = lo {
            bounds.push(compare(target, ConstValue::Int(lo), BinOp::Greater));
        }
        if let Some(hi) = hi {
            bounds.push(compare(target, ConstValue::Int(hi), BinOp::Less));
        }
        out.push(and_checks(bounds));
    }
    out
}

fn num_alternatives(np: &NumPred<DukaFloatWrapper>, target: &Expr) -> Vec<Expr> {
    let (ranges, singles) = np.members();
    let mut out: Vec<Expr> = singles
        .into_iter()
        .map(|s| compare(target, ConstValue::Float(s.0), BinOp::Equal))
        .collect();
    for (lo, hi) in ranges {
        let mut bounds = vec![];
        if let Some(lo) = lo {
            bounds.push(compare(target, ConstValue::Float(lo.0), BinOp::Greater));
        }
        if let Some(hi) = hi {
            bounds.push(compare(target, ConstValue::Float(hi.0), BinOp::Less));
        }
        out.push(and_checks(bounds));
    }
    out
}

fn text_check(tp: &TextPred, target: &Expr) -> Result<Expr, WitnessGap> {
    let span = target.1;
    Ok(match tp {
        // `string.len` counts characters, which is what the checker's length
        // predicate counts as well; `#` counts bytes.
        TextPred::Len(np) => {
            let len = Node(
                NodeKind::Call(
                    Box::new(Node(
                        NodeKind::Access(Box::new(Path::Chain(
                            Box::new(Path::Base(("string".to_owned(), span))),
                            PathSuffix::Dot(("len".to_owned(), span)),
                        ))),
                        span,
                    )),
                    [target.clone()].into(),
                ),
                span,
            );
            or_checks(int_alternatives(np, &len))
        }
        TextPred::Has(part) => {
            compare(&string_find(target, part), ConstValue::Nil, BinOp::NotEqual)
        }
        TextPred::Starts(part) => {
            compare(&string_find(target, part), ConstValue::Int(0), BinOp::Equal)
        }
        TextPred::Ends(_) | TextPred::Regex(_) => {
            return Err(WitnessGap::Opaque(
                format!("the pattern `{tp}`").into_boxed_str(),
            ));
        }
        TextPred::And(items) => and_checks(
            items
                .iter()
                .map(|p| text_check(p, target))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        TextPred::Or(items) => or_checks(
            items
                .iter()
                .map(|p| text_check(p, target))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        TextPred::Not(inner) => Node(
            NodeKind::Unary(Box::new(text_check(inner, target)?), UnOp::Not),
            span,
        ),
    })
}

fn string_find(target: &Expr, part: &str) -> Expr {
    let span = target.1;
    let callee = Node(
        NodeKind::Access(Box::new(Path::Chain(
            Box::new(Path::Base(("string".to_owned(), span))),
            PathSuffix::Dot(("find".to_owned(), span)),
        ))),
        span,
    );
    Node(
        NodeKind::Call(
            Box::new(callee),
            [
                target.clone(),
                literal(
                    ConstValue::String(part.as_bytes().to_vec().into_boxed_slice()),
                    span,
                ),
            ]
            .into(),
        ),
        span,
    )
}

/// A quantified pattern is a loop: every element has to satisfy the inner one,
/// or one of them has to.
fn quant_check(
    q: Quant,
    inner: &Pred,
    target: &Expr,
    target_ty: &Type,
) -> Result<Expr, WitnessGap> {
    let span = target.1;
    let ok = ("ok".to_owned(), span);
    let elem = ("v".to_owned(), span);
    let elem_read = Node(NodeKind::Access(Box::new(Path::Base(elem.clone()))), span);
    let elem_ty = element_of(target_ty);
    let inner_check = pred_check(inner, &elem_read, &elem_ty)?;
    let (cond, value) = match q {
        Quant::ForAll => (
            Node(NodeKind::Unary(Box::new(inner_check), UnOp::Not), span),
            ConstValue::Bool(false),
        ),
        Quant::Exists => (inner_check, ConstValue::Bool(true)),
    };
    let assign = Node(
        NodeKind::Assign(
            [Path::Base(ok.clone())].into(),
            [literal(value, span)].into(),
        ),
        span,
    );
    let stop = Node(NodeKind::Break(None, [].into(), false), span);
    let guard = Node(
        NodeKind::If(If(
            IfClause(Box::new(Block([assign, stop].into())), Box::new(cond)),
            [].into(),
            None,
        )),
        span,
    );
    // A generic loop walks an iterator, not a container. `ipairs` reads an
    // array (or the array part of a table) and `pairs` reads a table, and the
    // static type says which the target is.
    let reader = if matches!(target_ty.kind, TypeKind::Array(_) | TypeKind::Tuple(..)) {
        "ipairs"
    } else {
        "pairs"
    };
    let iter = Node(
        NodeKind::Call(
            Box::new(Node(
                NodeKind::Access(Box::new(Path::Base((reader.to_owned(), span)))),
                span,
            )),
            [target.clone()].into(),
        ),
        span,
    );
    let walk = Node(
        NodeKind::ForGeneric(
            [Path::Base(("_".to_owned(), span)), Path::Base(elem)].into(),
            [iter].into(),
            Box::new(Block([guard].into())),
            false,
            None,
        ),
        span,
    );
    let init = Node(
        NodeKind::Define(
            [((ok.clone(), [].into(), None), span)].into(),
            [literal(ConstValue::Bool(q == Quant::ForAll), span)].into(),
            false,
            false,
        ),
        span,
    );
    let answer = Node(
        NodeKind::Break(
            None,
            [Node(NodeKind::Access(Box::new(Path::Base(ok))), span)].into(),
            false,
        ),
        span,
    );
    Ok(Node(
        NodeKind::Do(Box::new(Block([init, walk, answer].into())), false, None),
        span,
    ))
}

/// `target.key`, keeping whatever path the target already was.
fn field_read(target: &Expr, key: &ConstValue) -> Result<Expr, WitnessGap> {
    let span = target.1;
    let suffix = match key {
        ConstValue::String(name)
            if name
                .first()
                .is_some_and(|b| duka_shared::utils::is_valid_ident(*b, true))
                && name
                    .iter()
                    .all(|b| duka_shared::utils::is_valid_ident(*b, false)) =>
        {
            PathSuffix::Dot((String::from_utf8_lossy(name).into_owned(), span))
        }
        _ => PathSuffix::Index(Box::new(Node(NodeKind::Literal(key.clone()), span))),
    };
    match &target.0 {
        NodeKind::Access(path) => Ok(Node(
            NodeKind::Access(Box::new(Path::Chain(path.clone(), suffix))),
            span,
        )),
        _ => Err(WitnessGap::Opaque(
            "a field of a value that is not a name".into(),
        )),
    }
}

fn index_read(target: &Expr, i: usize) -> Result<Expr, WitnessGap> {
    let span = target.1;
    let suffix = PathSuffix::Index(Box::new(Node(
        NodeKind::Literal(ConstValue::Int(i as i64)),
        span,
    )));
    match &target.0 {
        NodeKind::Access(path) => Ok(Node(
            NodeKind::Access(Box::new(Path::Chain(path.clone(), suffix))),
            span,
        )),
        _ => Err(WitnessGap::Opaque(
            "an element of a value that is not a name".into(),
        )),
    }
}

fn member_steps(path: &Path) -> Option<(Box<str>, Box<[ConstValue]>, bool)> {
    let mut steps: Vec<ConstValue> = vec![];
    let mut nil_checked = false;
    let mut cur = path;
    loop {
        match cur {
            Path::Base((name, _)) => {
                steps.reverse();
                return Some((name.clone().into_boxed_str(), steps.into(), nil_checked));
            }
            Path::Chain(base, PathSuffix::Index(idx)) => {
                steps.push(match &idx.0 {
                    NodeKind::Literal(v) => v.clone(),
                    _ => return None,
                });
                cur = base;
            }
            Path::Chain(base, PathSuffix::Dot((name, _))) => {
                steps.push(ConstValue::String(
                    name.as_bytes().to_vec().into_boxed_slice(),
                ));
                cur = base;
            }
            // `x?[0]` walks the same member a `[0]` does -- the check only
            // says what happens when the base is missing, and the comparison
            // it sits under is what reads that
            Path::Chain(base, PathSuffix::NilCheck(_)) => {
                nil_checked = true;
                cur = base;
            }
            _ => return None,
        }
    }
}

/// A promise read the other way round.
///
/// A guarantee the flow cannot invert -- "not a sub type of", "does not have
/// the member" -- has no negation here, and nothing is known where one is
/// asked for: reading a failed condition as a claim about a name is only done
/// when the claim is exactly the opposite of what the call promised.
fn negate(c: &Constraint) -> Option<Constraint> {
    match c {
        Constraint::Is(s, t) => Some(Constraint::IsNot(s.clone(), t.clone())),
        Constraint::IsNot(s, t) => Some(Constraint::Is(s.clone(), t.clone())),
        _ => None,
    }
}

/// Whether comparing a value of this type with a literal is exact.
///
/// `==` is a method when either side is table-shaped -- a metatable may say
/// a table equals anything -- so a type that could be one of those proves
/// nothing when compared. Everything else compares as itself.
fn cannot_mask_equality(t: &Type) -> bool {
    if let Some(p) = t.pattern() {
        return cannot_mask_equality(&p.base);
    }
    match &(t).kind {
        TypeKind::Nil | TypeKind::Bool | TypeKind::Int | TypeKind::Float | TypeKind::String => true,
        TypeKind::Literal(_) => true,
        // an array carries no metatable -- `__eq` is looked up on tables and
        // userdata only -- so a tuple or array answers as itself
        TypeKind::Tuple(..) | TypeKind::Array(..) => true,
        // a function or coroutine holds no metatable -- `set_metatable` takes
        // a table -- so compared to a literal they answer as themselves, and a
        // recursive alias answers as whatever it wraps
        TypeKind::Function(..) | TypeKind::Coroutine => true,
        TypeKind::Recursive(inner) => cannot_mask_equality(inner),
        TypeKind::Union(us) => us.iter().all(cannot_mask_equality),
        _ => false,
    }
}

/// Drops members of a union that another member accepts, keeping only the
/// widest ones. `accepts(a, b)` means `a` is at least as wide as `b`, so when
/// `a` accepts `b` the `b` adds nothing to the union. This is the join that a
/// control-flow merge wants: a refinement and the type it refines merge to the
/// latter, not to a union of the two.
fn collapse_subsumed(types: Vec<Type>, accepts: impl Fn(&Type, &Type) -> bool) -> Vec<Type> {
    let mut kept: Vec<Type> = vec![];
    for t in types {
        // If an existing member already covers this one, this one is redundant.
        if kept.iter().any(|k| accepts(k, &t)) {
            continue;
        }
        // If this one covers existing members, those become redundant.
        kept.retain(|k| !accepts(&t, k));
        kept.push(t);
    }
    kept
}

/// A type with one value removed.
///
/// A union is read member by member, so removing `nil` from `bool?` leaves
/// `bool` and removing `true` from it leaves `false`. `bool` is the one scalar
/// whose every value can be named: `int` minus `1` is still `int`, but `bool`
/// minus `true` is exactly `false`.
fn without(declared: &Type, removed: &Type) -> Type {
    // Removing nil is exactly stripping the nilability modifier (and any nil
    // union member left over from an older spelling).
    if matches!(removed.kind, TypeKind::Nil) {
        return declared.strip_nilability().0;
    }

    // Removing any other value leaves the nilability alone: `bool? ~= true` is
    // `false?`, not `false`.
    let nil = declared.is_nilable();
    let (core, _) = declared.strip_nilability();
    let mut kept = vec![];
    without_into(&core, removed, &mut kept);
    if nil {
        kept.push(Type::Nil);
    }
    Type::from_union_kept(kept)
}

fn without_into(declared: &Type, removed: &Type, kept: &mut Vec<Type>) {
    if declared == removed {
        return;
    }
    if let Some(p) = declared.pattern() {
        let narrowed = match &(removed).kind {
            TypeKind::Literal(value) => p.excluding(value).map(|p| {
                let mut ty = p.base;
                ty.modifiers.push_mark(TypeMark::Pattern(p.pred));
                ty
            }),
            _ => None,
        };
        kept.push(narrowed.unwrap_or_else(|| declared.clone()));
        return;
    }
    match &(declared).kind {
        TypeKind::Union(us) => {
            for member in us {
                without_into(member, removed, kept);
            }
        }
        TypeKind::Bool => {
            let only = match &(removed).kind {
                TypeKind::Literal(ConstValue::Bool(b)) => Type::Literal(ConstValue::Bool(!b)),
                _ => Type::Bool,
            };
            if !kept.contains(&only) {
                kept.push(only);
            }
        }
        TypeKind::Literal(ConstValue::Bool(_)) if matches!(&(removed).kind, TypeKind::Bool) => {}
        _ => {
            if !kept.contains(declared) {
                kept.push(declared.clone());
            }
        }
    }
}

/// Whether a type has a member called this.
///
/// The class table is read here rather than `Type::field`, which only knows a
/// record: a class member may be written on any class above it, and the chain
/// is a walk through that table rather than a single comparison.
fn has_member(t: &Type, name: &str, objects: &[ObjectType]) -> bool {
    match &(t).kind {
        TypeKind::Object { id, .. } => {
            let mut cur = Some(*id);
            while let Some(i) = cur {
                let Some(o) = objects.get(i) else {
                    return false;
                };
                if o.members.iter().any(|m| &*m.name == name)
                    || o.methods.iter().any(|m| &*m.name == name)
                {
                    return true;
                }
                cur = o.base;
            }
            false
        }
        TypeKind::Record(..) => t.field(name).is_some(),
        TypeKind::Recursive(inner) => has_member(inner, name, objects),
        // a table holds whatever was put in it, and a variable is not decided
        TypeKind::Table(..) | TypeKind::Param(_) | TypeKind::Any => true,
        TypeKind::Union(us) => us.iter().any(|m| has_member(m, name, objects)),
        _ => false,
    }
}

/// Whether a type mentions this type variable.
fn mentions_param_named(t: &Type, name: &str) -> bool {
    match &(t).kind {
        TypeKind::Param(n) => &**n == name,
        TypeKind::Array(Some(i)) => mentions_param_named(i, name),
        TypeKind::Table(k, v, mt) => {
            k.as_deref().is_some_and(|t| mentions_param_named(t, name))
                || v.as_deref().is_some_and(|t| mentions_param_named(t, name))
                || mt.as_deref().is_some_and(|t| mentions_param_named(t, name))
        }
        TypeKind::Object { args, .. } => args.iter().any(|a| mentions_param_named(a, name)),
        TypeKind::Union(us) => us.iter().any(|u| mentions_param_named(u, name)),
        TypeKind::Tuple(items, rest) => items
            .iter()
            .chain(rest.as_deref())
            .any(|i| mentions_param_named(i, name)),
        TypeKind::Record(fs, _) => fs.iter().any(|(_, v)| mentions_param_named(v, name)),
        TypeKind::Recursive(i) => mentions_param_named(i, name),
        _ => false,
    }
}

/// The same constraint about a different subject.
fn subject_of(c: &Constraint, s: Subject) -> Constraint {
    match c {
        Constraint::Is(_, t) => Constraint::Is(s, t.clone()),
        Constraint::IsNot(_, t) => Constraint::IsNot(s, t.clone()),
        Constraint::Sub(_, t) => Constraint::Sub(s, t.clone()),
        Constraint::Has(_, n) => Constraint::Has(s, n.clone()),
        Constraint::Instance(_, t) => Constraint::Instance(s, t.clone()),
        Constraint::Never(_) => Constraint::Never(s),
        Constraint::And(cs) => {
            Constraint::And(cs.iter().map(|c| subject_of(c, s.clone())).collect())
        }
        Constraint::Or(cs) => Constraint::Or(cs.iter().map(|c| subject_of(c, s.clone())).collect()),
        Constraint::Not(c) => Constraint::Not(Box::new(subject_of(c, s))),
    }
}

/// Answers the type variables a guarantee is written about.
fn resolve_against(c: &Constraint, solution: &solver::Solution) -> Constraint {
    let s = c.subject().cloned().unwrap_or(Subject::Arg(0));
    let r = |t: &Type| solution.substitute(t);
    match c {
        Constraint::Is(_, t) => Constraint::Is(s, r(t)),
        Constraint::IsNot(_, t) => Constraint::IsNot(s, r(t)),
        Constraint::Sub(_, t) => Constraint::Sub(s, r(t)),
        Constraint::Instance(_, t) => Constraint::Instance(s, r(t)),
        other => other.clone(),
    }
}

fn element_type_at(t: &Type, index: &ConstValue) -> Option<Type> {
    if let Some(inner) = t.rec_inner() {
        return element_type_at(inner, index).map(|e| substitute_self(&e, t));
    }
    let base = t.structural_base();
    match (&base.kind, index) {
        (TypeKind::Tuple(items, _), ConstValue::Int(i)) => {
            let i = usize::try_from(*i).ok()?;
            items.get(i).cloned()
        }
        (TypeKind::Array(Some(inner)), _) => Some(*(*inner).clone()),
        (TypeKind::Record(fields, _), k) => fields
            .iter()
            .find(|(field, _)| field == k)
            .map(|(_, v)| (**v).clone()),
        _ => None,
    }
}

fn element_can_equal(elem: &Type, value: &ConstValue) -> bool {
    match &(elem.structural_base()).kind {
        TypeKind::Literal(v) => *v == *value,
        TypeKind::Union(us) => us.iter().any(|m| element_can_equal(m, value)),
        TypeKind::Int | TypeKind::Float => {
            matches!(value, ConstValue::Int(_) | ConstValue::Float(_))
        }
        TypeKind::String => matches!(value, ConstValue::String(_)),
        TypeKind::Bool => matches!(value, ConstValue::Bool(_)),
        TypeKind::Nil => matches!(value, ConstValue::Nil),
        _ => true,
    }
}

/// Whether a literal definitely satisfies a comparison against `value`.
/// Returns `None` when the two are not comparable (then the type cannot be
/// ruled out by this comparison).
fn literal_cmp_satisfies(lit: &ConstValue, op: CmpOp, value: &ConstValue) -> Option<bool> {
    use std::cmp::Ordering;
    let ord = match (lit, value) {
        (ConstValue::Int(a), ConstValue::Int(b)) => a.cmp(b),
        (ConstValue::Int(a), ConstValue::Float(b)) => (*a as f64).partial_cmp(b)?,
        (ConstValue::Float(a), ConstValue::Int(b)) => a.partial_cmp(&(*b as f64))?,
        (ConstValue::Float(a), ConstValue::Float(b)) => a.partial_cmp(b)?,
        (ConstValue::String(a), ConstValue::String(b)) => a.cmp(b),
        _ => return None,
    };
    Some(match op {
        CmpOp::Gt => ord == Ordering::Greater,
        CmpOp::Ge => ord != Ordering::Less,
        CmpOp::Lt => ord == Ordering::Less,
        CmpOp::Le => ord != Ordering::Greater,
        CmpOp::Eq => ord == Ordering::Equal,
        CmpOp::Ne => ord != Ordering::Equal,
    })
}

/// Narrows a type by a comparison `x op value`. Unions drop literal members
/// that cannot satisfy it; patterns intersect their predicate with the claim;
/// a bare scalar type is left as it is.
fn with_pattern(base: Type, pred: Pred) -> Type {
    let mut ty = base;
    ty.modifiers.push_mark(TypeMark::Pattern(pred));
    ty
}

fn without_labels(t: &Type) -> Type {
    let mut base = t.clone();
    base.modifiers.clear_labels();
    base
}

fn with_labels(mut base: Type, labels: &[Label]) -> Type {
    for label in labels {
        base.modifiers.push_mark(TypeMark::Label(label.clone()));
    }
    base
}

fn narrow_by_cmp(t: &Type, op: CmpOp, value: &ConstValue) -> Type {
    let labels = t.labels();
    if !labels.is_empty() {
        return match narrow_by_cmp(&without_labels(t), op, value) {
            t if t.kind == TypeKind::Never => Type::Never,
            base => with_labels(base, &labels),
        };
    }
    if let Some(p) = t.pattern() {
        let claim = match value {
            ConstValue::Int(i) => Pred::Int(NumPred::cmp(op, *i)),
            ConstValue::Float(f) => Pred::Num(NumPred::cmp(op, (*f).into())),
            _ => return t.clone(),
        };
        let pred = match &p.pred {
            Pred::Int(existing) => match claim {
                Pred::Int(c) => Pred::Int(existing.clone().and(c)),
                _ => return t.clone(),
            },
            Pred::Num(existing) => match claim {
                Pred::Num(c) => Pred::Num(existing.clone().and(c)),
                Pred::Int(c) => Pred::Num(existing.clone().and(c.map(|i| (i as f64).into()))),
                _ => return t.clone(),
            },
            _ => return t.clone(),
        };
        return with_pattern(p.base, pred);
    }
    match &(t).kind {
        TypeKind::Union(us) => {
            let mut kept: Vec<Type> = us
                .iter()
                .filter(|m| match &(m).kind {
                    TypeKind::Literal(lit) => literal_cmp_satisfies(lit, op, value).unwrap_or(true),
                    _ => true,
                })
                .cloned()
                .collect();
            if t.is_nilable() {
                kept.push(Type::Nil);
            }
            Type::from_union_kept(kept)
        }
        TypeKind::Literal(lit) => {
            if literal_cmp_satisfies(lit, op, value).unwrap_or(true) {
                t.clone()
            } else {
                Type::Never
            }
        }
        _ => t.clone(),
    }
}

/// Narrows a position by a claim about what it equals, keeping any member
/// that could carry a metatable and answer for anything.
fn narrow_pos(pos: &Type, value: &ConstValue, is_equal: bool) -> Type {
    let labels = pos.labels();
    if !labels.is_empty() {
        return match narrow_pos(&without_labels(pos), value, is_equal) {
            t if t.kind == TypeKind::Never => Type::Never,
            base => with_labels(base, &labels),
        };
    }
    if let Some(p) = pos.pattern() {
        return match narrow_pos(&p.base, value, is_equal) {
            t if t.kind == TypeKind::Never => Type::Never,
            base => with_pattern(base, p.pred),
        };
    }

    if value == &ConstValue::Nil {
        // A table may answer `== nil` through a metatable, so the comparison
        // proves nothing about it. Everywhere else `== nil` is exact: the type
        // becomes nil when it allows nil, and is uninhabited when it does not.
        if !cannot_mask_equality(pos) {
            return pos.clone();
        }
        return if is_equal {
            if pos.is_nilable() {
                Type::Nil
            } else {
                Type::Never
            }
        } else {
            pos.strip_nilability().0
        };
    }

    let nil = pos.is_nilable();
    let (core, _) = pos.strip_nilability();
    let keeps = |m: &Type| {
        if !cannot_mask_equality(m) {
            return true;
        }
        if is_equal {
            element_can_equal(m, value)
        } else {
            !matches!( &(m).kind, TypeKind::Literal(v) if *v == *value)
        }
    };
    let mut kept = match &(core).kind {
        TypeKind::Union(us) => us.iter().filter(|m| keeps(m)).cloned().collect(),
        _ if keeps(&core) => vec![core],
        _ => vec![],
    };
    if nil {
        kept.push(Type::Nil);
    }
    Type::from_union_kept(kept)
}

/// Puts a narrowed member back into its holder, or nothing where one type is
/// shared across every index or key -- one check says nothing about the rest.
fn write_pos(t: &Type, key: &ConstValue, new: &Type) -> Option<Type> {
    match (&t.kind, key) {
        (TypeKind::Record(fields, mt), k) => {
            let mut out = fields.clone();
            let slot = out.iter_mut().find(|(field, _)| field == k)?;
            *slot.1 = new.clone();
            let mut ty = Type::TypeTable(out, mt.clone());
            ty.modifiers = t.modifiers.clone();
            Some(ty)
        }
        (TypeKind::Tuple(items, rest), ConstValue::Int(i)) => {
            let i = usize::try_from(*i).ok()?;
            let mut out = items.clone();
            *out.get_mut(i)? = new.clone();
            let mut ty = Type::TypeTuple(out, rest.clone());
            ty.modifiers = t.modifiers.clone();
            Some(ty)
        }
        (TypeKind::Recursive(inner), _) => {
            let mut ty = Type::Rec(write_pos(&inner, key, new)?);
            ty.modifiers = t.modifiers.clone();
            Some(ty)
        }
        _ => None,
    }
}

/// Narrows the member a path reaches and hands back the root rebuilt with it;
/// a union keeps every member that still works and answers nothing where the
/// walk cannot be taken.
fn narrow_by_path(
    base: &Type,
    steps: &[ConstValue],
    value: &ConstValue,
    is_equal: bool,
) -> Option<Type> {
    if let TypeKind::Union(us) = &(base).kind {
        let nil = base.is_nilable();
        let mut kept: Vec<Type> = us
            .iter()
            .filter_map(|m| match narrow_by_path(m, steps, value, is_equal) {
                Some(narrowed) if narrowed.kind == TypeKind::Never => None,
                Some(narrowed) => Some(narrowed),
                None => Some(m.clone()),
            })
            .collect();
        if nil {
            kept.push(Type::Nil);
        }
        return Some(Type::from_union_kept(kept));
    }
    let (key, rest) = steps.split_first()?;
    let pos = element_type_at(base, key)?;
    if rest.is_empty() {
        let narrowed = narrow_pos(&pos, value, is_equal);
        if narrowed == Type::Never {
            return Some(Type::Never);
        }
        return match write_pos(base, key, &narrowed) {
            Some(written) => Some(written),
            None => Some(base.clone()),
        };
    }
    let inner = narrow_by_path(&pos, rest, value, is_equal)?;
    if inner == Type::Never {
        return Some(Type::Never);
    }
    if inner == pos {
        return Some(base.clone());
    }
    write_pos(base, key, &inner)
}

/// The `typeof` counterpart of [`narrow_by_path`]: it narrows the member a path
/// reaches by the kind named, and hands the holder back rebuilt around it.
fn narrow_by_typeof_path(
    base: &Type,
    steps: &[ConstValue],
    kind: &str,
    is_equal: bool,
) -> Option<Type> {
    if let TypeKind::Union(us) = &(base).kind {
        let nil = base.is_nilable();
        let mut kept: Vec<Type> = us
            .iter()
            .filter_map(|m| match narrow_by_typeof_path(m, steps, kind, is_equal) {
                Some(narrowed) if narrowed.kind == TypeKind::Never => None,
                Some(narrowed) => Some(narrowed),
                None => Some(m.clone()),
            })
            .collect();
        if nil {
            kept.push(Type::Nil);
        }
        return Some(Type::from_union_kept(kept));
    }
    let (key, rest) = steps.split_first()?;
    let pos = element_type_at(base, key)?;
    if rest.is_empty() {
        let narrowed = narrow_by_typeof(&pos, kind, is_equal);
        if narrowed == Type::Never {
            return Some(Type::Never);
        }
        return match write_pos(base, key, &narrowed) {
            Some(written) => Some(written),
            None => Some(base.clone()),
        };
    }
    let inner = narrow_by_typeof_path(&pos, rest, kind, is_equal)?;
    if inner == Type::Never {
        return Some(Type::Never);
    }
    if inner == pos {
        return Some(base.clone());
    }
    write_pos(base, key, &inner)
}

/// The `is` counterpart of [`narrow_by_typeof_path`]: it narrows the member a
/// path reaches to what it has in common with `want`, and hands the holder
/// back rebuilt around it.
fn narrow_by_type_path(base: &Type, steps: &[ConstValue], want: &Type) -> Option<Type> {
    if let TypeKind::Union(us) = &base.kind {
        let nil = base.is_nilable();
        let mut kept: Vec<Type> = us
            .iter()
            .filter_map(|m| match narrow_by_type_path(m, steps, want) {
                Some(narrowed) if narrowed.kind == TypeKind::Never => None,
                Some(narrowed) => Some(narrowed),
                None => Some(m.clone()),
            })
            .collect();
        if nil {
            kept.push(Type::Nil);
        }
        return Some(Type::from_union_kept(kept));
    }
    let (key, rest) = steps.split_first()?;
    let pos = element_type_at(base, key)?;
    if rest.is_empty() {
        let narrowed = overlap_types(&pos, want);
        if narrowed == Type::Never {
            return Some(Type::Never);
        }
        return match write_pos(base, key, &narrowed) {
            Some(written) => Some(written),
            None => Some(base.clone()),
        };
    }
    let inner = narrow_by_type_path(&pos, rest, want)?;
    if inner == Type::Never {
        return Some(Type::Never);
    }
    if inner == pos {
        return Some(base.clone());
    }
    write_pos(base, key, &inner)
}

/// [`TypeCheckerCtx::overlap`] without a checker: the union distribution and
/// the `any`/`unknown` cases, which are all a member walk needs.
fn overlap_types(a: &Type, b: &Type) -> Type {
    if a == b {
        return a.clone();
    }
    match (&a.kind, &b.kind) {
        (TypeKind::Union(us), _) => Type::from_union_kept(
            us.iter()
                .map(|m| overlap_types(m, b))
                .filter(|m| m.kind != TypeKind::Never)
                .collect(),
        ),
        (_, TypeKind::Union(us)) => Type::from_union_kept(
            us.iter()
                .map(|m| overlap_types(a, m))
                .filter(|m| m.kind != TypeKind::Never)
                .collect(),
        ),
        (TypeKind::Any, _) | (TypeKind::Unknown, _) => b.clone(),
        (_, TypeKind::Any) | (_, TypeKind::Unknown) => a.clone(),
        _ if std::mem::discriminant(&a.kind) == std::mem::discriminant(&b.kind) => a.clone(),
        _ => Type::Never,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::Cursor;

    use super::substitute_params;

    use duka_shared::docs::{
        BuiltinInfo, DocType, MetaInfo, MetaItemInfo, MetaScope, ParamMeta, ReturnMeta, WhereMeta,
    };
    use duka_shared::dtype::Type;
    use duka_shared::effects::{Effect, EffectFlags, EffectParamFlags, EffectSet};
    use duka_shared::errors::DukaErrorLevel;
    use duka_shared::types::{DukaAnalyzer, DukaLexer, DukaParser, SourceName};

    use crate::analyzer::{BasicAnalyzer, DukaTypeChecker, ScopeAnalysis};

    use crate::{
        analyzer::AnalyzerData, analyzer::BuiltinRules, analyzer::ScopeAnalyzer,
        analyzer::TypeAnalyzer, analyzer::TypeChecker, lexer::LexerWithMacro, parser::Parser,
        parser::ast::DukaChunk,
    };

    /// The errors a source produces when a builtin is provided that says what
    /// its own type is.
    ///
    /// The builtin's type is read where the scope is, so the injection has to
    /// be part of the run: a name the builtin holds is a name the scope has to
    /// know.
    fn check_with_builtin(source: &str, builtin: &'static MetaInfo) -> Vec<DukaSpannedError> {
        let lexer = LexerWithMacro::new(
            Cursor::new(source),
            SourceName::Virtual("test".into()),
            Default::default(),
        );
        let stream = lexer.tokenize().unwrap();
        let chunk =
            Parser::parse(stream, duka_shared::config::DukaParserConfig::default()).unwrap();
        let registrations: &[BuiltinInfo] = &[(MetaScope::Global, builtin.clone())];
        let (data, errors) = ScopeAnalyzer.analyze(&chunk, Default::default());
        let (data, errors2) =
            DukaTypeChecker::check(&TypeAnalyzer::new(registrations), &chunk, data, None);
        let (_data, errors3) =
            DukaTypeChecker::check(&TypeChecker::default(), &chunk, data.0, None);
        errors.chain(errors2).chain(errors3).collect()
    }

    /// A builtin may name a type the language declares, and the name is read
    /// where the scope is.
    #[test]
    fn a_builtin_can_name_a_type_the_scope_declares() {
        const MEMBER: MetaInfo = MetaInfo {
            name: "answer",
            doc: "",
            example: None,
            info: MetaItemInfo::Function {
                returns: ReturnMeta {
                    text: "",
                    tys: &[DocType::Named("Status", &[])],
                    var_arg: false,
                },
                params: &[],
                type_params: &[],
                where_clauses: &[],
                constraints: &[],
            },
            flags: &[],
        };
        static MODULE: MetaInfo = MetaInfo {
            name: "test",
            doc: "",
            example: None,
            info: MetaItemInfo::Module { inner: &[MEMBER] },
            flags: &[],
        };
        let errors = check_with_builtin(
            "type Status = string\nlocal x: int = answer()\nreturn x\n",
            &MODULE,
        );
        assert!(
            errors.iter().any(|e| e.to_string().contains("string")),
            "{errors:?}"
        );
    }

    /// A userdata instance method takes the receiver as its first parameter, and
    /// `:` skips it. A static method was written without one, so `:` must not
    /// skip the first argument it does take.
    #[test]
    fn a_userdata_method_knows_whether_it_takes_a_receiver() {
        const MAKE: MetaInfo = MetaInfo {
            name: "make_counter",
            doc: "",
            example: None,
            info: MetaItemInfo::Function {
                returns: ReturnMeta {
                    text: "",
                    tys: &[DocType::UserData("Counter")],
                    var_arg: false,
                },
                params: &[],
                type_params: &[],
                where_clauses: &[],
                constraints: &[],
            },
            flags: &[],
        };
        const SAME: MetaInfo = MetaInfo {
            name: "same",
            doc: "",
            example: None,
            info: MetaItemInfo::Function {
                returns: ReturnMeta {
                    text: "",
                    tys: &[DocType::Base(Type::Bool)],
                    var_arg: false,
                },
                params: &[
                    ParamMeta {
                        name: "self",
                        ty: DocType::UserData("Counter"),
                        optional: false,
                        default: None,
                        var_arg: false,
                        doc: None,
                    },
                    ParamMeta {
                        name: "other",
                        ty: DocType::UserData("Counter"),
                        optional: false,
                        default: None,
                        var_arg: false,
                        doc: None,
                    },
                ],
                type_params: &[],
                where_clauses: &[],
                constraints: &[],
            },
            flags: &[],
        };
        const BUMP: MetaInfo = MetaInfo {
            name: "bump",
            doc: "",
            example: None,
            info: MetaItemInfo::Function {
                returns: ReturnMeta {
                    text: "",
                    tys: &[DocType::Base(Type::Int)],
                    var_arg: false,
                },
                params: &[ParamMeta {
                    name: "by",
                    ty: DocType::Base(Type::Int),
                    optional: false,
                    default: None,
                    var_arg: false,
                    doc: None,
                }],
                type_params: &[],
                where_clauses: &[],
                constraints: &[],
            },
            flags: &[("static_method", &[])],
        };
        const COUNTER: MetaInfo = MetaInfo {
            name: "Counter",
            doc: "",
            example: None,
            info: MetaItemInfo::UserData {
                ty_name: "Counter",
                methods: &[SAME, BUMP],
            },
            flags: &[],
        };
        static MODULE: MetaInfo = MetaInfo {
            name: "test",
            doc: "",
            example: None,
            info: MetaItemInfo::Module {
                inner: &[MAKE, COUNTER],
            },
            flags: &[],
        };
        // `c:same(c)` is the receiver plus one `Self` argument.
        let errors = check_with_builtin(
            "local c = make_counter()\nlocal ok = c:same(c)\nlocal n = c.bump(2)\nreturn n\n",
            &MODULE,
        );
        assert!(errors.is_empty(), "{errors:?}");
        // and a string is not a `Counter`.
        let errors = check_with_builtin("local c = make_counter()\nc:same(1)\nreturn 1\n", &MODULE);
        assert!(!errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn an_unknown_effect_atom_is_reported() {
        const BLANK: MetaInfo = MetaInfo {
            name: "blank",
            doc: "",
            example: None,
            info: MetaItemInfo::Module { inner: &[] },
            flags: &[],
        };
        let errors = effects_errors("@effects(nonsense) function bail() end\n", &BLANK);
        assert_eq!(errors.len(), 1, "{errors:?}");
    }

    #[test]
    fn a_denied_effect_the_body_has_is_rejected() {
        use duka_shared::errors::{DukaErrorKind, DukaSemanticError};
        const BOOM: MetaInfo = MetaInfo {
            name: "boom",
            doc: "",
            example: None,
            info: MetaItemInfo::Function {
                returns: ReturnMeta {
                    text: "",
                    tys: &[],
                    var_arg: false,
                },
                params: &[],
                type_params: &[],
                where_clauses: &[],
                constraints: &[],
            },
            flags: &[("effects", &["throw"])],
        };
        const ROOT: MetaInfo = MetaInfo {
            name: "booms",
            doc: "",
            example: None,
            info: MetaItemInfo::Module { inner: &[BOOM] },
            flags: &[],
        };
        let errors = effects_errors(
            "@effects(deny(throw))\nfunction bail()\nboom()\nend\n",
            &ROOT,
        );
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            matches!(
                errors[0].kind,
                DukaErrorKind::Semantic(DukaSemanticError::AttributeInvalidArg(..))
            ),
            "{errors:?}"
        );
    }

    #[test]
    fn an_effect_travels_through_a_function_that_calls_another() {
        use duka_shared::errors::{DukaErrorKind, DukaSemanticError};
        const BOOM: MetaInfo = MetaInfo {
            name: "boom",
            doc: "",
            example: None,
            info: MetaItemInfo::Function {
                returns: ReturnMeta {
                    text: "",
                    tys: &[],
                    var_arg: false,
                },
                params: &[],
                type_params: &[],
                where_clauses: &[],
                constraints: &[],
            },
            flags: &[("effects", &["throw"])],
        };
        const ROOT: MetaInfo = MetaInfo {
            name: "booms",
            doc: "",
            example: None,
            info: MetaItemInfo::Module { inner: &[BOOM] },
            flags: &[],
        };
        let errors = effects_errors(
            "function inner()\n    boom()\nend\n\
             @effects(deny(throw))\nfunction outer()\n    inner()\nend\n",
            &ROOT,
        );
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            matches!(
                errors[0].kind,
                DukaErrorKind::Semantic(DukaSemanticError::AttributeInvalidArg(_, ref atom, _))
                    if atom.as_ref() == "throw"
            ),
            "{errors:?}"
        );
    }

    #[test]
    fn an_effect_parameter_in_source_is_parsed_and_rendered() {
        let types = alias_types("@effects(external(io)) function f() end\n");
        assert_eq!(
            types.get("f").map(String::as_str),
            Some("function() @effects(external(io))"),
            "a source-level effect parameter survives into the type"
        );
    }

    #[test]
    fn writing_a_global_field_carries_its_mutable_effect() {
        const BLANK: MetaInfo = MetaInfo {
            name: "blank",
            doc: "",
            example: None,
            info: MetaItemInfo::Module { inner: &[] },
            flags: &[],
        };
        let source = "\
t = {}
@effects(deny(mutable)) function caller()
    t.x = 1
end
";
        let errors = effects_errors(source, &BLANK);
        assert!(
            errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::AttributeInvalidArg(..))
            )),
            "writing a global field carries mutable: {errors:?}"
        );
    }

    #[test]
    fn set_metatable_carries_its_mutable_effect() {
        const BLANK: MetaInfo = MetaInfo {
            name: "blank",
            doc: "",
            example: None,
            info: MetaItemInfo::Module { inner: &[] },
            flags: &[],
        };
        let source = "\
@effects(deny(mutable)) function caller()
    local t = set_metatable({}, {})
end
";
        let errors = effects_errors(source, &BLANK);
        assert!(
            errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::AttributeInvalidArg(..))
            )),
            "set_metatable's mutable effect reaches the caller: {errors:?}"
        );
    }

    #[test]
    fn effects_from_every_arm_of_a_function_union_propagate() {
        const BLANK: MetaInfo = MetaInfo {
            name: "blank",
            doc: "",
            example: None,
            info: MetaItemInfo::Module { inner: &[] },
            flags: &[],
        };
        let source = "\
@declare local h: (function(): @effects(throw) | function(): @effects(external))
@effects(deny(external)) function caller()
    h()
end
";
        let errors = effects_errors(source, &BLANK);
        assert!(
            errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::AttributeInvalidArg(..))
            )),
            "both arms' effects reach the caller: {errors:?}"
        );
    }

    #[test]
    fn an_endless_loop_warns_about_divergence() {
        let source = "while true do\nend\n";
        let lexer = LexerWithMacro::new(
            Cursor::new(source),
            SourceName::Virtual("test".into()),
            Default::default(),
        );
        let chunk = Parser::parse(
            lexer.tokenize().unwrap(),
            duka_shared::config::DukaParserConfig::default(),
        )
        .unwrap();
        let pipeline = ScopeAnalyzer.chain(crate::analyzer::BasicAnalyzer);
        let (data, errors) = pipeline.analyze(&chunk, Default::default());
        let (_, errors2) = TypeChecker::default().check(&chunk, data, None);

        let errors: Vec<_> = errors.chain(errors2).collect();
        assert!(
            errors.iter().any(|e| {
                matches!(
                    e.kind,
                    DukaErrorKind::Semantic(DukaSemanticError::MayNotTerminate)
                ) && e.level == DukaErrorLevel::Warning
            }),
            "an endless loop warns: {errors:?}"
        );
    }

    #[test]
    fn a_loop_with_a_break_does_not_warn() {
        let source = "while true do\n    break\nend\n";
        let lexer = LexerWithMacro::new(
            Cursor::new(source),
            SourceName::Virtual("test".into()),
            Default::default(),
        );
        let chunk = Parser::parse(
            lexer.tokenize().unwrap(),
            duka_shared::config::DukaParserConfig::default(),
        )
        .unwrap();
        let pipeline = ScopeAnalyzer.chain(crate::analyzer::BasicAnalyzer);
        let (data, errors) = pipeline.analyze(&chunk, Default::default());
        let (_, errors2) = TypeChecker::default().check(&chunk, data, None);
        let errors: Vec<_> = errors.chain(errors2).collect();

        assert!(
            !errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::MayNotTerminate)
            )),
            "a breakable loop does not warn: {errors:?}"
        );
    }

    fn effects_errors(source: &str, builtin: &MetaInfo) -> Vec<DukaSpannedError> {
        effects_errors_with(source, builtin, Default::default())
    }

    fn effects_errors_with(
        source: &str,
        builtin: &MetaInfo,
        config: duka_shared::config::DukaAnalyzerConfig,
    ) -> Vec<DukaSpannedError> {
        let lexer = LexerWithMacro::new(
            Cursor::new(source),
            SourceName::Virtual("test".into()),
            Default::default(),
        );
        let chunk = Parser::parse(
            lexer.tokenize().unwrap(),
            duka_shared::config::DukaParserConfig::default(),
        )
        .unwrap();
        let registrations: &[BuiltinInfo] = &[(MetaScope::Global, builtin.clone())];
        let (data, e1) = ScopeAnalyzer.analyze(&chunk, config);
        let (_data, e2) = TypeAnalyzer::new(registrations).check(&chunk, data, None);
        e1.chain(e2.into_iter()).collect()
    }

    /// A builtin that throws, and a module exporting it.
    const BOOM: MetaInfo = MetaInfo {
        name: "boom",
        doc: "",
        example: None,
        info: MetaItemInfo::Function {
            returns: ReturnMeta {
                text: "",
                tys: &[],
                var_arg: false,
            },
            params: &[],
            type_params: &[],
            where_clauses: &[],
            constraints: &[],
        },
        flags: &[("effects", &["throw"])],
    };
    const BOOMS: MetaInfo = MetaInfo {
        name: "booms",
        doc: "",
        example: None,
        info: MetaItemInfo::Module { inner: &[BOOM] },
        flags: &[],
    };

    fn only(effect: Effect) -> EffectSet {
        EffectSet {
            yes: EffectFlags::from(effect),
            no: EffectFlags::empty(),
            params: EffectParamFlags::empty(),
        }
    }

    #[test]
    fn a_project_policy_rejects_a_disabled_effect_at_the_top_level() {
        use duka_shared::errors::{DukaErrorKind, DukaSemanticError};
        let errors = effects_errors_with(
            "boom()\n",
            &BOOMS,
            duka_shared::config::DukaAnalyzerConfig {
                effects: Some(only(Effect::Mutable)),
                ..Default::default()
            },
        );
        assert!(
            errors.iter().any(|e| matches!(
                &e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::EffectDenied(atom))
                    if atom.as_ref() == "throw"
            )),
            "{errors:?}"
        );
    }

    #[test]
    fn a_project_policy_accepts_an_enabled_effect() {
        let errors = effects_errors_with(
            "boom()\n",
            &BOOMS,
            duka_shared::config::DukaAnalyzerConfig {
                effects: Some(only(Effect::Throw)),
                ..Default::default()
            },
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn a_project_policy_checks_inside_a_closure_that_is_never_called() {
        use duka_shared::errors::{DukaErrorKind, DukaSemanticError};
        // `f` is never called: the file is still wrong, because the body is
        // code this file contains
        let errors = effects_errors_with(
            "local f = function() boom() end\n",
            &BOOMS,
            duka_shared::config::DukaAnalyzerConfig {
                effects: Some(only(Effect::Mutable)),
                ..Default::default()
            },
        );
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            matches!(
                &errors[0].kind,
                DukaErrorKind::Semantic(DukaSemanticError::EffectDenied(atom))
                    if atom.as_ref() == "throw"
            ),
            "{errors:?}"
        );
    }

    #[test]
    fn a_closure_carries_its_effects_in_its_type() {
        let types = symbol_types_with("local f = function() boom() end\n", &BOOMS);
        assert!(
            types
                .get("f")
                .is_some_and(|ty| ty.contains("@effects(throw)")),
            "{types:?}"
        );
    }

    #[test]
    fn a_function_carries_its_effects_in_its_type() {
        let types = symbol_types_with("function f() boom() end\n", &BOOMS);
        assert!(
            types
                .get("f")
                .is_some_and(|ty| ty.contains("@effects(throw)")),
            "{types:?}"
        );
    }

    fn symbol_types_with(source: &str, builtin: &MetaInfo) -> HashMap<String, String> {
        let lexer = LexerWithMacro::new(
            Cursor::new(source),
            SourceName::Virtual("test".into()),
            Default::default(),
        );
        let chunk = Parser::parse(
            lexer.tokenize().unwrap(),
            duka_shared::config::DukaParserConfig::default(),
        )
        .unwrap();
        let registrations: &[BuiltinInfo] = &[(MetaScope::Global, builtin.clone())];
        let (data, e1) = ScopeAnalyzer.analyze(&chunk, Default::default());
        let (data, e2) =
            DukaTypeChecker::check(&TypeAnalyzer::new(registrations), &chunk, data, None);
        let errors: Vec<_> = e1.chain(e2).collect();
        assert!(errors.is_empty(), "{errors:?}");
        let mut out = HashMap::new();
        for scope in data.0.1.symbols.scopes() {
            for (name, syms) in scope.all_symbols() {
                if let Some(last) = syms.last() {
                    out.insert(
                        name.to_string(),
                        last.ty_display.as_deref().unwrap_or("").to_owned(),
                    );
                }
            }
        }
        out
    }

    /// A name applied to arguments is a type function call, the way a type
    /// position reads it.
    #[test]
    fn a_builtin_can_apply_a_type_function_the_scope_declares() {
        const MEMBER: MetaInfo = MetaInfo {
            name: "answer",
            doc: "",
            example: None,
            info: MetaItemInfo::Function {
                returns: ReturnMeta {
                    text: "",
                    tys: &[DocType::Named("Nilable", &[DocType::Base(Type::Bool)])],
                    var_arg: false,
                },
                params: &[],
                type_params: &[],
                where_clauses: &[],
                constraints: &[],
            },
            flags: &[],
        };
        static MODULE: MetaInfo = MetaInfo {
            name: "test",
            doc: "",
            example: None,
            info: MetaItemInfo::Module { inner: &[MEMBER] },
            flags: &[],
        };
        let errors = check_with_builtin(
            "type function Nilable(t)\n    return t?\nend\nlocal x: int = answer()\nreturn x\n",
            &MODULE,
        );
        assert!(
            errors.iter().any(|e| e.to_string().contains("bool")),
            "{errors:?}"
        );
    }

    #[test]
    fn a_break_in_a_closure_has_no_body_to_leave() {
        for src in [
            "return do local f = function() break end break 1 end",
            "return do local f = function() break 1 end break 1 end",
            "for i = 1, 3 do local f = function() break end end",
            "for i = 1, 3 do local f = function() continue end end",
        ] {
            let errors = analyze_all(src);
            assert!(!errors.is_empty(), "{src} => no diagnostic");
        }
    }

    fn analyze_all(source: &str) -> Vec<DukaSpannedError> {
        let lexer = LexerWithMacro::new(
            Cursor::new(source),
            SourceName::Virtual("test".into()),
            Default::default(),
        );
        let chunk = Parser::parse(
            lexer.tokenize().unwrap(),
            duka_shared::config::DukaParserConfig::default(),
        )
        .unwrap();
        let pipeline = ScopeAnalyzer.chain(BasicAnalyzer);
        let (data, errors) = pipeline.analyze(&chunk, Default::default());
        let (_, errors2) = TypeChecker::default().check(&chunk, data, None);
        errors.chain(errors2.into_iter()).collect()
    }

    fn check(source: &str) -> Vec<DukaSpannedError> {
        let lexer = LexerWithMacro::new(
            Cursor::new(source),
            SourceName::Virtual("test".into()),
            Default::default(),
        );
        let stream = lexer.tokenize().unwrap();
        let chunk =
            Parser::parse(stream, duka_shared::config::DukaParserConfig::default()).unwrap();
        dbg!(&chunk);
        let (data, errors) = ScopeAnalyzer.analyze(&chunk, Default::default());
        let (_, errors2) = TypeChecker::default().check(&chunk, data, None);

        dbg!(errors.chain(errors2.into_iter()).collect())
    }

    fn is_error(errors: &[DukaSpannedError]) -> bool {
        errors.iter().any(|e| {
            matches!(
                e.kind,
                DukaErrorKind::Semantic(
                    DukaSemanticError::TypeMismatchEqual(..)
                        | DukaSemanticError::TypeMismatchAssign(..)
                        | DukaSemanticError::TypeMismatchReturn(..)
                        | DukaSemanticError::TypeMismatchArg(..)
                        | DukaSemanticError::ArgumentCountMismatch(..)
                        | DukaSemanticError::TypeParamBoundViolated(..)
                )
            )
        })
    }

    /// A type argument written on a member call is not decoration: it fixes the
    /// variables, and the arguments have to fit what it fixed them to.
    #[test]
    fn explicit_member_type_argument_is_checked() {
        let ok = check(
            "local function push<T>(arr: array<T>, val: T)\nend\nlocal t = { push = push }\nt.push.<int>([1], 2)\nreturn 0\n",
        );
        assert!(!is_error(&ok), "{ok:?}");
        let errors = check(
            "local function push<T>(arr: array<T>, val: T)\nend\nlocal t = { push = push }\nt.push.<string>([1], 13)\nreturn 0\n",
        );
        assert!(is_error(&errors), "{errors:?}");
    }

    /// A generic `for` over an array or table names its variables from what it
    /// iterates: an array yields its elements, a table its value, or its key
    /// and value when two names are written.
    #[test]
    fn generic_for_var_from_iterator_function() {
        let errors = check(
            r#"
local i = 0
local gen = function()
    i = i + 1
    if i > 4 then return false end
    return true, i
end
for k in gen do
    local n: int = k
end
return 0
"#,
        );
        assert!(!is_error(&errors), "{errors:?}");
    }

    #[test]
    fn generic_for_var_with_continue_break() {
        let errors = check(
            r#"
local i = 0
local gen = function()
    i = i + 1
    if i > 4 then return false end
    return true, i
end
for k in gen do
    if k == 2 then continue end
    if k == 4 then break end
    local n: int = k
end
return 0
"#,
        );
        assert!(!is_error(&errors), "{errors:?}");
    }

    #[test]
    fn generic_for_names_its_variables_from_what_it_iterates() {
        let errors = check(
            r#"
local arr = [1, 2]
for v in arr do
    local i: int = v
end
local tab = { a = 1 }
for v in tab do
    local i: int = v
end
for k, v in tab do
    local ks: string = k
    local i: int = v
end
return 0
"#,
        );
        assert!(!is_error(&errors), "{errors:?}");
    }

    #[test]
    fn structural_union_narrows_by_element_comparison() {
        let errors = check(
            r#"
local function f(a: ["true", int] | ["false", bool])
    if a[0] == "true" then
        local n: int = a[1]
    end
end
return 0
"#,
        );
        assert!(!is_error(&errors), "{errors:?}");
    }

    #[test]
    fn structural_union_narrows_by_element_comparison_else() {
        let errors = check(
            r#"
local function f(a: ["true", int] | ["false", bool])
    if a[0] == "true" then
        local n: int = a[1]
    else
        local b: bool = a[1]
    end
end
return 0
"#,
        );
        assert!(!is_error(&errors), "{errors:?}");
    }

    #[test]
    fn wide_scalar_element_narrows_only_where_possible() {
        let narrowed = check(
            r#"
local function f(u: [int, int] | [string, bool])
    if u[0] == 1 then
        local n: int = u[1]
    end
end
return 0
"#,
        );
        assert!(!is_error(&narrowed), "{narrowed:?}");

        let conservative = check(
            r#"
local function f(u: [int, int] | [string, bool])
    if u[0] == 1 then
    else
        local b: bool = u[1]
    end
end
return 0
"#,
        );
        assert!(is_error(&conservative), "{conservative:?}");
    }

    #[test]
    fn while_condition_narrows_structural_union() {
        let errors = check(
            r#"
local function f(a: ["true", int] | ["false", bool])
    while a[0] == "true" do
        local n: int = a[1]
    end
end
return 0
"#,
        );
        assert!(!is_error(&errors), "{errors:?}");
    }

    #[test]
    fn member_path_narrows_a_record_field() {
        let src = "local function f(cfg: { host: \"a\" | \"b\", port: int }) ";
        let ok = check(&format!(
            "{src} if cfg.host == \"a\" then local s: \"a\" = cfg.host end \
                   if cfg.host ~= \"a\" then local t: \"b\" = cfg.host end \
                   end return 0"
        ));
        assert!(ok.is_empty(), "{:?}", ok);
        let bad = check(&format!(
            "{src} if cfg.host == \"a\" then local s: \"b\" = cfg.host end end return 0"
        ));
        assert!(is_error(&bad), "{:?}", bad);
    }

    #[test]
    fn member_path_rebuilds_through_several_levels() {
        let src = "local function f(cfg: { meta: { name: string? } }) ";
        // `string!` is not nilable, so the read passes only where the check narrowed
        let ok = check(&format!(
            "{src} if cfg.meta.name ~= nil then local s: string! = cfg.meta.name end \
                   end return 0"
        ));
        assert!(ok.is_empty(), "{:?}", ok);
        let bad = check(&format!(
            "{src} local s: string! = cfg.meta.name end return 0"
        ));
        assert!(is_error(&bad), "{:?}", bad);
    }

    #[test]
    fn member_path_walks_a_tuple_slot_into_a_record() {
        let src = "local function f(p: [{ kind: \"x\" | \"y\", n: int }]) ";
        let ok = check(&format!(
            "{src} if p[0].kind == \"x\" then \
                   local k: \"x\" = p[0].kind local n: int = p[0].n end \
                   end return 0"
        ));
        assert!(ok.is_empty(), "{:?}", ok);
        let bad = check(&format!(
            "{src} if p[0].kind == \"x\" then local k: \"y\" = p[0].kind end end return 0"
        ));
        assert!(is_error(&bad), "{:?}", bad);
    }

    #[test]
    fn a_computed_index_stops_the_walk() {
        // `u[i]` names no literal key, so nothing is read and the union stays
        let errors = check(
            r#"
local function f(u: ["true", int] | ["false", bool])
    local i = 0
    if u[i] == "true" then
        local n: int = u[1]
    end
end
return 0
"#,
        );
        assert!(is_error(&errors), "{errors:?}");
    }

    #[test]
    fn a_shared_element_is_not_narrowed_from_one_row() {
        // every row has one element type: what one row's flag checks says
        // nothing about the rows as a whole
        let errors = check(
            r#"
local function f(rows: array<{ flag: "y" | "n" }>)
    if rows[0].flag == "y" then
        local k: "y" = rows[0].flag
    end
end
return 0
"#,
        );
        assert!(is_error(&errors), "{errors:?}");
    }

    #[test]
    fn a_nil_check_on_a_local_removes_the_nil() {
        // a tuple answers as itself at runtime -- `__eq` is looked up on
        // tables and userdata only -- so `~=` with `nil` is read exactly
        let errors = check(
            r#"
local bcd: (['false', int] | ['true']) = ["false" |> as_const, 1]
if bcd ~= nil then
    local q: (['false', int] | ['true'])! = bcd
end
return 0
"#,
        );
        assert!(!is_error(&errors), "{errors:?}");
    }

    #[test]
    fn a_nil_check_joined_with_an_element_comparison_both_hold() {
        // both write one fact about the name and the block sees both
        for cond in [
            "bcd ~= nil and bcd[0] == 'false'",
            "bcd[0] == 'false' and bcd ~= nil",
        ] {
            let errors = check(&format!(
                "local bcd: (['false', int] | ['true']) = [\"false\" |> as_const, 1]\n\
                 if {cond} then\n\
                     local q: (['false', int] | ['true'])! = bcd\n\
                 end\n\
                 return 0\n"
            ));
            assert!(!is_error(&errors), "{cond}: {errors:?}");
        }
    }

    #[test]
    fn an_optional_index_comparison_narrows_away_the_nil() {
        // `x?[0]` answered with a value, so the base was there to read
        let errors = check(
            r#"
local bcd: (['false', int] | ['true']) = ["false" |> as_const, 1]
if bcd?[0] == 'false' then
    local q: (['false', int] | ['true'])! = bcd
    local e: ['false', int] = bcd
end
return 0
"#,
        );
        assert!(!is_error(&errors), "{errors:?}");
    }

    #[test]
    fn a_wide_join_narrows_through_while() {
        let errors = check(
            r#"
local bcd: (['false', int] | ['true']) = ["false" |> as_const, 1]
while bcd ~= nil and bcd[0] == 'false' do
    local q: (['false', int] | ['true'])! = bcd
    break
end
return 0
"#,
        );
        assert!(!is_error(&errors), "{errors:?}");
    }

    #[test]
    fn a_nil_comparison_with_a_function_narrows_the_nil_branch() {
        // `set_metatable` takes a table, so a function can carry no `__eq` --
        // `== nil` is read exactly and the branch sees the nil. A function is
        // non-nil by default, so the nil it may hold is written.
        let errors = check(
            r#"
local f: nil | fn(int) -> int = nil
if f == nil then
    local h: nil = f
end
return 0
"#,
        );
        assert!(!is_error(&errors), "{errors:?}");
    }

    /// A stage that declares what a builtin says about its own call, so that
    /// a test can write one without a runtime to provide it.
    struct WithRules(BuiltinRules);

    impl DukaAnalyzer for WithRules {
        type InputType = DukaChunk;
        type InputData = AnalyzerData;
        type OutputData = AnalyzerData;

        fn analyze(
            &self,
            _chunk: &DukaChunk,
            data: AnalyzerData,
        ) -> (AnalyzerData, impl Iterator<Item = DukaSpannedError>) {
            let (config, mut analysis) = data;
            analysis.builtin_rules.insert("f".into(), self.0.clone());
            ((config, analysis), std::iter::empty())
        }
    }

    /// The errors a source produces when a builtin called `f` says what it says
    /// about its own call.
    fn check_with_rules(source: &str, rules: BuiltinRules) -> Vec<DukaSpannedError> {
        let lexer = LexerWithMacro::new(
            Cursor::new(source),
            SourceName::Virtual("test".into()),
            Default::default(),
        );
        let stream = lexer.tokenize().unwrap();
        let chunk =
            Parser::parse(stream, duka_shared::config::DukaParserConfig::default()).unwrap();
        let binding = ScopeAnalyzer.chain(WithRules(rules));
        let (data, errors) = binding.analyze(&chunk, Default::default());
        let (_, errors2) = TypeChecker::default().check(&chunk, data, None);
        errors.chain(errors2.into_iter()).collect()
    }

    /// A `where` bound is an obligation the call has to meet, and it is met
    /// with the types the arguments turned out to have.
    #[test]
    fn a_where_bound_is_checked_at_the_call() {
        let rules = BuiltinRules {
            where_clauses: vec![WhereMeta::Bound {
                var: "T",
                ty: DocType::Base(Type::Int),
            }]
            .into(),
            constraints: vec![].into(),
            returns: Default::default(),
        };
        let errors = check_with_rules(
            "function f<T>(x: T): T\n    return x\nend\nlocal y = f(\"s\")\n",
            rules.clone(),
        );
        assert!(
            errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::WhereBoundViolated(..))
            )),
            "{errors:?}"
        );
        // and the bound that holds is not a failure
        let errors = check_with_rules(
            "function f<T>(x: T): T\n    return x\nend\nlocal y = f(1)\n",
            rules,
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    /// A concept is read for its truth, and a builtin names one and gives it
    /// its arguments rather than writing the expression out.
    #[test]
    fn a_where_concept_is_discharged_at_the_call() {
        static ARGS: &[DocType] = &[DocType::Base(Type::Int)];
        let rules = BuiltinRules {
            where_clauses: vec![WhereMeta::Require {
                name: "IsIterable",
                args: ARGS,
            }]
            .into(),
            constraints: vec![].into(),
            returns: Default::default(),
        };
        let errors = check_with_rules(
            "function f<T>(x: T): T\n    return x\nend\nlocal y = f(1)\n",
            rules,
        );
        assert!(
            errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(
                    DukaSemanticError::WhereConceptFailed
                        | DukaSemanticError::WhereNamedConceptFailed(..)
                )
            )),
            "{errors:?}"
        );
    }

    /// The rendered type of every type alias the source declares, which is the
    /// only way to see what a type annotation actually solved to.
    fn alias_types(source: &str) -> std::collections::HashMap<String, String> {
        let lexer = LexerWithMacro::new(
            Cursor::new(source),
            SourceName::Virtual("test".into()),
            Default::default(),
        );
        let chunk = Parser::parse(
            lexer.tokenize().unwrap(),
            duka_shared::config::DukaParserConfig::default(),
        )
        .unwrap();
        let pipeline = ScopeAnalyzer
            .chain(crate::analyzer::BasicAnalyzer)
            .chain(crate::analyzer::TypeEval);
        let (data, errors) = pipeline.analyze(&chunk, Default::default());
        let (((_, analysis), _), errors2) = TypeChecker::default().check(&chunk, data, None);

        let errors: Vec<_> = errors.chain(errors2.into_iter()).collect();
        assert!(errors.is_empty(), "{:?}", errors);
        let mut out = std::collections::HashMap::new();
        for scope in analysis.symbols.scopes() {
            for (name, syms) in scope.all_symbols() {
                if let Some(last) = syms.last() {
                    out.insert(
                        name.to_string(),
                        last.ty_display.as_deref().unwrap_or("").to_owned(),
                    );
                }
            }
        }
        out
    }

    fn types_ignoring_warnings(source: &str) -> std::collections::HashMap<String, String> {
        use duka_shared::errors::DukaErrorLevel;
        let lexer = LexerWithMacro::new(
            Cursor::new(source),
            SourceName::Virtual("test".into()),
            Default::default(),
        );
        let chunk = Parser::parse(
            lexer.tokenize().unwrap(),
            duka_shared::config::DukaParserConfig::default(),
        )
        .unwrap();
        let pipeline = ScopeAnalyzer
            .chain(crate::analyzer::BasicAnalyzer)
            .chain(crate::analyzer::TypeEval);
        let (data, errors) = pipeline.analyze(&chunk, Default::default());
        let (((_, analysis), _), errors2) = TypeChecker::default().check(&chunk, data, None);

        let errors: Vec<_> = errors
            .chain(errors2.into_iter())
            .filter(|e| e.level == DukaErrorLevel::Error)
            .collect();
        assert!(errors.is_empty(), "{:?}", errors);
        let mut out = std::collections::HashMap::new();
        for scope in analysis.symbols.scopes() {
            for (name, syms) in scope.all_symbols() {
                if let Some(last) = syms.last() {
                    out.insert(
                        name.to_string(),
                        last.ty_display.as_deref().unwrap_or("").to_owned(),
                    );
                }
            }
        }
        out
    }

    #[test]
    fn a_function_body_can_use_its_generic_parameters() {
        let errors = check("function f<T>(a: T): T\n    local b: T = a\n    return b\nend\n");
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn a_loop_expression_takes_the_type_its_break_carries() {
        let types = alias_types(
            "local a = while true do break 42 end\nlocal b = for i = 1, 3 do break 42 end\n",
        );
        assert_eq!(types.get("a").map(String::as_str), Some("int"), "{types:?}");
        assert_eq!(
            types.get("b").map(String::as_str),
            Some("int?"),
            "{types:?}"
        );
    }

    #[test]
    fn a_loop_nothing_leaves_is_nil_or_never() {
        let types =
            types_ignoring_warnings("local a = for i = 1, 3 do end\nlocal b = while true do end\n");
        assert_eq!(types.get("a").map(String::as_str), Some("nil"), "{types:?}");
        assert_eq!(
            types.get("b").map(String::as_str),
            Some("never"),
            "{types:?}"
        );
    }

    #[test]
    fn returns_of_different_lengths_line_up_by_position() {
        let types = alias_types(
            "function C<T>(a: T, ...)\n\
             \x20   if a == nil then return a end\n\
             \x20   return a, 1, 2\n\
             end\n",
        );
        assert_eq!(
            types.get("C").map(String::as_str),
            Some("function<T>(T, ...) -> (T, int, int, ...)")
        );
    }

    #[test]
    fn a_return_that_always_fills_the_same_slots_is_not_var_arg() {
        let types = alias_types("function B<T>(a: T, ...)\n    return a, 1\nend\n");
        assert_eq!(
            types.get("B").map(String::as_str),
            Some("function<T>(T, ...) -> (T, int)")
        );
    }

    #[test]
    fn a_varying_tail_needs_the_rest_parameter_to_exist() {
        let with = alias_types(
            "function D(a: any, ...)\n\
             \x20   if a == nil then return end\n\
             \x20   return a, 1, 2\n\
             end\n",
        );
        assert_eq!(
            with.get("D").map(String::as_str),
            Some("function(any, ...) -> (any, int, int, ...)")
        );
        let without = alias_types(
            "function E(a: any)\n\
             \x20   if a == nil then return end\n\
             \x20   return a, 1\n\
             end\n",
        );
        assert_eq!(
            without.get("E").map(String::as_str),
            Some("function(any) -> (any, int)")
        );
    }

    #[test]
    fn two_returns_of_one_value_do_not_become_two() {
        let types = alias_types(
            "function F(a: any)\n\
             \x20   if a == nil then return 1 end\n\
             \x20   return 2\n\
             end\n",
        );
        assert_eq!(
            types.get("F").map(String::as_str),
            Some("function(any) -> int")
        );
    }

    #[test]
    fn a_return_protocol_says_what_the_slots_are() {
        let types = alias_types(
            "@returns(result) function f(a: int)\n\
             \x20   return 1, a\n\
             end\n\
             @returns(exit) function g()\n\
             \x20   return\n\
             end\n\
             function h() return 1 end\n",
        );
        assert_eq!(
            types.get("f").map(String::as_str),
            Some("function(int) -> (bool, ...)"),
            "the first slot says whether it succeeded and the rest are its own values"
        );
        assert_eq!(
            types.get("g").map(String::as_str),
            Some("function()"),
            "nothing comes back, so there is no question of what it returned"
        );
        assert_eq!(
            types.get("h").map(String::as_str),
            Some("function() -> int"),
            "a declaration that said nothing keeps what it inferred"
        );
    }

    #[test]
    fn written_returns_win_over_the_return_protocol() {
        let types = alias_types(
            "@returns(result) function f(a: int): (int, string)\n\
             \x20   return 1, \"s\"\n\
             end\n",
        );
        assert_eq!(
            types.get("f").map(String::as_str),
            Some("function(int) -> (int, string)"),
            "what is written out says what the slots are"
        );
    }

    #[test]
    fn a_keywordish_declaration_carries_that_on_the_symbol() {
        let lexer = LexerWithMacro::new(
            Cursor::new("@keywordish function f() end\n"),
            SourceName::Virtual("test".into()),
            Default::default(),
        );
        let chunk = Parser::parse(
            lexer.tokenize().unwrap(),
            duka_shared::config::DukaParserConfig::default(),
        )
        .unwrap();
        let ((_, analysis), _) = ScopeAnalyzer.analyze(&chunk, Default::default());
        let declared = analysis.symbols.lookup_named("f").expect("f is declared");
        assert!(declared.attributes.has_keywordish());
        let plain = alias_types("function g() end\n");
        assert_eq!(plain.get("g").map(String::as_str), Some("function()"));
    }

    #[test]
    fn a_declaration_is_read_off_the_signature_it_wrote() {
        let types = alias_types(
            "@declare function strlen(s: string): int\n\
             @declare @const ENDIAN: string\n\
             @declare global host_flag: bool\n",
        );
        assert_eq!(
            types.get("strlen").map(String::as_str),
            Some("function(string) -> int"),
            "there is no body to infer from, so the annotation is the whole of it"
        );
        assert_eq!(types.get("ENDIAN").map(String::as_str), Some("string"));
        assert_eq!(types.get("host_flag").map(String::as_str), Some("bool"));
    }

    #[test]
    fn a_declaration_with_no_annotation_says_nothing_rather_than_saying_nil() {
        let types = alias_types("@declare global whatever\n@declare function f()\n");
        assert_eq!(
            types.get("whatever").map(String::as_str),
            Some("any"),
            "a value that was never written is not a nil"
        );
        assert_eq!(
            types.get("f").map(String::as_str),
            Some("function()"),
            "and a return that was never annotated is no return at all"
        );
    }

    #[test]
    fn a_declaration_still_reads_the_other_attributes_written_with_it() {
        let types = alias_types("@declare @returns(result) function f(a: int)\n");
        assert_eq!(
            types.get("f").map(String::as_str),
            Some("function(int) -> (bool, ...)")
        );
    }

    #[test]
    fn a_declaration_with_something_to_build_is_refused() {
        let built = |kind| {
            check(kind).into_iter().any(|e| {
                matches!(
                    e.kind,
                    DukaErrorKind::Semantic(DukaSemanticError::DeclaredIsNotBuilt(..))
                )
            })
        };
        assert!(built("@declare function f() = 1\n"));
        assert!(built("@declare local x: int = 1\n"));
        assert!(
            !built("@declare function f(): int\n"),
            "a declaration has nothing to build, which is the whole of it"
        );
    }

    #[test]
    fn a_recursive_tail_is_the_same_recursive_type_however_often_it_is_read() {
        let types = alias_types(
            "type function LList(T) = [T, LList(T)?]\n\
             type A1 = LList(int)[1]\n\
             type A2 = LList(int)[1][1]\n\
             type A3 = LList(int)[1][1][1]\n",
        );
        let tail = types.get("A1").expect("A1");
        assert_eq!(tail, "(recursive) [int, LList?]?");
        assert_eq!(types.get("A2").map(String::as_str), Some(tail.as_str()));
        assert_eq!(types.get("A3").map(String::as_str), Some(tail.as_str()));
    }

    #[test]
    fn reading_a_recursive_tail_does_not_leak_the_recursion_placeholder() {
        let types =
            alias_types("type function LList(T) = [T, LList(T)?]\ntype A2 = LList(int)[1][1]\n");
        let tail = types.get("A2").expect("A2");
        assert!(tail.starts_with("(recursive) "), "{tail}");
        assert!(!tail.contains("$__rec_"), "{tail}");
    }

    #[test]
    fn each_instantiation_of_a_recursive_type_function_keeps_its_own_tail() {
        let types = alias_types(
            "type function LList(T) = [T, LList(T)?]\n\
             type A = LList(int)[1]\n\
             type B = LList(string)[1]\n",
        );
        assert_eq!(
            types.get("A").map(String::as_str),
            Some("(recursive) [int, LList?]?")
        );
        assert_eq!(
            types.get("B").map(String::as_str),
            Some("(recursive) [string, LList?]?")
        );
    }

    #[test]
    fn a_record_reads_as_a_table_in_type_context() {
        let types = alias_types(
            "type D1 = { a: [int, string] }[\"a\"][1]\ntype D2 = { a: [int, string] }.a[1]\n",
        );
        assert_eq!(types.get("D1").map(String::as_str), Some("string"));
        assert_eq!(types.get("D2").map(String::as_str), Some("string"));
    }

    #[test]
    fn a_rest_pack_spreads_into_the_tuple() {
        let types = alias_types(
            "type function FFFF(...ts) = [int, ...ts]\n\
             type TEST = FFFF(int, false)\n\
             type TEST2 = FFFF(int, false, string)\n",
        );
        assert_eq!(
            types.get("TEST").map(String::as_str),
            Some("[int, int, false]")
        );
        assert_eq!(
            types.get("TEST2").map(String::as_str),
            Some("[int, int, false, string]")
        );
    }

    fn parse_err(source: &str) -> bool {
        let lexer = LexerWithMacro::new(
            Cursor::new(source),
            SourceName::Virtual("test".into()),
            Default::default(),
        );
        Parser::parse(
            lexer.tokenize().unwrap(),
            duka_shared::config::DukaParserConfig::default(),
        )
        .is_err()
    }

    use duka_shared::errors::{DukaErrorKind, DukaSemanticError, DukaSpannedError};

    #[test]
    fn accepts_int_for_num() {
        let errors = check("local n: num = 1");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn accepts_int_for_float() {
        let errors = check("local n: float = 1");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn rejects_float_for_int() {
        let errors = check("local n: int = 1.5");
        assert!(is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn accepts_float_for_num() {
        let errors = check("local n: num = 1.5");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn rejects_string_for_int() {
        let errors = check("local n: int = \"hi\"");
        assert!(is_error(&errors), "expected a type error, got {:?}", errors);
    }

    #[test]
    fn allows_any_to_silent_unknown() {
        let errors = check("local n: int = some_unknown_call()");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn rejects_wrong_return_type() {
        let errors = check("function f(): int return \"no\" end");
        assert!(
            is_error(&errors),
            "expected return type error, got {:?}",
            errors
        );
    }

    #[test]
    fn accepts_correct_return_type() {
        let errors = check("function f(): int return 42 end");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn rejects_float_literal_bitand() {
        let errors = check("local x = 5.5 & 1");
        assert!(
            is_error(&errors),
            "expected float bitand error, got {:?}",
            errors
        );
    }

    #[test]
    fn allows_float_operand_unknown_meta() {
        let errors = check("local x = a & 1.5");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn accepts_int_bitand() {
        let errors = check("local n: int = 5 & 3");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn propagates_param_type_to_body() {
        let errors = check("function f(a: int) a = \"hi\" end");
        assert!(is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn propagates_local_type_to_reassign() {
        let errors = check("local n: num = 1 n = \"hi\"");
        assert!(
            is_error(&errors),
            "expected assignment type error {:?}",
            errors
        );
    }

    #[test]
    fn infers_local_type_from_literal() {
        let errors = check("local n = 1 n = \"hi\"");
        assert!(is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn accepts_correct_reassign() {
        let errors = check("local n: num = 1 n = 2.5");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn infers_constant_type() {
        let errors = check("@const local N = 3");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn accepts_union_member() {
        let errors = check("local x: int | nil = 5");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn rejects_union_non_member() {
        let errors = check("local x: int | nil = \"hi\"");
        assert!(is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn accepts_union_subtype_member() {
        let errors = check("local x: float | nil = 1");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn rejects_empty_type_annotation() {
        assert!(
            parse_err("local a: = 1"),
            "`local a: = 1` must fail to parse"
        );
    }

    #[test]
    fn rejects_trailing_union_member() {
        assert!(
            parse_err("local a: int | = 1"),
            "`int | = 1` must fail to parse"
        );
    }

    #[test]
    fn accepts_fn_signature_annotation() {
        let errors = check("local cb: fn(int, string) -> bool = function(a, b) return true end");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn accepts_fn_vararg_annotation() {
        let errors = check("local cb: fn(int, ...) -> int = function(a, ...) return 1 end");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn accepts_fn_empty_signature() {
        let errors = check("local cb: fn() = function() end");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn rejects_fn_missing_param_type() {
        assert!(parse_err("local cb: fn(int,) -> int = 1"));
    }

    #[test]
    fn rejects_fn_bad_param_syntax() {
        assert!(parse_err("local x: fn(int -> int) = 5"));
    }

    #[test]
    fn accepts_fn_multi_return() {
        let errors =
            check("local cb: fn(int) -> (int, string) = function(a: int) return a, \"x\" end");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn accepts_fn_vararg_return_tuple() {
        let errors =
            check("local cb: fn(int, ...) -> (int, ...) = function(a: int, ...) return 1, ... end");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn expands_multi_return_as_call_args() {
        let errors =
            check("function pair() return 1, \"s\" end function take(a, b, c) end take(0, pair())");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn rejects_too_few_call_args() {
        let errors = check("function f(a, b) end f(1)");
        assert!(is_error(&errors), "expected arity error {:?}", errors);
    }

    #[test]
    fn deep_member_assign_refines_reads() {
        let errors = check("local a = {b = {c = {}}} a.b.c.d = 1 local s: string = a.b.c.d");
        assert!(is_error(&errors), "expected type error {:?}", errors);
    }

    #[test]
    fn tuple_literal_index_types() {
        let errors = check("local t = {1, \"s\"} local n: int = t[1]");
        assert!(is_error(&errors), "expected type error {:?}", errors);
    }

    #[test]
    fn accepts_tuple_annotation_with_rest_tail() {
        let errors =
            check("local a: [int, string, ...] = [1, \"s\", true] local b: [int, ...] = [2]");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn rest_tuple_rejects_mismatched_prefix() {
        let errors = check("local a: [int, string, ...] = [1, 2]");
        assert!(is_error(&errors), "expected member error {:?}", errors);
    }

    #[test]
    fn fixed_tuple_annotation_rejects_rest_array() {
        let errors = check("local a: [int, int] = [1, 2, ...]");
        assert!(is_error(&errors), "expected rest mismatch {:?}", errors);
    }

    #[test]
    fn index_then_field_keeps_type() {
        let errors = check("local t = {{x = 1}} local s: string = t[0].x");
        assert!(is_error(&errors), "expected type error {:?}", errors);
    }

    #[test]
    fn record_literal_key_index_keeps_type() {
        let errors = check("local M = {} M.n = 1 local s: string = M[\"n\"]");
        assert!(is_error(&errors), "expected type error {:?}", errors);
    }

    #[test]
    fn object_member_assign_must_match() {
        let errors = check("object A\n  n: int\nend\nlocal a = A.new()\na.n = \"no\"");
        assert!(is_error(&errors), "expected type error {:?}", errors);
    }

    #[test]
    fn object_member_assign_accepts_declared() {
        let errors = check("object A\n  n: int\nend\nlocal a = A.new()\na.n = 1");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn record_field_reassign_must_match() {
        let errors = check("local M = {} M.n = 1 M.n = \"no\"");
        assert!(is_error(&errors), "expected type error {:?}", errors);
    }

    #[test]
    fn nil_init_keeps_annotated_type() {
        let errors = check("local v: int = nil v = \"no\"");
        assert!(is_error(&errors), "expected type error {:?}", errors);
    }

    #[test]
    fn rejects_extra_call_args() {
        // an argument with no parameter to land in used to be dropped at
        // runtime, which reads as a silent no-op at the call site
        let errors = check("function f(a) end f(1, 2, 3)");
        assert!(is_error(&errors), "expected arity error {:?}", errors);
    }

    #[test]
    fn accepts_vararg_param_call_args() {
        let errors = check("function f(a, ...) end f(1, 2, 3)");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn rejects_missing_fixed_args_before_vararg() {
        let errors = check("function f(a, b, ...) end f(1)");
        assert!(is_error(&errors), "expected arity error {:?}", errors);
    }

    #[test]
    fn skips_arity_for_open_vararg_call() {
        let errors = check("function g(...): ... return ... end function f(a, b) end f(g())");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn expands_multi_return_in_table_and_array() {
        let errors =
            check("function pair() return 1, \"s\" end local a = {pair()} local b = {pair(), 3}");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn calls_result_of_call() {
        let errors = check(
            "function inner(): int return 1 end function outer(): fn() -> int return inner end local n: int = (outer())()",
        );
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn nilable_annotation_keeps_signature() {
        let errors = check("local x: fn(int) = function(a) end return x()");
        assert!(is_error(&errors), "expected arity error {:?}", errors);
    }

    #[test]
    fn rejects_wrong_type_from_collected_multi_return() {
        let errors = check(
            "function pair() return 1, \"s\" end function g() return pair() end local a, b: fn() = g()",
        );
        assert!(is_error(&errors), "expected type error {:?}", errors);
    }

    #[test]
    fn accepts_fn_bare_vararg_return() {
        let errors = check("local cb: fn(int) -> ... = function(a) return ... end");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn rejects_fn_bad_multi_return_syntax() {
        assert!(parse_err("local cb: fn() -> (int,) = 1"));
    }

    #[test]
    fn rejects_fn_vararg_return_mid_list() {
        assert!(parse_err("local cb: fn() -> (int, ..., string) = 1"));
    }

    fn check_with(source: &str, nonnilable: bool) -> Vec<DukaSpannedError> {
        let lexer = LexerWithMacro::new(
            Cursor::new(source),
            SourceName::Virtual("test".into()),
            Default::default(),
        );
        let stream = lexer.tokenize().unwrap();
        let chunk = Parser::parse(
            stream,
            duka_shared::config::DukaParserConfig {
                default_nonnilable: nonnilable,
                ..Default::default()
            },
        )
        .unwrap();
        let (data, errors) = ScopeAnalyzer.analyze(
            &chunk,
            duka_shared::config::DukaAnalyzerConfig {
                strict: duka_shared::config::StrictConfig {
                    nonnilable,
                    ..duka_shared::config::StrictConfig::off()
                },
                ..Default::default()
            },
        );
        let (_, errors2) = TypeChecker::default().check(&chunk, data, None);
        dbg!(errors.chain(errors2.into_iter()).collect())
    }

    #[test]
    fn bang_strips_nil_from_atom() {
        let errors = check_with("local a: int! = nil", false);
        assert!(is_error(&errors), "{:?}", errors);
        let errors = check_with("local a: int! = 5", false);
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn union_bang_keeps_other_nil() {
        let errors = check_with("local a: int | string! = nil", false);
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn paren_group_bang_strips_whole_union() {
        let errors = check_with("local a: (int | string)! = nil", false);
        assert!(is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn question_suffix_adds_nil() {
        let errors = check_with("local a: int? = nil", false);
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn default_nonnilable_rejects_nil() {
        let errors = check_with("local a: int = nil", true);
        assert!(is_error(&errors), "{:?}", errors);
        let errors = check_with("local a: int = 5", true);
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn default_nonnilable_accepts_question() {
        let errors = check_with("local a: int? = nil", true);
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn default_nonnilable_accepts_union_nil() {
        let errors = check_with("local a: int | nil = nil", true);
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn default_nonnilable_union_without_nil_rejects() {
        let errors = check_with("local a: int | string = nil", true);
        assert!(is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn an_inferred_local_takes_nil_when_not_strict() {
        let src = r#"
local x = 1
x = nil
return x
"#;
        let errors = check_with(src, false);
        assert!(!is_error(&errors), "{:?}", errors);
        let errors = check_with(src, true);
        assert!(is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn a_relaxed_local_reads_the_value_it_started_with() {
        let errors = check_with(
            r#"
local function takes_int(v: int!): int
    return v
end
local x = 1
return takes_int(x)
"#,
            false,
        );
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn a_parameter_annotation_follows_the_config() {
        let src = r#"
local function takes_int(v: int!): int
    return v
end
local function f(v: int): int
    return takes_int(v)
end
return 0
"#;
        let errors = check_with(src, false);
        assert!(is_error(&errors), "{:?}", errors);
        let errors = check_with(src, true);
        assert!(!is_error(&errors), "{:?}", errors);
    }

    /// The names the checker said had no type written for them, in order.
    fn implicit_any_names(errors: &[DukaSpannedError]) -> Vec<String> {
        errors
            .iter()
            .filter_map(|e| match &e.kind {
                DukaErrorKind::Semantic(DukaSemanticError::ImplicitAnyParam(n)) => {
                    Some("param:".to_owned() + n)
                }
                DukaErrorKind::Semantic(DukaSemanticError::ImplicitAnyValue(n)) => {
                    Some("value:".to_owned() + n)
                }
                _ => None,
            })
            .collect()
    }

    fn is_mismatch(errors: &[DukaSpannedError]) -> bool {
        errors.iter().any(|e| {
            matches!(
                e.kind,
                DukaErrorKind::Semantic(
                    DukaSemanticError::TypeMismatchEqual(..)
                        | DukaSemanticError::TypeMismatchAssign(..)
                        | DukaSemanticError::TypeMismatchArg(..)
                        | DukaSemanticError::TypeMismatchReturn(..)
                )
            )
        })
    }

    #[test]
    fn the_default_checker_is_strict() {
        // no config passed: strict is what the language reads as now
        let errors = check("local x = 1\nx = nil\nreturn x");
        assert!(is_mismatch(&errors), "{:?}", errors);
        let errors = check("local function f(a: int) return a end\nreturn f(1)");
        assert!(!is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn an_unannotated_parameter_is_not_a_quiet_any() {
        let errors = check("local function f(x) return x end\nreturn 0");
        assert_eq!(implicit_any_names(&errors), ["param:x"], "{:?}", errors);
    }

    #[test]
    fn a_local_with_no_value_and_no_annotation_is_not_any() {
        let errors = check("local x\nreturn 0");
        assert_eq!(implicit_any_names(&errors), ["value:x"], "{:?}", errors);
    }

    #[test]
    fn a_destructured_name_with_nothing_to_read_is_not_any() {
        let errors = check("local { missing } = { x = 1 }\nreturn 0");
        assert_eq!(
            implicit_any_names(&errors),
            ["value:missing"],
            "{:?}",
            errors
        );
    }

    #[test]
    fn an_unknown_parameter_gives_nothing_back() {
        // `unknown` is the top: it takes every value but hands none back, so a
        // use that needs an `int` says so instead of passing silently
        let errors =
            check("local function g(n: int) return n end\nlocal function f(x: unknown) g(x) end");
        assert!(is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn an_unknown_local_does_not_become_an_int_without_a_narrowing() {
        let errors = check("local x: unknown\nlocal n: int = x\nreturn n");
        assert!(is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn an_implicit_any_is_reported_once() {
        // the declaration already said the name has no type; complaining
        // about the `unknown` at every use would say the same thing again
        let errors = check("local x\nlocal n: int = x\nreturn n");
        assert_eq!(
            errors
                .iter()
                .filter(|e| matches!(
                    e.kind,
                    DukaErrorKind::Semantic(DukaSemanticError::ImplicitAnyValue(_))
                ))
                .count(),
            1,
            "{:?}",
            errors
        );
        assert!(!is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn any_still_goes_both_ways() {
        // `any` is the escape hatch, not `unknown`: a written `any` flows into
        // anything and anything flows into it
        let errors = check("local x: any = 1\nlocal n: int = x\nx = \"s\"\nreturn n");
        assert!(!is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn a_declaration_without_a_value_must_allow_nil() {
        // it starts as nil: `int` does not take one, and says so at the
        // declaration rather than at the first read
        let errors = check("local x: int\nreturn 0");
        assert!(
            errors.iter().any(|e| matches!(
                &e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::DeclaredWithoutValue(n, ty))
                    if &**n == "x" && ty == "int"
            )),
            "{:?}",
            errors
        );

        // a nilable annotation is exactly the shape a value-less declaration has
        let errors = check("local x: int?\nreturn 0");
        assert!(
            !errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::DeclaredWithoutValue(..))
            )),
            "{:?}",
            errors
        );
        let errors = check("local x: int | nil\nreturn 0");
        assert!(
            !errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::DeclaredWithoutValue(..))
            )),
            "{:?}",
            errors
        );
    }

    #[test]
    fn a_nilable_declaration_may_start_nil_and_narrow_after_a_write() {
        let errors = check("local x: int?\nlocal n: int = x\nreturn n");
        assert!(
            is_mismatch(&errors),
            "it is still nil until written: {:?}",
            errors
        );
        let errors = check("local x: int?\nx = 1\nlocal n: int = x\nreturn n");
        assert!(!is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn a_closure_read_of_a_nilable_name_is_fine() {
        let errors = check("local x: int?\nlocal function g() return x end\nx = 1\nreturn g()");
        assert!(
            !errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(
                    DukaSemanticError::DeclaredWithoutValue(..)
                        | DukaSemanticError::TypeMismatchEqual(..)
                )
            )),
            "{:?}",
            errors
        );
    }

    #[test]
    fn an_assignment_inside_a_branch_does_not_leak_its_narrowing_outside() {
        // the branch may not run, so after the `if` the name is still whatever
        // it was: a nilable declaration that only some paths fill in
        let errors = check("local a: int?\nif true then a = 1 end\nlocal n: int = a\nreturn n");
        assert!(is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn an_assignment_in_the_same_block_narrows() {
        let errors = check("local a: int?\na = 1\nlocal n: int = a\nreturn n");
        assert!(!is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn an_if_whose_branches_all_write_narrows_after_it() {
        let errors =
            check("local a: int?\nif true then a = 1 else a = 2 end\nlocal n: int = a\nreturn n");
        assert!(!is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn an_elseif_chain_narrows_when_every_branch_writes() {
        let errors = check(
            "local a: int?\n\
             if true then a = 1 elseif false then a = 2 else a = 3 end\n\
             local n: int = a\nreturn n",
        );
        assert!(!is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn a_branch_that_writes_nil_keeps_the_nil_in_the_join() {
        let errors =
            check("local a: int?\nif true then a = 1 else a = nil end\nlocal n: int = a\nreturn n");
        assert!(is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn a_member_a_closed_record_does_not_have_gives_nothing_back() {
        let errors = check("local p = { x = 1 }\nlocal s: string = p.missing\nreturn s");
        assert!(is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn a_member_written_before_it_is_read_is_there() {
        let errors = check("local p = { x = 1 }\np.y = 2\nlocal n: int = p.y\nreturn n");
        assert!(!is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn a_match_whose_branches_all_write_narrows_after_it() {
        let errors = check(
            "local a: int?\n\
             match 1 then\n\
             \x20   1 -> do a = 1 end;\n\
             \x20   else a = 2\n\
             \x20   end\n\
             local n: int = a\nreturn n",
        );
        assert!(!is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn a_match_without_an_else_does_not_promise_the_write_happened() {
        let errors = check(
            "local a: int?\n\
             match 1 then\n\
             \x20   1 -> do a = 1 end\n\
             \x20   end\n\
             local n: int = a\nreturn n",
        );
        assert!(is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn an_assignment_says_it_is_an_assignment() {
        let errors = check("local x = 1\nx = \"s\"\nreturn x");
        assert!(
            errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::TypeMismatchAssign(..))
            )),
            "{:?}",
            errors
        );
        assert!(
            !errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::TypeMismatchEqual(..))
            )),
            "an assignment is not an initializer: {:?}",
            errors
        );
    }

    #[test]
    fn a_call_with_the_wrong_count_says_so() {
        let errors = check("local function f(a: int) return a end\nreturn f(1, 2)");
        assert!(
            errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::ArgumentCountMismatch(..))
            )),
            "{:?}",
            errors
        );
    }

    #[test]
    fn a_missing_result_slot_is_a_nil_not_a_missing_declaration() {
        // `= f()` wrote a value; the second name just did not get one. That is
        // a slot that starts nil, not a declaration with nothing at all
        let errors = check(
            "local function f(): int return 1 end\nlocal a, b = f()\nlocal s: string = b\nreturn s",
        );
        assert!(
            !errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::ImplicitAnyValue(_))
            )),
            "{:?}",
            errors
        );
    }

    #[test]
    fn a_callback_reads_its_parameter_from_the_callee() {
        let errors = check(
            "function apply(f: fn(int) -> int): int return f(1) end\n\
             local n = apply(function(x) return x + 1 end)\n\
             return n",
        );
        assert!(
            !errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::ImplicitAnyParam(_))
            )),
            "{:?}",
            errors
        );
        assert!(!is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn a_lambda_reads_its_parameter_from_the_declaration_it_is_given_to() {
        let errors = check("local cb: fn(int) -> int = function(x) return x + 1 end");
        assert!(
            !errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::ImplicitAnyParam(_))
            )),
            "{:?}",
            errors
        );
        assert!(!is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn typeof_narrows_an_unknown_parameter() {
        // the test is the only thing that names what an `unknown` is: once it
        // holds, the value is read as the kind it was tested for
        let errors = check(
            "local function f(x)\n\
             \x20   if typeof(x) == \"int\" then\n\
             \x20       local n: int = x\n\
             \x20       return n\n\
             \x20   end\n\
             \x20   return 0\n\
             end",
        );
        assert!(!is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn typeof_narrows_unknown_only_where_the_test_holds() {
        let errors = check(
            "local function f(x: unknown)\n\
             \x20   if typeof(x) == \"int\" then\n\
             \x20       return 0\n\
             \x20   end\n\
             \x20   local n: int = x\n\
             \x20   return n\n\
             end",
        );
        assert!(is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn an_unknown_operand_hands_back_unknown() {
        let errors = check("local function f(x: unknown) return x + 1 end\nlocal s: string = f(1)");
        assert!(is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn a_member_of_an_unknown_is_unknown() {
        let errors =
            check("local function f(x: unknown)\n    local y: string = x.field\n    return y\nend");
        assert!(is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn a_call_through_an_unknown_is_unknown() {
        let errors =
            check("local function f(g: unknown)\n    local n: int = g()\n    return n\nend");
        assert!(is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn a_signature_may_take_more_than_it_is_asked_to() {
        // strictFunctionTypes: parameters are read the way a call runs in, so a
        // function that takes everything the wanted one is given fits
        let src = "local cb: fn(int) -> int = function(x: int | string) return 1 end";
        let errors = check(src);
        assert!(!is_mismatch(&errors), "{:?}", errors);
        // the relaxed mode reads the pair the other way and rejects it
        let errors = check_with(src, false);
        assert!(is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn a_signature_cannot_take_less_than_it_is_asked_to() {
        // a call may hand the wanted function a string, and this one only
        // takes an `int`, so standing in its place would break that call
        let src = "local cb: fn(int | string) -> int = function(x: int) return 1 end";
        let errors = check(src);
        assert!(is_mismatch(&errors), "{:?}", errors);
        let errors = check_with(src, false);
        assert!(!is_mismatch(&errors), "{:?}", errors);
    }

    #[test]
    fn default_params_allow_omitting_trailing_args() {
        let errors = check(
            "local function f(a: int, b: int = 2, c: int = 3)\nreturn a + b + c\nend\nlocal x = f(1)\nlocal y = f(1, 10)\nlocal z = f(1, 10, 100)\n",
        );
        assert!(
            !errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::ArgumentCountMismatch(..))
            )),
            "{errors:?}"
        );
    }

    #[test]
    fn object_base_resolves() {
        let errors = check("object A\nend\nobject B extends A\nend");
        assert!(
            !errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(
                    DukaSemanticError::UnknownBase(..) | DukaSemanticError::CircularExtends(..)
                )
            )),
            "{:?}",
            errors
        );
    }

    #[test]
    fn generic_param_is_not_any() {
        let ok = check("function id<T>(x: T): T return x end local a: int = id(1)");
        assert!(!is_error(&ok), "{:?}", ok);
        let bad = check("function id<T>(x: T): T return x end local a: string = id(1)");
        assert!(is_error(&bad), "T must not degrade to any: {:?}", bad);
    }

    #[test]
    fn const_type_param_restores_the_literal() {
        let src = "function g<const C>(x: C!) return x end";
        let ok = check(&format!("{src} local b: 1 = g(1)"));
        assert!(!is_error(&ok), "{:?}", ok);
        let bad = check(&format!("{src} local b: 1 = g(2)"));
        let mismatch = bad
            .iter()
            .find_map(|e| match &e.kind {
                DukaErrorKind::Semantic(DukaSemanticError::TypeMismatchEqual(ann, actual)) => {
                    Some((ann.clone(), actual.clone()))
                }
                _ => None,
            })
            .expect("g(2) against an annotation of 1 is a mismatch");
        assert_eq!(mismatch, ("1".to_owned(), "2!".to_owned()));
    }

    #[test]
    fn const_type_param_sees_through_a_nilable_annotation() {
        // `x: C?` arrives as `C?`, so the return is `1?`, not the widened `int?`
        let bad = check("function g<const C>(x: C?) return x end local b: 1 = g(1)");
        let mismatch = bad
            .iter()
            .find_map(|e| match &e.kind {
                DukaErrorKind::Semantic(DukaSemanticError::TypeMismatchEqual(ann, actual)) => {
                    Some((ann.clone(), actual.clone()))
                }
                _ => None,
            })
            .expect("x: C? returns 1?, which a bare 1 does not accept");
        assert_eq!(mismatch, ("1".to_owned(), "1?".to_owned()));
    }

    #[test]
    fn var_arg_collect_binds_the_pack_to_the_call_tail() {
        let src = "function b<...Ts: [int, string]>(...: Ts) return 1 end";
        let ok = check(&format!("{src} local x = b(1, \"s\")"));
        assert!(!is_error(&ok), "{:?}", ok);
        let bad = check(&format!("{src} local x = b(1, 2)"));
        assert!(
            is_error(&bad),
            "the tail is collected, so the bound holds: {:?}",
            bad
        );
        // a multi-return call in the final position expands
        let ok = check(
            "function a() return 1, \"s\" end \
             function b<...Ts: [int, string]>(...: Ts) return 1 end \
             local x = b(a())",
        );
        assert!(!is_error(&ok), "{:?}", ok);
    }

    #[test]
    fn var_arg_collect_target_must_be_a_declared_pack() {
        let bad = check("function d(...: int) return 1 end");
        assert!(
            bad.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::UnknownType(_))
            )),
            "`...: int` names no pack variable: {:?}",
            bad
        );
    }

    #[test]
    fn var_arg_pack_bound_can_be_written_as_where() {
        let src = "function b<...Ts>(...: Ts) where Ts: [int, string] return 1 end";
        let ok = check(&format!("{src} local x = b(1, \"s\")"));
        assert!(!is_error(&ok), "{:?}", ok);
        let bad = check(&format!("{src} local x = b(1, 2)"));
        assert!(is_error(&bad), "{:?}", bad);
    }

    #[test]
    fn return_pack_reads_the_solved_tail() {
        let src = "function pipe<...Rs>(f: fn() -> ...Rs): ...Rs return f() end \
                   function source(): (int, string) return 1, \"s\" end ";
        let ok = check(&format!(
            "{src} local a, b = pipe(source) \
                                 local x: int = a local y: string = b"
        ));
        assert!(ok.is_empty(), "{:?}", ok);
        let bad = check(&format!(
            "{src} local a, b = pipe(source) local x: string = a"
        ));
        assert!(
            is_error(&bad),
            "the pack solves to [int, string]: {:?}",
            bad
        );
    }

    #[test]
    fn return_pack_keeps_declared_slots_in_front_of_the_tail() {
        let src = "function wrap<...Rs>(f: fn() -> ...Rs): (bool, ...Rs) \
                   return true, f() end \
                   function src(): (int, string) return 1, \"s\" end ";
        let ok = check(&format!(
            "{src} local ok, v1, v2 = wrap(src) \
                                 local c: int = v1 local d: string = v2"
        ));
        assert!(ok.is_empty(), "{:?}", ok);
        let bad = check(&format!(
            "{src} local ok, v1, v2 = wrap(src) local x: string = v1"
        ));
        assert!(
            is_error(&bad),
            "the slot before the pack stays int: {:?}",
            bad
        );
    }

    #[test]
    fn written_returns_win_over_the_result_protocol() {
        let src = "@returns(result) function f(): (bool, int) return true, 1 end";
        let ok = check(&format!("{src} local n, m = f() local x: int = m"));
        assert!(ok.is_empty(), "{:?}", ok);
        // `m` would be any if the protocol had forced the tail open
        let bad = check(&format!("{src} local n, m = f() local x: string = m"));
        assert!(is_error(&bad), "{:?}", bad);
    }

    #[test]
    fn return_pack_target_must_be_a_declared_pack() {
        let bad = check("function g(): ...Rs return 1 end");
        assert!(
            bad.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::UnknownType(_))
            )),
            "`...Rs` names no pack variable: {:?}",
            bad
        );
    }

    #[test]
    fn return_pack_binds_through_a_bound_position() {
        let src = "function call2<T: fn() -> ...Rs, ...Rs>(f: T): ...Rs return f() end \
                   function src2(): (int, string) return 1, \"s\" end ";
        let ok = check(&format!(
            "{src} local a, b = call2(src2) \
                                 local x: int = a local y: string = b"
        ));
        assert!(ok.is_empty(), "{:?}", ok);
        let bad = check(&format!(
            "{src} local a, b = call2(src2) local x: string = a"
        ));
        assert!(is_error(&bad), "the bound carries the pack: {:?}", bad);
    }

    #[test]
    fn return_pack_bound_can_be_written_as_where() {
        let src = "function call3<T: fn() -> ...Rs, ...Rs>(f: T): ...Rs \
                   where Rs: [int, string] return f() end \
                   function good(): (int, string) return 1, \"s\" end \
                   function off(): (int, int) return 1, 2 end ";
        let ok = check(&format!("{src} local a, b = call3(good)"));
        assert!(ok.is_empty(), "{:?}", ok);
        let bad = check(&format!("{src} local a, b = call3(off)"));
        assert!(
            is_error(&bad),
            "the where tightens the solved pack: {:?}",
            bad
        );
    }

    #[test]
    fn generic_return_annotation_is_substituted() {
        let errors = check("function id<T>(x: T): T return x end local a: string = id(1)");
        assert!(is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn generic_bound_is_enforced_after_inference() {
        let errors = check("function bnd<T: int>(x: T): T return x end local a = bnd(\"s\")");
        assert!(is_error(&errors), "expected bound error {:?}", errors);
    }

    #[test]
    fn a_bound_violation_is_reported_once() {
        let errors = check("function bnd<T: int>(x: T): T return x end local a = bnd(\"s\")");
        let count = errors
            .iter()
            .filter(|e| {
                matches!(
                    e.kind,
                    DukaErrorKind::Semantic(DukaSemanticError::TypeParamBoundViolated(..))
                )
            })
            .count();
        assert_eq!(count, 1, "{:?}", errors);
    }

    #[test]
    fn a_generic_method_solves_from_its_arguments() {
        let src = "object Box\n    function :id<U>(x: U): U\n        return x\n    end\nend\nlocal b = Box.new()\n";
        let ok = check(&format!("{src}local n: int = b:id(1)"));
        assert!(ok.is_empty(), "{:?}", ok);
        let bad = check(&format!("{src}local s: string = b:id(1)"));
        assert!(is_error(&bad), "{:?}", bad);
    }

    #[test]
    fn a_colon_method_takes_explicit_type_arguments() {
        let src = "object Box\n    function :id<U>(x: U): U\n        return x\n    end\nend\nlocal b = Box.new()\n";
        let ok = check(&format!("{src}local n: string = b:id.<string>(\"x\")"));
        assert!(ok.is_empty(), "{:?}", ok);
        let bad = check(&format!("{src}local n = b:id.<string>(1)"));
        assert!(is_error(&bad), "{:?}", bad);
        let arity = check(&format!("{src}local n = b:id.<string, int>(\"x\")"));
        assert!(
            arity.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::TypeArgArityMismatch(..))
            )),
            "{arity:?}"
        );
    }

    #[test]
    fn a_generic_method_enforces_its_bound() {
        let src = "object Box\n    function :bnd<U: int>(x: U): U\n        return x\n    end\nend\nlocal b = Box.new()\n";
        let bad = check(&format!("{src}local n = b:bnd(\"s\")"));
        assert!(is_error(&bad), "{:?}", bad);
    }

    #[test]
    fn a_bound_violation_names_the_type_argument() {
        let errors = check("function bnd<T: int>(x: T): T return x end local a = bnd(\"s\")");
        let message = errors
            .iter()
            .find_map(|e| match &e.kind {
                DukaErrorKind::Semantic(DukaSemanticError::TypeParamBoundViolated(
                    name,
                    bound,
                    candidate,
                )) => Some(format!("{name} {bound} {candidate}")),
                _ => None,
            })
            .expect("a bound violation");
        // `T: int` is a bound, so the bound named in the error is `int`: a number or a
        // nil is not a number, and saying so is the point of the error.
        assert_eq!(message, "T int string");
        let help = errors
            .iter()
            .find(|e| {
                matches!(
                    e.kind,
                    DukaErrorKind::Semantic(DukaSemanticError::TypeParamBoundViolated(..))
                )
            })
            .map(|e| e.kind.get_help())
            .unwrap_or_default();
        assert!(help.contains("'T'"), "{help}");
        // The bound as the programmer wrote it: `T: int` names `int`, and a `?`
        // here would quietly make every bound satisfiable by nil.
        assert!(help.contains("int"), "{help}");
    }

    #[test]
    fn generic_type_function_param_participates() {
        let src = "type function Boxed(t) return { value = t } end function unbox<T>(x: Boxed(T)): T return x.value end";
        let ok = check(&format!("{src} local a: int = unbox({{ value = 1 }})"));
        assert!(!is_error(&ok), "{:?}", ok);
        let bad = check(&format!("{src} local a: string = unbox({{ value = 1 }})"));
        assert!(
            is_error(&bad),
            "type function must see the real T: {:?}",
            bad
        );
    }

    #[test]
    fn generic_param_default_is_used_when_unresolved() {
        let src = "function f<T = int>(): T return 1 end";
        let ok = check(&format!("{src} local a: int = f()"));
        assert!(!is_error(&ok), "{:?}", ok);
        let bad = check(&format!("{src} local a: string = f()"));
        assert!(is_error(&bad), "the default must decide T: {:?}", bad);
    }

    #[test]
    fn generic_explicit_type_argument_beats_default() {
        let errors =
            check("function f<T = int>(): T return \"s\" end local a: string = f.<string>()");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn generic_explicit_type_argument_checks_the_argument() {
        let ok = check("function id<T>(x: T): T return x end local a: int = id.<int>(1)");
        assert!(!is_error(&ok), "{:?}", ok);
        let bad = check("function id<T>(x: T): T return x end local a: int = id.<int>(\"s\")");
        assert!(
            is_error(&bad),
            "explicit type argument must be checked: {:?}",
            bad
        );
    }

    #[test]
    fn generic_shape_mismatch_is_reported_once() {
        let errors = check("function f<T>(x: array<T>) end f(1)");
        assert!(is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn generic_opaque_argument_is_not_checked() {
        let errors = check("function f<T>(x: T) end f(unknown())");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn generic_argument_type_must_match_inference() {
        let errors = check("function f<T>(x: array<T>, y: T) end f([1], 2)");
        assert!(!is_error(&errors), "{:?}", errors);
        let bad = check("function f<T>(x: T, y: T) end f(1, \"s\")");
        assert!(is_error(&bad), "{:?}", bad);
    }

    #[test]
    fn nested_generic_annotation_parses() {
        let ok = check("local a: array<array<int>> = { { 1 } }");
        assert!(!is_error(&ok), "{:?}", ok);
        let bad = check("local a: array<array<int>> = { { \"s\" } }");
        assert!(is_error(&bad), "{:?}", bad);
    }

    #[test]
    fn deeply_nested_generic_annotation_parses() {
        let ok = check("local a: array<array<array<int>>> = { { { 1 } } }");
        assert!(!is_error(&ok), "{:?}", ok);
    }

    #[test]
    fn generic_default_may_use_another_param() {
        let errors =
            check("function f<T, U = array<T>>(): U return { 1 } end local a: array<int> = f()");
        assert!(!is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn generic_bound_and_default_together() {
        let errors = check("function f<T: num = int>(x: T): T return x end local a: int = f(1)");
        assert!(!is_error(&errors), "{:?}", errors);
        let bad = check("function f<T: num = int>(x: T): T return x end local a: int = f(\"s\")");
        assert!(is_error(&bad), "{:?}", bad);
    }

    #[test]
    fn generic_default_and_nested_angle_do_not_panic() {
        for src in [
            "function f<T = int>(): T return 1 end local a: int = f()",
            "local a: array<array<int>> = 1",
        ] {
            let _ = check(src);
        }
    }

    #[test]
    fn generic_param_default_is_not_unresolved_yet() {
        // `T = int` is not parsed yet, the default path lands with the solver
        let errors = check("function f<T>(x: T): T return x end local a: string = f(1)");
        assert!(is_error(&errors), "{:?}", errors);
    }

    #[test]
    fn object_circular_base() {
        let errors = check("object A extends B\nend\nobject B extends A\nend");
        assert!(
            errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::CircularExtends(..))
            )),
            "{:?}",
            errors
        );
    }

    fn analyze(source: &str) -> (Vec<DukaSpannedError>, ScopeAnalysis) {
        let lexer = LexerWithMacro::new(
            Cursor::new(source),
            SourceName::Virtual("test".into()),
            Default::default(),
        );
        let chunk = Parser::parse(
            lexer.tokenize().unwrap(),
            duka_shared::config::DukaParserConfig::default(),
        )
        .unwrap();
        let sa = ScopeAnalyzer;
        let (data, errors) = sa.analyze(&chunk, Default::default());
        let (data, errors2) = TypeChecker::default().check(&chunk, data, None);
        (errors.chain(errors2.into_iter()).collect(), data.0.1)
    }

    #[test]
    fn object_typed_instance_no_error() {
        let (errors, analysis) = analyze("object A\nend\nlocal a: A = A.new()\nlocal b = a");
        assert!(errors.is_empty(), "{:?}", errors);
        assert_eq!(analysis.objects.len(), 1);
    }

    #[test]
    fn object_unknown_annotation() {
        let (errors, _) = analyze("local a: NoSuch = 1");
        assert!(
            errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::UnknownType(..))
            )),
            "{:?}",
            errors
        );
    }

    #[test]
    fn a_method_reads_self_through_its_class() {
        let (errors, _) = analyze(
            "object A\n    value: int = 0\n    function :bump(a: int): int?\n        return self.value + a\n    end\nend\nlocal a: A = A.new()\nlocal n: int? = a:bump(1)",
        );
        assert!(errors.is_empty(), "{:?}", errors);

        // `self.value` is the member's type, not `any`: assigning it to a
        // string is a mismatch rather than a silent pass.
        let (errors, _) = analyze(
            "object A\n    value: int = 0\n    function :bump()\n        local s: string = self.value\n    end\nend",
        );
        assert!(
            errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::TypeMismatchEqual(..))
            )),
            "{:?}",
            errors
        );
    }

    #[test]
    fn a_base_class_member_and_method_are_read_on_the_derived_one() {
        let (errors, _) = analyze(
            "object A\n    value: int = 1\n    function :get(): int\n        return self.value\n    end\nend\nobject B extends A\nend\nlocal b: B = B.new()\nlocal s: string = b.value\nlocal t: string = b:get()",
        );
        let mismatches = errors
            .iter()
            .filter(|e| {
                matches!(
                    e.kind,
                    DukaErrorKind::Semantic(DukaSemanticError::TypeMismatchEqual(..))
                )
            })
            .count();
        assert_eq!(mismatches, 2, "{:?}", errors);
    }

    #[test]
    fn a_metatable_lends_a_member_through_index() {
        let (errors, _) = analyze(
            "local base = { greet = function(s: string): string return s end }\nlocal t = set_metatable({}, { __index = base })\nlocal ok: string = t.greet(\"x\")\nlocal bad: int = t.greet(\"x\")",
        );
        let mismatches = errors
            .iter()
            .filter(|e| {
                matches!(
                    e.kind,
                    DukaErrorKind::Semantic(DukaSemanticError::TypeMismatchEqual(..))
                )
            })
            .count();
        assert_eq!(mismatches, 1, "{:?}", errors);
    }

    #[test]
    fn set_metatable_says_what_get_metatable_reads() {
        let (errors, _) = analyze(
            "local mt = { __index = {} }\nlocal t = set_metatable({}, mt)\nlocal m = get_metatable(t)\nlocal s: string = m",
        );
        assert!(
            errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::TypeMismatchEqual(..))
            )),
            "the metatable is a table, not a string: {:?}",
            errors
        );

        // only a table or an object can take one
        let (errors, _) = analyze("local x = set_metatable(1, {})");
        assert!(
            errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::TypeMismatchArg(..))
            )),
            "{:?}",
            errors
        );
    }

    #[test]
    fn a_record_keeps_a_metatable_and_lends_its_members() {
        let (errors, _) = analyze(
            "local base = { name = \"foo\" }\nlocal obj = set_metatable({ value = 1 }, { __index = base })\nlocal s: string = obj.name\nlocal bad: int = obj.name\nlocal off = set_metatable(obj, nil)\nlocal n: int = get_metatable(off)",
        );
        let mismatches = errors
            .iter()
            .filter(|e| {
                matches!(
                    e.kind,
                    DukaErrorKind::Semantic(DukaSemanticError::TypeMismatchEqual(..))
                )
            })
            .count();
        // `obj.name` is a string, so the `int` annotation is one mismatch, and
        // detaching leaves `nil`, which a non-nil `int` does not take: two
        assert_eq!(mismatches, 2, "{:?}", errors);
    }

    #[test]
    fn a_class_metamethod_types_the_operator() {
        let (errors, _) = analyze(
            "object A\n    function :init(v: int)\n        self.n = v\n    end\n    function __len(): int\n        return self.n\n    end\n    function __add(o: A): int\n        return 1\n    end\nend\nlocal a: A = A.new(1)\nlocal n: int = #a\nlocal bad: string = a + a",
        );
        let mismatches = errors
            .iter()
            .filter(|e| {
                matches!(
                    e.kind,
                    DukaErrorKind::Semantic(DukaSemanticError::TypeMismatchEqual(..))
                )
            })
            .count();
        assert_eq!(mismatches, 1, "{:?}", errors);
    }

    #[test]
    fn new_checks_the_arguments_init_takes() {
        let (errors, _) = analyze(
            "object A\n    function :init(v: int)\n        self.v = v\n    end\nend\nlocal a: A = A.new(\"no\")",
        );
        assert!(
            errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(
                    DukaSemanticError::TypeMismatchArg(..)
                        | DukaSemanticError::TypeMismatchEqual(..)
                )
            )),
            "{:?}",
            errors
        );
    }

    #[test]
    fn self_and_super_are_typed_in_methods() {
        let (errors, _) = analyze(
            "object A\n    value: int = 0\n    function :init(v: int)\n        self.value = v\n    end\nend\nobject B extends A\n    function :init(v: int)\n        super:init(v)\n        local s: string = self.value\n    end\nend\nlocal b: B = B.new(1)",
        );
        let mismatches = errors
            .iter()
            .filter(|e| {
                matches!(
                    e.kind,
                    DukaErrorKind::Semantic(DukaSemanticError::TypeMismatchEqual(..))
                )
            })
            .count();
        // `self.value` is the inherited `int`: that annotation is the one mistake,
        // and `super:init(v)` checks out
        assert_eq!(mismatches, 1, "{:?}", errors);
        assert_eq!(errors.len(), 1, "{:?}", errors);
    }

    #[test]
    fn an_empty_record_annotation_takes_an_empty_table() {
        let (errors, _) = analyze("local a: {} = {}");
        assert!(errors.is_empty(), "{:?}", errors);
    }

    #[test]
    fn a_length_metamethod_types_the_operator() {
        // a declared return is what the operator hands back
        let (errors, _) = analyze(
            "local mt = { __len = function(): int return 1 end }\nlocal t = set_metatable({}, mt)\nlocal n: string = #t",
        );
        assert_eq!(errors.len(), 1, "{:?}", errors);

        // and one that names nothing still counts as a length
        let (errors, _) = analyze(
            "local mt = { __len = function() end }\nlocal t = set_metatable({}, mt)\nlocal n: string = #t",
        );
        assert_eq!(errors.len(), 1, "{:?}", errors);
    }

    #[test]
    fn substituting_a_nilable_variable_keeps_one_nil() {
        let ty = Type::Param("T".into()).nilable();
        let mut subst = HashMap::new();
        subst.insert("T".into(), Type::Int.nilable());
        assert_eq!(substitute_params(&ty, &subst), Type::Int.nilable());
    }

    #[test]
    fn typeof_narrows_the_value() {
        // inside the branch `q` is a string, so `int` would be the mistake and a
        // `string` annotation is the one that goes through
        let (errors, _) = analyze(
            "local q: string | int = 1\nif typeof(q) == 'string' then\n    local s: string = q\nend",
        );
        assert!(errors.is_empty(), "{:?}", errors);
    }

    #[test]
    fn assigning_over_a_value_drops_the_metatable_it_had() {
        // `z = {a = false}` replaces the value, so `#z` no longer has a
        // `__len`: there is no length left to answer, and a `string`
        // annotation is not quietly satisfied either
        let (errors, _) = analyze(
            "local mt = { __len = function(): int return 1 end }\nlocal z = set_metatable({a = true}, mt)\nz = {a = false}\nlocal s: string = #z",
        );
        assert!(
            errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::TypeMismatchEqual(..))
            )),
            "{:?}",
            errors
        );
    }

    /// The other half of the same rule: a signature *is* a commitment, so a name
    /// in one that resolves to nothing is a mistake rather than a name for
    /// whatever it turns out to be. Answering `any` here would make every bound
    /// and every obligation pass and hide the typo until something unrelated
    /// failed to match.
    #[test]
    fn an_unknown_name_in_a_signature_is_reported() {
        let (errors, _) = analyze(
            r#"
function f(x: NoSuch): NoSuch
    return x
end
"#,
        );
        assert_eq!(
            errors
                .iter()
                .filter(|e| matches!(
                    e.kind,
                    DukaErrorKind::Semantic(DukaSemanticError::UnknownType(..))
                ))
                .count(),
            2,
            "{errors:?}"
        );
    }

    /// A type parameter of the function itself is a name in a signature, and it
    /// resolves, so it is not this error.
    #[test]
    fn a_type_parameter_in_a_signature_is_not_unknown() {
        let (errors, _) = analyze(
            r#"
function id<T>(x: T): T
    return x
end
"#,
        );
        assert!(
            !errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::UnknownType(..))
            )),
            "{errors:?}"
        );
    }

    /// The name can be nested: `array<NoSuch>` is just as much a mistake as
    /// `NoSuch`, and a type is a tree rather than a single token.
    #[test]
    fn an_unknown_name_nested_in_a_signature_is_reported() {
        let (errors, _) = analyze(
            r#"
function f(x: array<NoSuch>)
    return x
end
"#,
        );
        assert!(
            errors.iter().any(|e| matches!(
                e.kind,
                DukaErrorKind::Semantic(DukaSemanticError::UnknownType(..))
            )),
            "{errors:?}"
        );
    }

    #[test]
    fn method_call_links_to_decl() {
        let src = r#"
object A
    function :foo()
        return 1
    end
end
local a: A = A.new()
a:foo()
        "#;
        let (errors, analysis) = analyze(src);
        assert!(errors.is_empty(), "{:?}", errors);
        assert_eq!(analysis.links.len(), 1);
        let link = &analysis.links[0];
        assert_eq!(analysis.objects[link.owner].name.as_ref(), "A");
        assert_eq!(analysis.objects[link.owner].methods.len(), 1);
        let decl = analysis.objects[link.owner].methods[0].span;
        assert_eq!(link.decl_span, decl);
    }

    #[test]
    fn static_factory_call() {
        let (errors, _) = analyze(
            r#"
object a
    function foo()
        return 1
    end
end
local x = a.foo()
"#,
        );
        assert!(errors.is_empty(), "{:?}", errors);
    }

    #[test]
    fn a_table_self_is_a_recursive_type() {
        let errors = check(
            r#"
type Node = { value: int, next: Self? }
local n: Node = { value = 1, next = nil }
n.next = { value = 2, next = nil }
local v: int = n.next.value
return v
"#,
        );
        assert!(errors.is_empty(), "{errors:?}");
        let err = check("type Bad = { x: Bad }\nlocal b: Bad = nil\nreturn b\n");
        assert!(
            err.iter()
                .any(|e| e.to_string().contains("refers to itself")),
            "{err:?}"
        );
    }

    #[test]
    fn a_table_function_can_take_self_as_its_receiver() {
        let errors = check(
            r#"
type Handler = { run: function(Self) -> int }
function call(h: Handler): int
    local v: int = h.run(h)
    return h:run() + v
end
return 0
"#,
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn a_nested_table_self_belongs_to_the_inner_table() {
        let errors = check(
            r#"
type Outer = { inner: { run: function(Self) -> int } }
function call(o: Outer): int
    return o.inner:run()
end
return 0
"#,
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn self_outside_a_table_or_object_is_refused() {
        let errors = check("local x: Self = nil\nreturn x\n");
        assert!(
            errors.iter().any(|e| e
                .to_string()
                .contains("only available inside an object or table")),
            "{errors:?}"
        );
    }

    #[test]
    fn an_object_method_can_name_self() {
        let errors = check(
            r#"
object Counter
    v: int = 0
    function :same(other: Self): bool
        return other.v == self.v
    end
end
local a = Counter.new()
local b = Counter.new()
local ok: bool = a:same(b)
return ok
"#,
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn an_object_property_and_static_method_can_name_self() {
        let errors = check(
            r#"
object Node
    next: Self? = nil
    function create(): Self
        return Node.new()
    end
end
local n = Node.create()
n.next = Node.create()
return n
"#,
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn self_in_an_object_body_is_the_class() {
        let errors = check(
            r#"
object A
    function :id(): A
        local x: Self = self
        return x
    end
end
local a = A.new()
return a:id()
"#,
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn a_generic_object_self_carries_its_arguments() {
        let errors = check(
            r#"
object Box<T>
    function :pair(other: Self): Self
        return other
    end
end
function use(b: Box<int>): Box<int>
    return b:pair(b)
end
return 0
"#,
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn a_base_method_self_is_the_declaring_class() {
        let ok = check(
            r#"
object A
    function :id(): Self
        return self
    end
end
object B extends A
end
function use(b: B): A
    return b:id()
end
return 0
"#,
        );
        assert!(ok.is_empty(), "{ok:?}");
    }

    fn kind_errors(source: &str) -> Vec<DukaSpannedError> {
        let lexer = LexerWithMacro::new(
            Cursor::new(source),
            SourceName::Virtual("test".into()),
            Default::default(),
        );
        let chunk = Parser::parse(
            lexer.tokenize().unwrap(),
            duka_shared::config::DukaParserConfig::default(),
        )
        .unwrap();
        let pipeline = ScopeAnalyzer.chain(crate::analyzer::BasicAnalyzer);
        let (data, errors) = pipeline.analyze(&chunk, Default::default());
        let (_, errors2) = TypeChecker::default().check(&chunk, data, None);
        errors.chain(errors2.into_iter()).collect()
    }

    fn message_contains(errors: &[DukaSpannedError], needle: &str) -> bool {
        errors.iter().any(|e| e.to_string().contains(needle))
    }

    #[test]
    fn kind_type_param_accepts_every_type() {
        let errors = kind_errors(
            r#"
type function Keep(t: type)
    return t
end
local a: Keep(int) = 1
local b: Keep(array<int>) = [2]
"#,
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn kind_type_param_accepts_a_literal_for_its_base() {
        let errors = kind_errors(
            r#"
type function OnlyInt(t: int)
    return int
end
local x: OnlyInt(3) = 3
"#,
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn kind_type_param_rejects_a_non_subset_argument() {
        let errors = kind_errors(
            r#"
type function OnlyInt(t: int)
    return int
end
local x: OnlyInt(string) = 1
"#,
        );
        assert!(message_contains(&errors, "invalid kind"), "{errors:?}");
    }

    #[test]
    fn kind_const_param_accepts_a_literal() {
        let errors = kind_errors(
            r#"
type function Value(t: const int)
    return int
end
local x: Value(3) = 3
"#,
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn kind_const_param_rejects_a_non_literal() {
        let errors = kind_errors(
            r#"
type function Value(t: const int)
    return int
end
local x: Value(int) = 3
"#,
        );
        assert!(message_contains(&errors, "invalid kind"), "{errors:?}");
    }

    #[test]
    fn kind_shape_param_checks_the_argument() {
        let errors = kind_errors(
            r#"
type function First(t: type array)
    return t
end
local x: First(array<int>) = [7]
"#,
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn kind_shape_param_rejects_a_different_shape() {
        let errors = kind_errors(
            r#"
type function First(t: type array)
    return t
end
local x: First(int) = 1
"#,
        );
        assert!(
            message_contains(&errors, "expected type array"),
            "{errors:?}"
        );
    }

    #[test]
    fn kind_annotation_may_name_an_earlier_parameter() {
        let errors = kind_errors(
            r#"
type function Keep(t: type, a: type array<t>)
    return a
end
local x: Keep(int, array<int>) = [1]
"#,
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn a_typefn_kind_rejects_a_non_typefn() {
        let errors = kind_errors(
            r#"
type function Apply(f: type fn() int)
    return 1
end
local x: Apply(int) = 1
"#,
        );
        assert!(
            message_contains(&errors, "invalid kind"),
            "int is not a type function: {errors:?}"
        );
    }

    #[test]
    fn a_typefn_kind_accepts_a_typefn() {
        let errors = kind_errors(
            r#"
type function Apply(f: type fn() int)
    return 1
end
local x: Apply(type fn() int) = 1
"#,
        );
        assert!(
            errors.is_empty(),
            "a type function satisfies type fn: {errors:?}"
        );
    }

    #[test]
    fn kind_of_type_and_kind_of_any_both_take_a_type_function() {
        assert!(
            kind_errors("type function F(t: type) return int end\nlocal x: F(type fn(x) x?) = 1\n")
                .is_empty()
        );
        assert!(
            kind_errors("type function F(t: any) return int end\nlocal x: F(type fn(x) x?) = 1\n")
                .is_empty()
        );
    }

    #[test]
    fn type_record_accepts_records_objects_and_tables() {
        assert!(
            kind_errors(
                "type function F(t: type record) return int end\nlocal x: F({ x: int }) = 1\n"
            )
            .is_empty()
        );
        assert!(kind_errors(
            "object B x: int = 1 end\ntype function F(t: type record) return int end\nlocal x: F(B) = 1\n"
        )
        .is_empty());
    }

    #[test]
    fn type_array_accepts_a_tuple_literal() {
        assert!(
            kind_errors(
                "type function F(t: type array<int>) return int end\nlocal x: F([int]) = 1\n"
            )
            .is_empty()
        );
    }

    #[test]
    fn a_nested_type_family_kind_checks_its_signature() {
        assert!(
            kind_errors(
                r#"
type function Apply(f: type fn(int) int) return f(int) end
local ok: Apply(type fn(x) x) = 1
"#
            )
            .is_empty()
        );
        let errors = kind_errors(
            r#"
type function Apply(f: type fn(int) int) return f(int) end
local bad: Apply(type fn(x) string) = 1
"#,
        );
        assert!(message_contains(&errors, "type int"), "{errors:?}");
    }

    #[test]
    fn a_kind_bound_resolves_aliases_at_the_call_site() {
        let errors = kind_errors(
            r#"
type Num = int
type function F(t: Num) return int end
local x: F(string) = 1
"#,
        );
        assert!(message_contains(&errors, "expected int"), "{errors:?}");
    }

    #[test]
    fn a_type_function_kind_checks_the_closures_signature() {
        let errors = kind_errors(
            r#"
type function Apply(f: type fn() int)
    return 1
end
local ok: Apply(type fn() int) = 1
local bad_return: Apply(type fn() string) = 1
local bad_arity: Apply(type fn(x) int) = 1
"#,
        );
        assert!(
            message_contains(&errors, "returning type int"),
            "{errors:?}"
        );
        assert!(message_contains(&errors, "0 argument(s)"), "{errors:?}");
    }

    #[test]
    fn a_type_function_kind_requires_the_closures_arity() {
        let errors = kind_errors(
            r#"
type function NeedOne(f: type fn(x) int)
    return 1
end
local ok: NeedOne(type fn(x) x) = 1
local bad: NeedOne(type fn() 1) = 1
"#,
        );
        assert!(message_contains(&errors, "1 argument(s)"), "{errors:?}");
    }

    #[test]
    fn kind_annotation_naming_an_earlier_parameter_is_checked() {
        let errors = kind_errors(
            r#"
type function Keep(t: type, a: type array<t>)
    return a
end
local x: Keep(int, array<string>) = [1]
"#,
        );
        assert!(
            !errors.is_empty(),
            "the earlier parameter's value is checked: {errors:?}"
        );
    }

    #[test]
    fn undecided_argument_passes_a_kind_check() {
        let errors = kind_errors(
            r#"
type function Second(t: type array)
    return t
end
type function Wrap(t)
    return Second(t)
end
local x: Wrap(any) = [1]
"#,
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn return_kind_must_hold() {
        let errors = kind_errors(
            r#"
type function AsArray(t: type): type array
    return t
end
local x: AsArray(int) = 1
"#,
        );
        assert!(
            message_contains(&errors, "return kind mismatch"),
            "{errors:?}"
        );
    }

    #[test]
    fn return_type_accepts_any_result() {
        let errors = kind_errors(
            r#"
type function Same(t: type): type
    return t
end
local a: Same(int) = 1
local b: Same(string) = "s"
"#,
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn return_const_kind_requires_a_literal_result() {
        let errors = kind_errors(
            r#"
type function Lit(t: type): const int
    return t
end
local x: Lit(int) = 1
"#,
        );
        assert!(
            message_contains(&errors, "return kind mismatch"),
            "{errors:?}"
        );
    }

    #[test]
    fn plain_return_annotation_is_not_enforced() {
        let errors = kind_errors(
            r#"
type function Whatever(t: type): int
    return t
end
local x: Whatever(string) = "s"
"#,
        );
        assert!(errors.is_empty(), "{errors:?}");
    }
}
