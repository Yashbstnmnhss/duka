use std::cell::RefCell;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::ops::{BitAnd, BitOr, BitXor, Div, Mul, Range, Rem, Shl, Shr, Sub};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::{collections::HashMap, ops::Add};

use duka_shared::constants::{MetaMethod, ccallish, cpar, ctype};
use duka_shared::types::UnOp;
use duka_shared::{
    dtype::{
        CmpOp, Constraint, DukaType, FunctionType, Kind, NoExt, NumPred, Pred, REC_PARAM_PREFIX,
        SELF_MARKER, Subject, TextPred, Type, TypeKind, TypeMark, rec_marker, self_marker,
        substitute_self,
    },
    errors::{DukaSemanticError, DukaSpannedError, Span},
    types::{BinOp, DukaAnalyzer, SourceInfo},
    utils::{SymbolTableViewer, SymbolType},
    value::{ConstValue, DukaFloat, DukaFloatWrapper, DukaInt},
};

use crate::analyzer::CallResults;
use crate::analyzer::builtin::{TypeFunctionBuiltin, TypeNativeApi, concept_holds};
use crate::analyzer::modules::{
    DukaSourceProvider, ExportedTypeKind, ModuleMap, ModuleType, resolve_module_type,
    sanitize_foreign,
};
use crate::analyzer::tcx::TypeLevelGate;
use crate::analyzer::typechecker::{substitute_back_edges, substitute_params};
use crate::analyzer::tyval::{
    TypeClosure, TypeLeaf, TypeValue, TypeValueExt, as_pred, kind_accepts, lift, pred_value,
    tagged, tv,
};
use crate::parser::ast::QualKind;
use crate::parser::ast::{Field, PatternArrayTerm, PatternOp, TypePatternDesc};
use crate::{
    analyzer::{AnalyzerData, EnumType, InlineTypeFn, ObjectType, TypeFn, Visit, Visitor},
    parser::ast::{
        DukaChunk, Expr, FuncBody, If, Match, Node, NodeKind, Param, Path, PathSuffix, PatternTerm,
        Stmt, TypeDesc, TypeFnParam,
    },
};

fn kind_spelling(desc: &TypeDesc) -> bool {
    match desc {
        TypeDesc::AnyTypeKind(_) | TypeDesc::ShapeTypeKind(..) | TypeDesc::ConstLitKind(..) => true,
        TypeDesc::FnLit(..) => true,
        TypeDesc::Union(items) => items.iter().any(kind_spelling),
        TypeDesc::Function(Some(sig)) => sig
            .params
            .iter()
            .chain(sig.returns.iter())
            .any(kind_spelling),
        _ => false,
    }
}

#[derive(Debug, Clone)]
pub struct TypeEvalContext {}

/// type-context
pub struct TypeEval;
impl DukaAnalyzer for TypeEval {
    type InputType = DukaChunk;
    type InputData = AnalyzerData;
    type OutputData = AnalyzerData;

    fn analyze(
        &self,
        chunk: &Self::InputType,
        data: Self::InputData,
    ) -> (Self::OutputData, impl Iterator<Item = DukaSpannedError>) {
        let (config, mut analysis) = data;
        let mut ctx = EvalCtx::new(EvalCtxInit {
            source: Arc::new(chunk.source_info.clone()),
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
        });
        chunk.visit(&mut ctx);
        let errors = std::mem::take(&mut ctx.errors);
        analysis.type_results = ctx
            .results
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        ((config, analysis), errors.into_iter())
    }
}

impl TypeEval {
    pub fn analyze_with_provider(
        &self,
        chunk: &DukaChunk,
        data: AnalyzerData,
        provider: Option<&dyn DukaSourceProvider>,
    ) -> (AnalyzerData, impl Iterator<Item = DukaSpannedError>) {
        let (config, mut analysis) = data;
        let mut ctx = EvalCtx::new(EvalCtxInit {
            source: Arc::new(chunk.source_info.clone()),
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
            provider,
            report_errors: false,
            module: None,
        });
        chunk.visit(&mut ctx);
        let errors = std::mem::take(&mut ctx.errors);
        analysis.type_results = ctx
            .results
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        ((config, analysis), errors.into_iter())
    }
}

const MAX_DEPTH: usize = 16;
const MAX_ITERS: usize = 1000;
const MAX_FUEL: usize = 10000;

pub(crate) struct EvalCtxInit<'a> {
    pub source: Arc<SourceInfo>,
    /// Shared with whoever asked the question, so the guarantees a call made on
    /// the way to answering are still there to be read.
    pub contributed: Rc<RefCell<Vec<Constraint>>>,
    pub viewer: SymbolTableViewer<'a>,
    pub type_fns: &'a [TypeFn],
    pub inline_type_fns: &'a [InlineTypeFn],
    pub objects: &'a [ObjectType],
    pub enums: &'a [EnumType],
    pub userdata_types: &'a HashMap<Box<str>, Box<[(Box<str>, Type, bool)]>>,
    pub aliases: &'a [(Box<str>, TypeDesc)],
    /// The type functions and values a name in the type namespace starts with.
    pub type_values: &'a HashMap<Box<str>, TypeValue>,
    pub results: Arc<Mutex<CallResults>>,
    pub modules: Option<&'a ModuleMap>,
    pub provider: Option<&'a dyn DukaSourceProvider>,
    /// Whether a `Self` with no owner should be reported. The type-evaluation
    /// pre-pass walks annotations before it knows which object they belong to.
    pub report_errors: bool,
    /// The module this file is, when it is one. Every class it declares is
    /// stamped with it, so a class that leaves through a `require` says which
    /// file's table its id indexes.
    pub module: Option<Box<str>>,
}

pub(crate) struct EvalCtx<'a> {
    source: Arc<SourceInfo>,
    /// What the calls evaluated so far guarantee, as commands for the flow.
    ///
    /// A builtin contributes these on top of the value it computes, so the flow
    /// is handed constraints rather than a type it has to interpret.
    pub(crate) contributed: Rc<RefCell<Vec<Constraint>>>,
    viewer: SymbolTableViewer<'a>,
    type_fns: &'a [TypeFn],
    inline_type_fns: &'a [InlineTypeFn],
    objects: &'a [ObjectType],
    enums: &'a [EnumType],
    userdata_types: &'a HashMap<Box<str>, Box<[(Box<str>, Type, bool)]>>,
    aliases: &'a [(Box<str>, TypeDesc)],
    /// The type functions and values a name in the type namespace starts with.
    type_values: &'a HashMap<Box<str>, TypeValue>,
    frames: Vec<HashMap<Box<str>, (TypeValue, bool)>>,
    results: Arc<Mutex<CallResults>>,
    modules: Option<&'a ModuleMap>,
    provider: Option<&'a dyn DukaSourceProvider>,
    report_errors: bool,
    module: Option<Box<str>>,
    alias_depth: usize,
    /// The type aliases whose definitions are being expanded right now. A name
    /// that comes back before its expansion finished is a cycle, and expanding
    /// it again would either never stop or degrade silently to `any`.
    expanding_aliases: Vec<usize>,
    module_stack: Vec<Box<str>>,
    depth: usize,
    cache_fp: HashMap<u64, usize>,
    rec_stack: HashMap<u64, Box<str>>,
    hook: Option<&'a mut dyn FnMut(&TypeDesc) -> Option<TypeValue>>,
    pub(crate) errors: Vec<DukaSpannedError>,
    call_span_stack: Vec<Span>,
    /// Where an error from this evaluation should point when the failure is
    /// caused by a caller rather than by the expression being read here.
    report_span: Option<Span>,
    fuel: usize,
    evaluating_inline: HashSet<Box<str>>,
    recursive_inline: Option<Box<str>>,
    /// What the back edge of each recursive type currently stands for. A list
    /// like `LList(int)` is `[int, LList(int)?]`, so its tail refers back to the
    /// whole list: a projection that lands on that back edge has to put the
    /// recursive type back, otherwise `LList(int)[1][1]` would answer with a
    /// bare name that means nothing outside the type it was computed in.
    rec_back: HashMap<Box<str>, Type>,
    /// Claims `provide` took out of `contributed` in the type function being
    /// evaluated. They belong to that function, so they wait here until its
    /// call returns and are handed to the caller then -- a combinator inside
    /// the body cannot see them and so cannot drop them.
    pub(crate) provided: Vec<Constraint>,
    /// Where in `contributed` each argument of the call being read left its
    /// guarantees.
    ///
    /// The marks are taken either side of one argument's evaluation -- they
    /// are boundaries in the list, not copies -- so a combinator can hand over
    /// the guarantees of the operands that answered and drop the rest, rather
    /// than pass on everything every operand said.
    arg_marks: Option<Box<[Range<usize>]>>,
    /// What `Self` stands for here: the object or table type that encloses the
    /// annotation being read, or a placeholder while a table body is evaluated.
    self_ty: Option<TypeValue>,
}

enum Return<T> {
    Value(T),
    None,
    Break(Option<T>),
    Continue,
    Tail(Box<str>, Box<[T]>, Span),
}
enum ExprReturn<T> {
    Return(T),
    Value(T),
}
impl From<ExprReturn<TypeValue>> for TypeValue {
    fn from(value: ExprReturn<TypeValue>) -> Self {
        match value {
            ExprReturn::Return(r) => r,
            ExprReturn::Value(r) => r,
        }
    }
}

/// Whether a pattern type and a subject type can describe the same value.
///
/// A pattern is a *value* test, not an equality of types: `"a"` overlaps
/// `string` (and `"a" | "b"`), while `1` does not overlap `string`. `any` and
/// `unknown` overlap everything, so a pattern against them is reachable.
#[inline]
/// Numeric predicate from a comparison against a literal type.
fn num_pred(op: CmpOp, t: &Type) -> Pred {
    match &(t).kind {
        TypeKind::Literal(ConstValue::Int(i)) => Pred::Int(NumPred::cmp(op, *i)),
        TypeKind::Literal(ConstValue::Float(f)) => Pred::Num(NumPred::cmp(op, (*f).into())),
        _ => Pred::Int(NumPred::default()),
    }
}

fn range_pred(lo: Option<&Type>, hi: Option<&Type>, inclusive: bool) -> Pred {
    let as_int = |t: Option<&Type>| match t.map(|t| &t.kind) {
        Some(TypeKind::Literal(ConstValue::Int(i))) => Some(*i),
        _ => None,
    };
    let as_float = |t: Option<&Type>| match t.map(|t| &t.kind) {
        Some(TypeKind::Literal(ConstValue::Float(f))) => Some(DukaFloatWrapper(*f)),
        Some(TypeKind::Literal(ConstValue::Int(i))) => Some(DukaFloatWrapper(*i as DukaFloat)),
        _ => None,
    };
    if let (Some(a), Some(b)) = (as_int(lo), as_int(hi)) {
        let mut p = NumPred::default();
        if inclusive {
            p.include_closed(a, b);
        } else {
            p.include_half_open(a, b);
        }
        return Pred::Int(p);
    }
    if let (Some(a), Some(b)) = (as_float(lo), as_float(hi)) {
        let mut p = NumPred::default();
        if inclusive {
            p.include_closed(a, b);
        } else {
            p.include_half_open(a, b);
        }
        return Pred::Num(p);
    }
    Pred::Int(NumPred::default())
}

fn string_of(t: Option<&Type>) -> Box<str> {
    match t.map(|t| &t.kind) {
        Some(TypeKind::Literal(ConstValue::String(s))) => {
            String::from_utf8_lossy(&s).into_owned().into()
        }
        _ => Box::from(""),
    }
}

fn int_of(t: Option<&Type>) -> DukaInt {
    match t.map(|t| &t.kind) {
        Some(TypeKind::Literal(ConstValue::Int(i))) => *i,
        _ => 0,
    }
}

fn overlaps(a: &Type, b: &Type) -> bool {
    a.accepts(b) || b.accepts(a)
}

/// What the left operand's binary protocol decided: an answer, or permission to
/// continue with the (possibly already evaluated) right operand.
enum UserBinary {
    Done(TypeValue),
    Continue(Option<TypeValue>),
}

// Eval type-context AST
impl<'a> EvalCtx<'a> {
    pub(crate) fn new(init: EvalCtxInit<'a>) -> Self {
        Self {
            source: init.source,
            contributed: init.contributed,
            viewer: init.viewer,
            type_fns: init.type_fns,
            inline_type_fns: init.inline_type_fns,
            objects: init.objects,
            enums: init.enums,
            userdata_types: init.userdata_types,
            aliases: init.aliases,
            type_values: init.type_values,
            frames: vec![HashMap::new()],
            results: init.results,
            modules: init.modules,
            provider: init.provider,
            report_errors: init.report_errors,
            module: init.module,
            alias_depth: 0,
            expanding_aliases: vec![],
            module_stack: vec![],
            depth: 0,
            arg_marks: None,
            cache_fp: HashMap::new(),
            rec_stack: HashMap::new(),
            hook: None,
            errors: vec![],
            call_span_stack: vec![],
            report_span: None,
            fuel: MAX_FUEL,
            provided: vec![],
            evaluating_inline: HashSet::new(),
            recursive_inline: None,
            rec_back: HashMap::new(),
            self_ty: None,
        }
    }

    /// Reads `Self` as this type for the annotations this evaluator reads next.
    pub(crate) fn with_self_ty(mut self, self_ty: Option<TypeValue>) -> Self {
        self.self_ty = self_ty;
        self
    }

    pub(crate) fn with_hook(
        mut self,
        hook: Option<&'a mut dyn FnMut(&TypeDesc) -> Option<TypeValue>>,
    ) -> Self {
        self.hook = hook;
        self
    }

    fn kind_name(kind: QualKind) -> &'static str {
        match kind {
            QualKind::Object => "object",
            QualKind::Enum => "enum",
            QualKind::UserData => "userdata",
        }
    }

    fn display_fn_name(name: &str) -> &str {
        if name.starts_with("__anon_") {
            "<anonymous>"
        } else {
            name
        }
    }

    fn fingerprint(name: &str, args: &[TypeValue], body: &FuncBody) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        name.hash(&mut h);
        for a in args {
            match &(a).kind {
                tvp!(t) => {
                    format!("{t}").hash(&mut h);
                }
                taggedp! { ty: _, id } => {
                    id.hash(&mut h);
                }
                closurep!(c) => {
                    c.hash_identity(&mut h);
                }
                constraintsp!(cs) => {
                    format!("{cs:?}").hash(&mut h);
                }
                other => {
                    format!("{other}").hash(&mut h);
                }
            }
        }
        // hash body structure to invalidate cache when body changes
        format!("{body:?}").hash(&mut h);
        h.finish()
    }

    fn err(&mut self, name: &str, msg: impl Into<Box<str>>, span: Span) {
        let msg: Box<str> = msg.into();
        let name = Self::display_fn_name(name);
        let report_span = self
            .call_span_stack
            .first()
            .copied()
            .or(self.report_span)
            .unwrap_or(span);
        let related: Box<[(Box<str>, Span)]> = if report_span != span {
            [(msg.clone(), span)].into()
        } else {
            [].into()
        };
        self.errors.push(DukaSpannedError {
            kind: DukaSemanticError::TypeFnError(name.into(), msg).into(),
            level: Default::default(),
            span: report_span,
            related,
            source_info: self.source.clone(),
        });
    }

    /// A failure the call itself caused: the body could not be evaluated with
    /// the arguments it was handed, so the place to point at is the call, not
    /// the expression that only becomes unevaluable for these arguments.
    fn err_at_call(&mut self, fn_name: &str, msg: impl Into<Box<str>>) {
        let span = self
            .call_span_stack
            .first()
            .copied()
            .or(self.report_span)
            .unwrap_or_default();
        let name = Self::display_fn_name(fn_name);
        self.errors.push(DukaSpannedError {
            kind: DukaSemanticError::TypeFnError(name.into(), msg.into()).into(),
            level: Default::default(),
            span,
            related: [].into(),
            source_info: self.source.clone(),
        });
    }

    fn err_related(
        &mut self,
        fn_name: &str,
        msg: impl Into<Box<str>>,
        span: Span,
        related_span: Span,
        related_msg: &str,
    ) {
        let name = Self::display_fn_name(fn_name);
        self.errors.push(DukaSpannedError {
            kind: DukaSemanticError::TypeFnError(name.into(), msg.into()).into(),
            level: Default::default(),
            span,
            related: [(related_msg.into(), related_span)].into(),
            source_info: self.source.clone(),
        });
    }

    /// A diagnostic that is not about a type function, for the places where the
    /// evaluator is reached outside one: a plain annotation, a bound, a where
    /// clause. `err` wraps everything as a type function failure, which reads
    /// wrong there.
    fn diag(&mut self, kind: DukaSemanticError, span: Span) {
        self.errors.push(DukaSpannedError {
            kind: kind.into(),
            level: Default::default(),
            span,
            related: [].into(),
            source_info: self.source.clone(),
        });
    }

    pub(crate) fn with_report_span(mut self, span: Span) -> Self {
        self.report_span = Some(span);
        self
    }

    /// [`TypeValue::to_type_in`] through this context's intern table, which is
    /// what a type constructor needs: a value that is going *into* a type must
    /// not lose a type function on the way.
    pub(crate) fn to_type(&self, value: &TypeValue) -> Type {
        value.to_type_in()
    }

    fn inline_value(&self, name: &str, id: usize) -> Option<TypeValue> {
        let f = self.inline_type_fns.get(id)?;
        Some(closure!(Box::new(TypeClosure::inline(
            name,
            f.params.clone(),
            &f.ret_ty,
            self.frames.clone(),
        ))))
    }

    fn lookup_frame(&self, key: &str) -> Option<TypeValue> {
        for frame in self.frames.iter().rev() {
            if let Some((t, _)) = frame.get(key) {
                return Some(t.clone());
            }
        }
        None
    }

    fn find_frame(&self, key: &str) -> Option<usize> {
        for (i, frame) in self.frames.iter().enumerate().rev() {
            if frame.contains_key(key) {
                return Some(i);
            }
        }
        None
    }

    fn module_ctx(&self, module: &'a ModuleType) -> EvalCtxInit<'a> {
        EvalCtxInit {
            source: module.source.clone(),
            contributed: Rc::new(RefCell::new(Vec::new())),
            viewer: SymbolTableViewer::new(&module.analysis.symbols),
            type_fns: &module.analysis.type_fns,
            inline_type_fns: &module.analysis.inline_type_fns,
            objects: &module.analysis.objects,
            enums: &module.analysis.enums,
            userdata_types: &module.analysis.userdata_types,
            aliases: &module.analysis.aliases,
            type_values: self.type_values,
            results: self.results.clone(),
            modules: self.modules,
            provider: self.provider,
            report_errors: self.report_errors,
            // the class table this context reads is the module's own, so the
            // classes it builds are stamped with the module rather than with
            // whoever asked
            module: Some(module.key.clone()),
        }
    }

    /// The exports of a module as the table `RequireType("m")` stands for.
    ///
    /// A module is read like any other record: `.X` is a member read and `X(args)`
    /// is the application of what came out. The table is built on demand and the
    /// stack keeps a module reached again while its own table is being built from
    /// answering itself -- the cycle is reported and the back edge reads `any`.
    fn module_table(&mut self, module: &'a ModuleType, span: Span) -> TypeValue {
        if self.module_stack.contains(&module.key) {
            self.errors.push(DukaSpannedError {
                kind: DukaSemanticError::CircularRequire(module.key.clone()).into(),
                level: Default::default(),
                span,
                related: [].into(),
                source_info: self.source.clone(),
            });
            return tv!(Type::Any);
        }
        self.module_stack.push(module.key.clone());
        let mut fields: Vec<(ConstValue, Box<TypeValue>)> = Vec::new();
        for (name, kind) in module.exported.iter() {
            let value: TypeValue = match &(kind) {
                ExportedTypeKind::Object(id) => module
                    .analysis
                    .objects
                    .get(*id)
                    .map(|class| {
                        tv!(sanitize_foreign(DukaType::new(TypeKind::Object {
                            id: *id,
                            name: class.name.clone(),
                            base: class.base,
                            args: Box::new([]),
                            module: Some(module.key.clone()),
                            mt: None,
                        })))
                    })
                    .unwrap_or_else(|| tv!(Type::Any)),
                ExportedTypeKind::Enum(id) => module
                    .analysis
                    .enums
                    .get(*id)
                    .map(|e| {
                        tv!(sanitize_foreign(DukaType::new(TypeKind::Enum {
                            id: *id,
                            name: e.name.clone(),
                            args: Box::new([]),
                            module: Some(module.key.clone()),
                            variant: None,
                        })))
                    })
                    .unwrap_or_else(|| tv!(Type::Any)),
                ExportedTypeKind::Alias(id) => {
                    let Some((_, tv)) = module.analysis.aliases.get(*id) else {
                        continue;
                    };
                    let mut ev = EvalCtx::new(self.module_ctx(module));
                    ev.module_stack = self.module_stack.clone();
                    let res = ev.eval_type(tv);
                    self.errors.extend(ev.errors);
                    tv!(sanitize_foreign(self.to_type(&res)))
                }
                // a type function keeps its body in the context: a `Type` has
                // nowhere to put it, so the closure is stored as the field value
                ExportedTypeKind::TypeFn(id) => match module.analysis.type_fns.get(*id) {
                    Some(fn_def) => closure!(Box::new(TypeClosure::duka(
                        &fn_def.name,
                        fn_def.params.clone(),
                        fn_def.body.clone(),
                        vec![],
                    ))),
                    None => tv!(Type::Any),
                },
                ExportedTypeKind::InlineFn(id) => match module.analysis.inline_type_fns.get(*id) {
                    Some(f) => closure!(Box::new(TypeClosure::inline(
                        &f.name,
                        f.params.clone(),
                        &f.ret_ty,
                        self.frames.clone(),
                    ))),
                    None => tv!(Type::Any),
                },
            };
            fields.push((
                ConstValue::String(name.as_bytes().to_vec().into_boxed_slice()),
                Box::new(value),
            ));
        }
        for (name, ty) in module.value.members.iter() {
            let value = if module.value_is_declared(name) {
                tv!(sanitize_foreign(ty.clone()))
            } else {
                tv!(Type::Any)
            };
            fields.push((
                ConstValue::String(name.as_bytes().to_vec().into_boxed_slice()),
                Box::new(value),
            ));
        }
        self.module_stack.pop();
        DukaType::TypeTable(fields, None)
    }

    /// The class a type names, wherever it was declared.
    ///
    /// An object that crossed a `require` carries the module it lives in, and its
    /// id indexes *that* module's table rather than this file's. Both are
    /// numbered from zero, so the wrong one would be a plausible-looking wrong
    /// class rather than a failure.
    #[inline]
    pub(crate) fn object_class(&self, ty: &Type) -> Option<&'a ObjectType> {
        let TypeKind::Object { id, module, .. } = &(ty).kind else {
            return None;
        };
        match module {
            None => self.objects.get(*id),
            Some(key) => self.modules?.get(key.as_ref())?.analysis.objects.get(*id),
        }
    }

    pub(crate) fn eval_type_assign(&mut self, fn_name: &str, path: &Path, expr: &Expr, span: Span) {
        match &(path) {
            Path::Base((key, _)) => {
                let Some(idx) = self.find_frame(&key) else {
                    self.err(fn_name, format!("unknown type local '{key}'"), span);
                    return;
                };
                if !self.frames[idx]
                    .get(key.as_str())
                    .map(|(_, m)| *m)
                    .unwrap_or(false)
                {
                    self.err(
                        fn_name,
                        format!("cannot assign to immutable type local '{key}'"),
                        span,
                    );
                    return;
                }
                let v = self.eval_expr_to_type(fn_name, expr, expr.1).into();
                self.frames[idx].insert(key.clone().into_boxed_str(), (v, true));
            }
            Path::Expr(_) => {
                self.err(
                    fn_name,
                    "unsupported assignment target in type function",
                    span,
                );
            }
            Path::Chain(base, suffix) => {
                let root_key = {
                    fn collect(
                        base: &Path,
                        first: &PathSuffix,
                    ) -> Option<(Box<str>, Vec<PathSuffix>)> {
                        match base {
                            Path::Base((k, _)) => Some((k.clone().into(), vec![first.clone()])),
                            Path::Chain(inner, s) => {
                                let (k, mut v) = collect(inner, s)?;
                                v.push(first.clone());
                                Some((k, v))
                            }
                            Path::Expr(_) => None,
                        }
                    }
                    collect(&base, &suffix)
                };
                let Some((root_key, suffixes)) = root_key else {
                    self.err(
                        fn_name,
                        "unsupported assignment target in type function",
                        span,
                    );
                    return;
                };

                let Some(idx) = self.find_frame(&root_key) else {
                    self.err(fn_name, format!("unknown type local '{root_key}'"), span);
                    return;
                };
                let Some((root_tv, _)) = self.frames[idx].get(&root_key).cloned() else {
                    self.err(fn_name, format!("unknown type local '{root_key}'"), span);
                    return;
                };
                let mut cur = root_tv.to_type();

                for s in &suffixes[..suffixes.len().saturating_sub(1)] {
                    match &(s) {
                        PathSuffix::NilCheck(_) => continue, // HACK
                        PathSuffix::Dot((name, _)) | PathSuffix::Colon((name, _)) => {
                            let TypeKind::Record(fields, _) = &(cur).kind else {
                                self.err(fn_name, "intermediate layer is not a table", span);
                                return;
                            };
                            let Some((_, f)) = fields.iter().find(|(k, _)| matches!(k, ConstValue::String(s) if s.as_ref() == name.as_bytes()))
                            else {
                                self.err(fn_name, format!("middle layer not found: {name}"), span);
                                return;
                            };
                            cur = *f.clone();
                        }
                        PathSuffix::Index(idx_expr) => {
                            let idx_tv: TypeValue =
                                self.eval_expr_to_type(fn_name, &idx_expr, span).into();
                            match &(cur).kind {
                                TypeKind::Record(items, _) => {
                                    if items.is_empty() {
                                        self.err(
                                            fn_name,
                                            "unknown key in intermediate layer",
                                            span,
                                        );
                                        return;
                                    }
                                    let s = match &(idx_tv).kind {
                                        tvp!(TypeKind::Literal(ConstValue::String(s))) => {
                                            ConstValue::String(s.clone())
                                        }
                                        b => ConstValue::String(
                                            b.to_type().to_string().into_bytes().into_boxed_slice(),
                                        ),
                                    };
                                    let Some(idx) = items.iter().position(|p| p.0 == s) else {
                                        self.err(
                                            fn_name,
                                            "unknown key in intermediate layer",
                                            span,
                                        );
                                        return;
                                    };
                                    cur = *items[idx].1.clone();
                                }
                                TypeKind::Tuple(items, rest) => {
                                    if let tvp!(TypeKind::Literal(ConstValue::Int(i))) =
                                        &(idx_tv).kind
                                    {
                                        let i = *i as usize;
                                        if i >= items.len() {
                                            // an open tail goes on as far as the
                                            // index asks; a closed one does not
                                            match rest {
                                                Some(t) => cur = *t.clone(),
                                                None => {
                                                    self.err(
                                                        fn_name,
                                                        "index out of bounds in intermediate layer",
                                                        span,
                                                    );
                                                    return;
                                                }
                                            }
                                        } else {
                                            cur = items[i].clone();
                                        }
                                    } else {
                                        self.err(fn_name, "index must be integer literal", span);
                                        return;
                                    }
                                }
                                _ => {
                                    self.err(
                                        fn_name,
                                        "intermediate layer is not a type array/table",
                                        span,
                                    );
                                    return;
                                }
                            }
                        }
                        PathSuffix::TypeArgs(..) => {
                            self.err(fn_name, "TypeArgs not allowed in assignment path", span);
                            return;
                        }
                    }
                }

                let terminal = &suffixes[suffixes.len() - 1];
                let new_val =
                    TypeValue::from(self.eval_expr_to_type(fn_name, expr, expr.1)).to_type();

                match &(terminal) {
                    PathSuffix::NilCheck(span) => {
                        self.err(fn_name, "'?' is invalid here", *span);
                        return;
                    }
                    PathSuffix::Dot((name, _)) | PathSuffix::Colon((name, _)) => {
                        let TypeKind::Record(fields, mt) = &(cur).kind else {
                            self.err(fn_name, "assignment target is not a table", span);
                            return;
                        };
                        let key = ConstValue::String(name.as_bytes().to_vec().into_boxed_slice());
                        let mut fields_vec = fields.clone();
                        if let Some((_, f)) = fields_vec.iter_mut().find(|(k, _)| *k == key) {
                            **f = new_val;
                        } else {
                            fields_vec.push((key, Box::new(new_val)));
                        }
                        cur = Type::TypeTable(fields_vec, mt.clone());
                    }
                    PathSuffix::Index(idx_expr) => {
                        match &(cur).kind {
                            TypeKind::Record(items, mt) => {
                                let mut items_vec = items.clone();
                                let idx_tv: TypeValue =
                                    self.eval_expr_to_type(fn_name, &idx_expr, span).into();
                                let s = match &(idx_tv).kind {
                                    tvp!(TypeKind::Literal(ConstValue::String(s))) => {
                                        ConstValue::String(s.clone())
                                    }
                                    b => ConstValue::String(
                                        b.to_type().to_string().into_bytes().into_boxed_slice(),
                                    ),
                                };
                                match items_vec.iter().position(|p| p.0 == s) {
                                    Some(idx) => *items_vec[idx].1 = new_val,
                                    None => items_vec.push((s, Box::new(new_val))),
                                };
                                cur = Type::TypeTable(items_vec, mt.clone());
                            }
                            TypeKind::Tuple(items, rest) => {
                                let mut items_vec: Vec<Type> = items.to_vec();
                                let idx_tv: TypeValue =
                                    self.eval_expr_to_type(fn_name, &idx_expr, span).into();
                                if let tvp!(TypeKind::Literal(ConstValue::Int(i))) = &(idx_tv).kind
                                {
                                    let i = *i as usize;
                                    if i > items_vec.len() {
                                        self.err(fn_name, "index out of bounds", span);
                                        return;
                                    } else if i == items_vec.len() {
                                        items_vec.push(new_val);
                                    } else {
                                        items_vec[i] = new_val;
                                    }
                                    cur = Type::TypeTuple(items_vec, rest.clone());
                                } else {
                                    self.err(fn_name, "index must be integer literal", span);
                                    return;
                                }
                            }
                            _ => {
                                self.err(fn_name, "assignment target is not a tuple/array", span);
                                return;
                            }
                        };
                    }
                    PathSuffix::TypeArgs(..) => {
                        self.err(fn_name, "TypeArgs not allowed in assignment terminal", span);
                        return;
                    }
                }

                self.frames[idx].insert(root_key, (tv!(cur), true));
            }
        }
    }

    pub(crate) fn eval_type_access(
        &mut self,
        fn_name: &str,
        base: TypeValue,
        member: TypeValue,
        span: Span,
    ) -> Option<TypeValue> {
        let key = match &(member.untag()).kind {
            tvp!(TypeKind::Literal(key)) | TypeKind::Literal(key) => Some(key.clone()),
            _ => None,
        };
        if let Some(key) = key {
            match &(base.untag()).kind {
                TypeKind::Record(items, _) => {
                    if let Some((_, value)) = items.iter().find(|(k, _)| *k == key) {
                        return Some((**value).clone());
                    }
                }
                TypeKind::Table(_, Some(value), _) => return Some((**value).clone()),
                TypeKind::Array(Some(inner)) => {
                    if matches!(key, ConstValue::Int(_)) {
                        return Some((**inner).clone());
                    }
                }
                TypeKind::Tuple(items, _) => {
                    if let ConstValue::Int(index) = key {
                        let at = if index < 0 {
                            (items.len() as i64 + index).max(0)
                        } else {
                            index
                        };
                        if let Ok(at) = usize::try_from(at)
                            && let Some(value) = items.get(at)
                        {
                            return Some(value.clone());
                        }
                    }
                }
                _ => {}
            }
        }
        let b = base.to_type();
        let m = member.to_type();

        let found = Self::type_access_inner(self, &b, &m)
            // The tail of a recursive type points back at the type itself, so
            // reading through it lands on the back edge. Putting the recursive
            // type back is what makes `LList(int)[1][1]` the tail again instead
            // of a placeholder that nothing else can read.
            .map(|v| tv!(substitute_back_edges(&v.to_type(), &self.rec_back)));
        if found.is_none() {
            self.err(fn_name, "unsupported access expression", span);
        }
        found
    }

    fn type_access_inner(ctx: &mut EvalCtx, b: &Type, m: &Type) -> Option<TypeValue> {
        if let TypeKind::Recursive(inner) = &(b).kind {
            // A field read off the recursive table is read from the table
            // inside, with `Self` standing for the recursive type itself.
            let found = Self::type_access_inner(ctx, inner, m)?;
            return Some(tv!(substitute_self(&found.to_type(), b)));
        }
        if let TypeKind::Union(us) = &(b).kind {
            return us.iter().find_map(|u| Self::type_access_inner(ctx, u, m));
        }
        match (&b.kind, &m.kind) {
            (TypeKind::Any, _) => Some(tv!(Type::Any)),
            (TypeKind::Record(items, _), TypeKind::Literal(key)) => items
                .iter()
                .find(|(k, _)| *k == *key)
                .map(|(_, v)| tv!(*v.clone())),
            (TypeKind::Tuple(items, rest), TypeKind::Literal(ConstValue::Int(idx))) => {
                // the runtime counts a negative index back from the tail, and a
                // far negative one lands on the first member
                let at = if *idx < 0 {
                    (items.len() as i64 + *idx).max(0)
                } else {
                    *idx
                };
                usize::try_from(at).ok().and_then(|i| {
                    items
                        .get(i)
                        .cloned()
                        .or_else(|| rest.as_deref().cloned())
                        .map(tv)
                })
            }
            // An array of types is read by position, the same way a tuple is.
            // Every position has the same type and the length is not part of the
            // type, so any position answers with the element.
            (TypeKind::Array(Some(inner)), TypeKind::Literal(ConstValue::Int(_))) => {
                Some(tv!(*inner.clone()))
            }
            (
                TypeKind::Enum {
                    id,
                    name: ename,
                    args,
                    module,
                    ..
                },
                TypeKind::Literal(ConstValue::String(key)),
            ) => {
                // An enum value table's variants. The enum's `module` says which
                // analysis owns `id`, so a variant reached through `require` reads
                // the declaring module's variant table, not the importer's.
                let en = match module {
                    Some(mkey) => ctx
                        .modules
                        .and_then(|ms| ms.get(mkey))
                        .and_then(|m| m.analysis.enums.get(*id)),
                    None => ctx.enums.get(*id),
                }?;
                let variant = en.variants.iter().find(|v| v.name.as_bytes() == &**key)?;
                let value = DukaType::new(TypeKind::Enum {
                    id: *id,
                    name: ename.clone(),
                    args: args.clone(),
                    module: module.clone(),
                    variant: Some(variant.name.clone()),
                });
                match &variant.params {
                    None => Some(tv!(value)),
                    Some(params) => Some(tv!(Type::Function(Some(FunctionType {
                        params: params.iter().map(|p| ctx.eval_type(p).to_type()).collect(),
                        returns: [value].into(),
                        ..Default::default()
                    })))),
                }
            }
            (ty @ TypeKind::Object { .. }, TypeKind::Literal(ConstValue::String(key))) => {
                let members: Vec<_> = ctx
                    .object_class(&DukaType::new(ty.clone()))?
                    .members
                    .to_vec();
                let methods: Vec<_> = ctx
                    .object_class(&DukaType::new(ty.clone()))?
                    .methods
                    .to_vec();
                // `Self` in an object member or method means this class.
                let saved = ctx.self_ty.replace(tv!(DukaType::new(ty.clone())));
                let found = members
                    .iter()
                    .map(|v| (v.name.clone(), ctx.eval_type(&v.ty)))
                    .chain(methods.iter().map(|v| {
                        (
                            v.name.clone(),
                            tv!(Type::Function(Some(
                                crate::analyzer::typechecker::resolve_self_in_sig(
                                    &v.sig,
                                    &DukaType::new(ty.clone())
                                )
                            ))),
                        )
                    }))
                    .find_map(|i| (i.0.as_bytes() == &**key).then_some(i.1));
                ctx.self_ty = saved;
                found
            }
            _ => None,
        }
    }

    /// Builds a pattern predicate from its syntax. The integer/float choice
    /// follows the literal's own base, the same way a numeric bound in a
    /// type annotation does.
    fn build_pred(&mut self, p: &TypePatternDesc) -> Pred {
        let span = p.span();
        let mut eval_arg = |e: &Expr| -> Type {
            let v: TypeValue = self.eval_expr_to_type("annotation", e, e.1).into();
            v.to_type()
        };
        match p {
            TypePatternDesc::Compare(op, arg, _) => {
                let t = eval_arg(arg);
                num_pred(*op, &t)
            }
            TypePatternDesc::LenCompare(op, arg, _) => {
                let t = eval_arg(arg);
                Pred::Text(TextPred::Len(NumPred::cmp(*op, int_of(Some(&t)))))
            }
            TypePatternDesc::Call(name, args, _) => {
                let mut parts = Vec::with_capacity(args.len());
                for e in args.iter() {
                    parts.push(eval_arg(e));
                }
                match name.as_ref() {
                    cpar::PAT_REGEX => Pred::Text(TextPred::Regex(string_of(parts.first()))),
                    cpar::PAT_HAS => Pred::Text(TextPred::Has(string_of(parts.first()))),
                    cpar::PAT_STARTS => Pred::Text(TextPred::Starts(string_of(parts.first()))),
                    cpar::PAT_ENDS => Pred::Text(TextPred::Ends(string_of(parts.first()))),
                    cpar::PAT_LEN_GE => Pred::Text(TextPred::Len(NumPred::cmp(
                        CmpOp::Ge,
                        int_of(parts.first()),
                    ))),
                    cpar::PAT_LEN_LE => Pred::Text(TextPred::Len(NumPred::cmp(
                        CmpOp::Le,
                        int_of(parts.first()),
                    ))),
                    cpar::PAT_LEN_GT => Pred::Text(TextPred::Len(NumPred::cmp(
                        CmpOp::Gt,
                        int_of(parts.first()),
                    ))),
                    cpar::PAT_LEN_LT => Pred::Text(TextPred::Len(NumPred::cmp(
                        CmpOp::Lt,
                        int_of(parts.first()),
                    ))),
                    cpar::PAT_LEN_EQ => Pred::Text(TextPred::Len(NumPred::cmp(
                        CmpOp::Eq,
                        int_of(parts.first()),
                    ))),
                    cpar::PAT_GT => num_pred(CmpOp::Gt, parts.first().unwrap_or(&Type::Any)),
                    cpar::PAT_GE => num_pred(CmpOp::Ge, parts.first().unwrap_or(&Type::Any)),
                    cpar::PAT_LT => num_pred(CmpOp::Lt, parts.first().unwrap_or(&Type::Any)),
                    cpar::PAT_LE => num_pred(CmpOp::Le, parts.first().unwrap_or(&Type::Any)),
                    cpar::PAT_EQ => num_pred(CmpOp::Eq, parts.first().unwrap_or(&Type::Any)),
                    cpar::PAT_NE => num_pred(CmpOp::Ne, parts.first().unwrap_or(&Type::Any)),
                    cpar::PAT_RANGE => range_pred(parts.first(), parts.get(1), false),
                    _ => {
                        self.err(
                            "annotation",
                            format!(
                                "unknown pattern predicate {name}, expected {}",
                                cpar::TYPE_PATS
                                    .iter()
                                    .map(ToString::to_string)
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ),
                            span,
                        );
                        Pred::Int(NumPred::default())
                    }
                }
            }
            TypePatternDesc::And(a, b, _) => Pred::and(self.build_pred(a), self.build_pred(b)),
            TypePatternDesc::Or(a, b, _) => Pred::or(self.build_pred(a), self.build_pred(b)),
            TypePatternDesc::Not(inner, _) => Pred::not(self.build_pred(inner)),
            TypePatternDesc::Quant(q, inner, _) => {
                Pred::Quant(*q, Box::new(self.build_pred(inner)))
            }
            TypePatternDesc::Range(lo, hi, inclusive, _) => {
                let a = eval_arg(lo);
                let b = eval_arg(hi);
                range_pred(Some(&a), Some(&b), *inclusive)
            }
        }
    }

    /// A userdata named through a module: `userdata io.File` reads the same
    /// member that `io.File` does. The member tables are where a module keeps
    /// its types, so the path is read there rather than guessed from the name.
    fn qualified_userdata(
        &mut self,
        name: &crate::parser::ast::QualName,
        span: Span,
    ) -> Option<TypeValue> {
        let mut path = Path::Base((name.modules.first()?.to_string(), span));
        for module in name.modules.iter().skip(1) {
            path = Path::Chain(Box::new(path), PathSuffix::Dot((module.to_string(), span)));
        }
        path = Path::Chain(
            Box::new(path),
            PathSuffix::Dot((name.local().to_string(), span)),
        );
        let value = self.eval_path_to_type("annotation", &path, span)?;
        matches!(value.to_type().kind, TypeKind::UserData { .. }).then_some(value)
    }

    fn qualified_local(&self, kind: QualKind, local: &str, args: &[Type]) -> Option<TypeValue> {
        match &(kind) {
            QualKind::Enum => {
                if let Some(id) = self.enums.iter().position(|e| &*e.name == local) {
                    let e = &self.enums[id];
                    let a = if args.is_empty() {
                        vec![Type::Any; e.type_params.len()].into()
                    } else {
                        args.into()
                    };
                    return Some(tv!(DukaType::new(TypeKind::Enum {
                        id,
                        name: e.name.clone(),
                        args: a,
                        module: self.module.clone(),
                        variant: None,
                    })));
                }
                self.enums
                    .iter()
                    .enumerate()
                    .find(|(_, e)| e.variants.iter().any(|v| v.name.as_ref() == local))
                    .map(|(id, e)| {
                        let a = if args.is_empty() {
                            vec![Type::Any; e.type_params.len()].into()
                        } else {
                            args.into()
                        };
                        tv!(DukaType::new(TypeKind::Enum {
                            id,
                            name: e.name.clone(),
                            args: a,
                            module: self.module.clone(),
                            variant: Some(local.to_owned().into_boxed_str()),
                        }))
                    })
            }
            QualKind::Object => self
                .objects
                .iter()
                .position(|o| &*o.name == local)
                .map(|id| {
                    let o = &self.objects[id];
                    tv!(DukaType::new(TypeKind::Object {
                        id,
                        name: o.name.clone(),
                        base: o.base,
                        args: args.into(),
                        module: self.module.clone(),
                        mt: None,
                    }))
                }),
            QualKind::UserData => self.userdata_types.contains_key(local).then(|| {
                tv!(DukaType::new(TypeKind::UserData {
                    name: local.into(),
                    mt: None,
                }))
            }),
        }
    }

    pub(crate) fn eval_type(&mut self, ty: &TypeDesc) -> TypeValue {
        if let TypeDesc::Named(name, _) = ty
            && let Some(t) = self.lookup_frame(name)
        {
            return t;
        }
        if let TypeDesc::Named(name, _) = ty
            && let Some(t) = self.type_values.get(name)
        {
            return t.clone();
        }
        // `Self` is read before the hook: a table body in the middle of an
        // object annotation replaces it, so the innermost enclosing type wins.
        if let TypeDesc::SelfType(span) = ty {
            return match &self.self_ty {
                Some(t) => t.clone(),
                None => {
                    if self.report_errors {
                        self.diag(DukaSemanticError::SelfOutsideType, *span);
                    }
                    tv!(Type::Unknown)
                }
            };
        }
        if let Some(hook) = &mut self.hook
            && let Some(v) = hook(ty)
        {
            return v;
        }
        match &(ty) {
            // a general type-level expression, evaluated by this same
            // evaluator rather than by a second one
            TypeDesc::Expr(expr) => {
                if let Some(offender) = TypeLevelGate::first_offender(&expr) {
                    self.diag(DukaSemanticError::TypePositionUnsupported, offender);
                    return tv!(Type::Any);
                }
                self.eval_expr_to_type("annotation", &expr, expr.1).into()
            }
            // A standalone pattern is a bare predicate userdata. `&` later
            // attaches it to a base type and materializes `Type::Pattern`.
            TypeDesc::Pattern(pred, _) => pred_value(self.build_pred(&pred)),
            // `...Ts` read on its own is the pack that was collected into it
            TypeDesc::Splice(inner, _) => self.eval_type(&inner),
            // `Self` was answered above, before the hook: reaching here means
            // the match was asked for an arm rather than the evaluator.
            TypeDesc::SelfType(_) => tv!(Type::Unknown),
            // `type(expr)` is answered by the checker, which is what usually
            // asks: an annotation reaches here through a hook that has already
            // inferred the expression. The one place it does not is inside a
            // `type function` body, and there it stays the same quiet `any` as
            // any other name this evaluator cannot see. Refusing it would be
            // refusing a form the language does support, in the one position
            // where answering it is not yet defined rather than wrong.
            TypeDesc::TypeOf(..) => tv!(Type::Any),
            TypeDesc::AnyTypeKind(_) => tv!(Type::Any),
            TypeDesc::ShapeTypeKind(_, args, _) => {
                for arg in args.iter() {
                    let _ = self.eval_type(arg);
                }
                tv!(Type::Any)
            }
            TypeDesc::ConstLitKind(bound, _) => {
                if let Some(bound) = bound {
                    let _ = self.eval_type(&bound);
                }
                tv!(Type::Any)
            }
            TypeDesc::FnLit(params, body) => {
                for p in params.iter() {
                    if let TypeFnParam::Typed(_, t, _) = p {
                        let _ = self.eval_type(t);
                    }
                }
                if let Some(rt) = &body.2 {
                    for t in rt.tys.iter() {
                        let _ = self.eval_type(t);
                    }
                }
                let name = crate::analyzer::tyval::anon_closure_name(&params, &body, &self.frames);
                closure!(Box::new(TypeClosure::duka(
                    &name,
                    params.clone(),
                    body.clone(),
                    self.frames.clone(),
                )))
            }
            TypeDesc::NonNil(inner) => {
                let v = self.eval_type(&inner);
                let t = self.to_type(&v);
                tv!(t.nonnilable())
            }
            TypeDesc::Nilable(inner) => {
                let v = self.eval_type(&inner);
                let t = self.to_type(&v);
                tv!(t.nilable())
            }
            TypeDesc::Rec(inner) => {
                let v = self.eval_type(&inner);
                let t = self.to_type(&v);
                tv!(Type::Rec(Box::new(t)))
            }
            // An application is an expression now, so it is read by `NodeKind::Call` below
            // -- one implementation, which already reached a type function and
            // already knew how to apply a path to arguments. These two arms were a
            // second copy of that, one per spelling.
            //
            // Every one of these is a type constructor, so each value it takes
            // goes in as a `Type` and has to come out as the same thing. A type
            // function among them is interned rather than dropped, which is what
            // lets a record field or an array element hold one.
            TypeDesc::Array(e) => {
                DukaType::Array(e.as_deref().map(|e| Box::new(self.eval_type(e))))
            }
            TypeDesc::Table(k, v) => DukaType::Table(
                k.as_deref().map(|k| Box::new(self.eval_type(k))),
                v.as_deref().map(|v| Box::new(self.eval_type(v))),
                None,
            ),
            TypeDesc::Union(ts) => {
                // Keep the members as `TypeValue`s: a member can be a type
                // closure, and collapsing it here would turn it into an opaque
                // `Function(None)` that can no longer be applied.
                DukaType::Union(ts.iter().map(|t| self.eval_type(t)).collect())
            }
            TypeDesc::Function(ft) => {
                let ft = match ft.as_ref() {
                    Some(ft) => {
                        let mut params = Vec::with_capacity(ft.params.len());
                        for t in ft.params.iter() {
                            let v = self.eval_type(t);
                            params.push(self.to_type(&v));
                        }
                        let mut returns = Vec::with_capacity(ft.returns.len());
                        for t in ft.returns.iter() {
                            let v = self.eval_type(t);
                            returns.push(self.to_type(&v));
                        }
                        Some(FunctionType {
                            params: params.into(),
                            var_arg: ft.var_arg,
                            returns: returns.into(),
                            return_var_arg: if ft.return_var_arg {
                                Some(Box::new(
                                    ft.return_var_arg_bind
                                        .as_ref()
                                        .and_then(|(name, _)| Type::from_keyword(name.as_str()))
                                        .unwrap_or(Type::Any),
                                ))
                            } else {
                                None
                            },
                            effects: ft.effects,
                            return_var_arg_bind: ft.return_var_arg_bind.as_ref().and_then(
                                |(name, _)| {
                                    (!Type::from_keyword(name.as_str()).is_some())
                                        .then(|| name.as_str().into())
                                },
                            ),
                            ..Default::default()
                        })
                    }
                    None => None,
                };
                tv!(Type::Function(ft))
            }
            TypeDesc::TypeTuple(ts, rest) => {
                let mut items = Vec::with_capacity(ts.len());
                let mut tail: Option<Box<Type>> = rest.then(|| Box::new(Type::Any));
                let last = ts.len().saturating_sub(1);
                for (i, t) in ts.iter().enumerate() {
                    match &(t) {
                        // `...X` unpacks X: a tuple of types gives its members,
                        // and any other type is what every value past this point
                        // has -- `...int` is zero or more ints. Only the last
                        // position can be that open tail; earlier ones are one
                        // value each, which is what a middle splice has always
                        // been.
                        TypeDesc::Splice(inner, _) => {
                            let v = self.eval_type(&inner);
                            let spread = self.to_type(&v);
                            match &(spread).kind {
                                TypeKind::Tuple(list, inner_rest) => {
                                    items.extend(list.iter().cloned());
                                    if i == last {
                                        tail = inner_rest.clone();
                                    }
                                }
                                TypeKind::Array(Some(inner)) => {
                                    if i == last {
                                        tail = Some(inner.clone());
                                    } else {
                                        items.push(*(*inner).clone());
                                    }
                                }
                                TypeKind::Never => {}
                                other => {
                                    if i == last {
                                        tail = Some(Box::new(DukaType::new(other.clone())));
                                    } else {
                                        items.push(DukaType::new(other.clone()));
                                    }
                                }
                            }
                        }
                        other => {
                            let v = self.eval_type(other);
                            items.push(self.to_type(&v));
                        }
                    }
                }
                tv!(Type::TypeTuple(items, tail))
            }
            TypeDesc::TypeTable(ts) => {
                // The fields are evaluated with `Self` meaning the table being
                // built. A field that mentions it makes the table the recursive
                // type that `Self` stands for.
                let saved = self.self_ty.replace(DukaType::Param(self_marker()));
                let mut fields = Vec::with_capacity(ts.len());
                for f in ts.iter() {
                    let v = self.eval_type(&f.ty);
                    fields.push((
                        ConstValue::String(f.key.as_bytes().to_vec().into_boxed_slice()),
                        Box::new(v),
                    ));
                }
                self.self_ty = saved;
                let table = DukaType::TypeTable(fields, None);
                let probe = self.to_type(&table);
                if Self::mentions_self_marker(&probe) {
                    DukaType::Rec(Box::new(table))
                } else {
                    table
                }
            }
            TypeDesc::Generic(name, args, _) => {
                let args: Box<[TypeValue]> = args.iter().map(|a| self.eval_type(a)).collect();
                if let Some(sym) = self.viewer.lookup_anywhere(&name)
                    && let SymbolType::ObjectClass(id) = sym.symbol_type.clone()
                    && let Some(o) = self.objects.get(id)
                {
                    return tv!(DukaType::new(TypeKind::Object {
                        id,
                        name: o.name.clone(),
                        base: o.base,
                        args: args.iter().map(|a| self.to_type(a)).collect(),
                        module: self.module.clone(),
                        mt: None,
                    }));
                }
                if let Some(id) = self.enums.iter().position(|e| &*e.name == name.as_ref()) {
                    let e = &self.enums[id];
                    return tv!(DukaType::new(TypeKind::Enum {
                        id,
                        name: e.name.clone(),
                        args: args.iter().map(|a| self.to_type(a)).collect(),
                        module: self.module.clone(),
                        variant: None,
                    }));
                }
                tv!(Type::Any)
            }
            TypeDesc::Qualified(kind, name, args, span) => {
                let args: Box<[Type]> = args.iter().map(|a| self.eval_type(a).to_type()).collect();
                let mut found = if name.modules.is_empty() {
                    self.qualified_local(*kind, name.local(), &args)
                } else if name.modules.len() == 1
                    && let Some(base) = self.qualified_local(*kind, &name.modules[0], &args)
                {
                    match &(base.untag()).kind {
                        TypeKind::Ext(TypeLeaf::Final(DukaType {
                            kind:
                                TypeKind::Enum {
                                    id,
                                    name: en,
                                    args: a,
                                    module,
                                    ..
                                },
                            ..
                        })) => Some(tv!(DukaType::new(TypeKind::Enum {
                            id: *id,
                            name: en.clone(),
                            args: a.clone(),
                            module: module.clone(),
                            variant: Some(name.local().to_owned().into_boxed_str()),
                        }))),
                        _ => Some(base),
                    }
                } else {
                    let module_path = name.module_path();
                    let key = self.modules.and_then(|ms| {
                        let caller = self.source.name.path();
                        resolve_module_type(ms, &module_path, caller, self.provider?)
                            .map(|m| m.key.clone())
                    });
                    key.and_then(|k| {
                        let table = self.module_table(self.modules?.get(&k)?, *span);
                        let field = ConstValue::String(name.local().as_bytes().to_vec().into());
                        match &(table).kind {
                            TypeKind::Record(fields, _) => fields
                                .into_iter()
                                .find(|(fk, _)| *fk == field)
                                .map(|(_, v)| (**v).clone()),
                            _ => None,
                        }
                    })
                };
                if found.is_none() && *kind == QualKind::UserData {
                    found = self.qualified_userdata(name, *span);
                }
                match found {
                    Some(value) => value,
                    None => {
                        self.err(
                            "annotation",
                            format!("unknown {} '{}'", Self::kind_name(*kind), name),
                            *span,
                        );
                        tv!(Type::Any)
                    }
                }
            }
            TypeDesc::Named(name, span) => {
                if let Some(t) = self.lookup_frame(&name) {
                    return t;
                }
                if let Some(symbol) = self
                    .viewer
                    .lookup_type(&name)
                    .or_else(|| self.viewer.lookup_anywhere(&name))
                {
                    match &(symbol.symbol_type.clone()) {
                        SymbolType::TypeAlias(id) => match self.aliases.get(*id) {
                            Some((name, tv)) if self.alias_depth < 32 => {
                                if self.expanding_aliases.contains(&id) {
                                    // the definition is still being expanded:
                                    // this reference is the cycle itself
                                    self.diag(
                                        DukaSemanticError::CircularTypeAlias(name.clone()),
                                        *span,
                                    );
                                    return tv!(Type::Unknown);
                                }
                                self.expanding_aliases.push(*id);
                                self.alias_depth += 1;
                                let r = self.eval_type(tv);
                                self.alias_depth -= 1;
                                self.expanding_aliases.pop();
                                r
                            }
                            _ => tv!(Type::Any),
                        },
                        SymbolType::ObjectClass(id) => {
                            if let Some(o) = self.objects.get(*id) {
                                tv!(DukaType::new(TypeKind::Object {
                                    id: *id,
                                    name: o.name.clone(),
                                    base: o.base,
                                    args: Box::new([]),
                                    module: self.module.clone(),
                                    mt: None,
                                }))
                            } else {
                                tv!(Type::Any)
                            }
                        }
                        SymbolType::Enum(id) => {
                            if let Some(e) = self.enums.get(*id) {
                                tv!(DukaType::new(TypeKind::Enum {
                                    id: *id,
                                    name: e.name.clone(),
                                    args: vec![Type::Any; e.type_params.len()].into(),
                                    module: self.module.clone(),
                                    variant: None,
                                }))
                            } else {
                                tv!(Type::Any)
                            }
                        }
                        SymbolType::Constant(cv) => tv!(cv.type_of()),
                        SymbolType::TypeFunction(id) => {
                            if let Some(fn_def) = self.type_fns.get(*id) {
                                closure!(Box::new(TypeClosure::duka(
                                    &name,
                                    fn_def.params.clone(),
                                    fn_def.body.clone(),
                                    vec![],
                                )))
                            } else {
                                tv!(Type::Any)
                            }
                        }
                        SymbolType::InlineTypeFunction(id) => {
                            self.inline_value(&name, *id).unwrap_or_default()
                        }
                        SymbolType::TypeBuiltin => match self.type_values.get(name.as_ref()) {
                            Some(v) => v.clone(),
                            None => tv!(Type::Any),
                        },
                        // A name that holds a table of types is that table in a
                        // type position: a module is a table of what it
                        // provides, and some of what it provides is a type, so
                        // `io.File` reads the file type the module holds.
                        _ => match symbol.ty.as_deref().map(|t| &t.kind) {
                            Some(TypeKind::Record(..)) => {
                                tv!(symbol.ty.as_deref().cloned().unwrap())
                            }
                            _ => tv!(Type::Any),
                        },
                    }
                } else {
                    // A name that resolves to nothing answers `any` here on
                    // purpose. This evaluator is reached from speculative
                    // places with partial environments, where a name it cannot
                    // see is a parameter that has not been bound yet rather than
                    // a mistake, so it cannot tell the two apart. The checker
                    // can, and is where an unknown type name is reported.
                    tv!(Type::Any)
                }
            }
            TypeDesc::Pure(t) => tv!(t.clone()),
        }
    }

    pub(crate) fn call_type_fn(
        &mut self,
        name: &str,
        args: Box<[TypeValue]>,
        span: Span,
    ) -> TypeValue {
        let marks = self.arg_marks.take();
        // A name in the type namespace may stand for a value: every type context
        // builtin is one of these, a closure or a value, and so is anything else
        // declared there. Applying it is the same operation as applying a local
        // that holds one, so no branch here asks what kind of name it was.
        if let Some(value) = self.type_values.get(name).cloned() {
            return self.apply_value(name, value, args, span, marks);
        }
        let Some(symbol) = self.viewer.lookup_anywhere(name) else {
            self.err(name, "unknown type function", span);
            return tv!(Type::Any);
        };
        match &(symbol.symbol_type.clone()) {
            SymbolType::TypeFunction(id) => match self.type_fns.get(*id) {
                Some(fn_def) => {
                    let c =
                        TypeClosure::duka(name, fn_def.params.clone(), fn_def.body.clone(), vec![]);
                    self.apply_closure_with(&c, args, span, marks)
                }
                None => {
                    self.err(name, "type function body missing", span);
                    tv!(Type::Any)
                }
            },
            SymbolType::InlineTypeFunction(id) => {
                let value = self.inline_value(name, *id);
                match value.as_ref().map(|t| &t.kind) {
                    Some(closurep!(c)) => self.apply_closure_with(c, args, span, marks),
                    _ => {
                        self.err(name, "type function body missing", span);
                        tv!(Type::Any)
                    }
                }
            }
            SymbolType::TypeAlias(id) => {
                let Some((_, tv)) = self.aliases.get(*id) else {
                    self.err(name, "alias body missing", span);
                    return tv!(Type::Any);
                };
                let val = self.eval_type(tv);
                self.apply_value(name, val, args, span, marks)
            }
            _ => {
                self.err(name, "not a type function", span);
                tv!(Type::Any)
            }
        }
    }

    /// Applies what a name in the type namespace stands for. A closure is called;
    /// any other value is already the answer, so arguments have nothing to do.
    fn apply_value(
        &mut self,
        name: &str,
        value: TypeValue,
        args: Box<[TypeValue]>,
        span: Span,
        marks: Option<Box<[Range<usize>]>>,
    ) -> TypeValue {
        let value = value.untag().clone();
        let closures = self.closures_of_value(&value);
        if matches!(&(value).kind, TypeKind::Union(_)) && !closures.is_empty() && !args.is_empty() {
            // A union that mixes type functions with other types: applying it
            // applies each closure and keeps the other members in the answer.
            let mut items: Vec<TypeValue> = vec![];
            for c in closures {
                let r = self.apply_closure_with(&c, args.clone(), span, marks.clone());
                match &(r.untag().clone()).kind {
                    TypeKind::Union(inner) => items.extend(inner.iter().cloned()),
                    other => items.push(DukaType::new(other.clone())),
                }
            }
            if let TypeKind::Union(members) = &(value).kind {
                for m in members {
                    if self.closure_of_value(m).is_none() {
                        items.push(m.clone());
                    }
                }
            }
            return DukaType::Union(items.into());
        }
        match &(value).kind {
            closurep!(c) if !args.is_empty() || !c.params().is_empty() => {
                self.apply_closure_with(c, args, span, marks)
            }
            closurep!(_) => value,
            _ if args.is_empty() => value,
            _ => {
                self.err(name, "not a callable type function", span);
                tv!(Type::Any)
            }
        }
    }

    fn call_inline_closure(
        &mut self,
        name: &str,
        params: &[TypeFnParam],
        ret: &TypeDesc,
        captured: &[HashMap<Box<str>, (TypeValue, bool)>],
        args: Box<[TypeValue]>,
        span: Span,
    ) -> TypeValue {
        if self.evaluating_inline.contains(name) {
            self.recursive_inline = Some(name.into());
            return tv!(Type::Param(rec_marker(name)));
        }
        if self.fuel == 0 {
            self.err(name, "type function fuel exhausted", span);
            return tv!(Type::Any);
        }
        self.fuel -= 1;
        let Some(args) = self.fill_default_args(name, params, &args, span) else {
            return tv!(Type::Any);
        };
        let expected_arity = params
            .iter()
            .filter(|p| !matches!(p, TypeFnParam::Var(..)))
            .count();
        let mut frame = HashMap::new();
        for (param, arg) in params.iter().zip(args.iter()) {
            let pname = match param {
                TypeFnParam::Typed((n, _), _, _) => n,
                TypeFnParam::Name(n, _) | TypeFnParam::Kinded(n, _, _, _) => &n.0,
                TypeFnParam::Var(..) => continue,
            };
            frame.insert(pname.clone().into_boxed_str(), (arg.clone(), false));
        }
        if let Some(TypeFnParam::Var(_, Some((name, _)))) =
            params.iter().find(|p| matches!(p, TypeFnParam::Var(..)))
        {
            let left = args
                .iter()
                .skip(expected_arity)
                .map(|v| v.to_type())
                .collect();
            frame.insert(
                name.clone().into_boxed_str(),
                (tv!(Type::TypeTuple(left, None)), false),
            );
        }
        if params.iter().any(|p| matches!(p, TypeFnParam::Var(..))) {
            let left = args
                .iter()
                .skip(expected_arity)
                .map(|v| v.to_type())
                .collect();
            frame.insert("...".into(), (tv!(Type::TypeTuple(left, None)), false));
        }
        let saved_len = self.frames.len();
        for f in captured.iter() {
            self.frames.push(f.clone());
        }
        self.frames.push(frame);
        self.evaluating_inline.insert(name.into());
        self.depth += 1;
        let outer = std::mem::take(&mut self.provided);
        let rename = rename_map(params, &args);
        let start = self.contributed.borrow().len();
        let result = if self.depth >= MAX_DEPTH {
            self.err(
                name,
                format!("reached max recursion depth ({MAX_DEPTH})"),
                span,
            );
            tv!(Type::Any)
        } else {
            self.eval_type(ret)
        };
        let provided = std::mem::replace(&mut self.provided, outer);
        {
            let mut c = self.contributed.borrow_mut();
            c.extend(provided);
            rename_contributed(&mut c, start, &rename);
        }
        self.depth -= 1;
        self.frames.truncate(saved_len);
        self.evaluating_inline.remove(name);
        if self.recursive_inline.as_deref() == Some(name) {
            self.recursive_inline = None;
            let t = result.to_type();
            let marker = rec_marker(name);
            let back = Type::Rec(Box::new(t.clone()));
            self.rec_back.insert(marker.clone(), back.clone());
            let mut subst = HashMap::new();
            subst.insert(marker, back);
            tv!(substitute_params(&t, &subst))
        } else {
            result
        }
    }

    fn apply_closure(&mut self, c: &TypeClosure, args: Box<[TypeValue]>, span: Span) -> TypeValue {
        let marks = self.arg_marks.take();
        self.apply_closure_with(c, args, span, marks)
    }

    fn apply_closure_with(
        &mut self,
        c: &TypeClosure,
        args: Box<[TypeValue]>,
        span: Span,
        marks: Option<Box<[Range<usize>]>>,
    ) -> TypeValue {
        match c {
            TypeClosure::Rust { name, func } => self.call_rust(name, *func, args, span, marks),
            TypeClosure::Inline {
                name,
                params,
                ret,
                captured,
            } => self.call_inline_closure(name, params, ret, captured, args, span),
            TypeClosure::Duka {
                name,
                params,
                body,
                captured,
            } => self.apply(name, params, body, captured, args, span),
        }
    }

    fn apply(
        &mut self,
        name: &str,
        params: &[TypeFnParam],
        body: &FuncBody,
        captured: &[HashMap<Box<str>, (TypeValue, bool)>],
        args: Box<[TypeValue]>,
        span: Span,
    ) -> TypeValue {
        let fp = Self::fingerprint(name, &args, body);
        if let Some(marker) = self.rec_stack.get(&fp).cloned() {
            return tv!(Type::Param(marker));
        }
        // Fuel bounds one evaluation, not the lifetime of the context: an
        // annotation re-read at several positions must not run out because
        // earlier, unrelated calls spent the budget.
        if self.depth == 0 {
            self.fuel = MAX_FUEL;
        }
        let marker: Box<str> = rec_marker(name);
        self.rec_stack.insert(fp, marker.clone());
        let result = self.apply_inner(name, params, body, captured, args, span);
        self.rec_stack.remove(&fp);
        let ty = result.to_type();
        if Self::contains_rec_param(&ty) {
            // the placeholder the recursive call left behind stands for the
            // result of this call, so the result is a recursive type whose back
            // edge points at itself
            let back = Type::Rec(Box::new(ty.clone()));
            self.rec_back.insert(marker.clone(), back.clone());
            let mut subst = HashMap::new();
            subst.insert(marker, back);
            tv!(Type::Rec(Box::new(substitute_params(&ty, &subst))))
        } else {
            result
        }
    }

    fn apply_inner(
        &mut self,
        name: &str,
        params: &[TypeFnParam],
        body: &FuncBody,
        captured: &[HashMap<Box<str>, (TypeValue, bool)>],
        args: Box<[TypeValue]>,
        span: Span,
    ) -> TypeValue {
        // What this call's body provides belongs to this call. Keeping it apart
        // from the claims made while evaluating the body is what lets a
        // combinator inside the body drop a claim without dropping what was
        // explicitly provided.
        let outer = std::mem::take(&mut self.provided);
        let rename = rename_map(params, &args);
        let start = self.contributed.borrow().len();
        let result = self.apply_inner_body(name, params, body, captured, args, span);
        let provided = std::mem::replace(&mut self.provided, outer);
        {
            let mut c = self.contributed.borrow_mut();
            c.extend(provided);
            rename_contributed(&mut c, start, &rename);
        }
        result
    }

    fn apply_inner_body(
        &mut self,
        name: &str,
        params: &[TypeFnParam],
        body: &FuncBody,
        captured: &[HashMap<Box<str>, (TypeValue, bool)>],
        args: Box<[TypeValue]>,
        span: Span,
    ) -> TypeValue {
        let Some(args) = self.fill_default_args(name, params, &args, span) else {
            return tv!(Type::Any);
        };
        let fp = Self::fingerprint(name, &args, body);
        if let Some(&idx) = self.cache_fp.get(&fp) {
            let res = self.results.lock().unwrap_or_else(|e| e.into_inner())[idx]
                .2
                .clone();
            return match &(res).kind {
                taggedp! { ty, .. } => tagged(*(*ty).clone(), idx),
                tvp!(ty) => tagged(lift(&ty), idx),
                _ => tv!(Type::Any),
            };
        }
        if self.fuel == 0 {
            self.err(name, "type function fuel exhausted", span);
            return tv!(Type::Any);
        }
        self.fuel -= 1;
        let idx = {
            let mut cache = self.results.lock().unwrap_or_else(|e| e.into_inner());
            let i = cache.len();
            cache.push((name.into(), args.clone(), tv!(Type::Any)));
            i
        };

        if self.depth >= MAX_DEPTH {
            self.err(
                name,
                format!("reached max recursion depth ({MAX_DEPTH})"),
                span,
            );
            let tagged = tagged(lift(&Type::Any), idx);
            let mut cache = self.results.lock().unwrap_or_else(|e| e.into_inner());
            if idx < cache.len()
                && matches!(
                    &(cache[idx].2).kind,
                    TypeKind::Ext(TypeLeaf::Final(DukaType {
                        kind: TypeKind::Any,
                        ..
                    }))
                )
            {
                cache[idx].2 = tagged.clone();
            }
            return tagged;
        }
        let Some(frame) = self.bind_params(name, params, &args, span) else {
            return tv!(Type::Any);
        };
        let saved_len = self.frames.len();
        for f in captured.iter() {
            self.frames.push(f.clone());
        }
        self.frames.push(frame);
        self.depth += 1;
        self.call_span_stack.push(span);
        let mut current_name: Box<str> = name.into();
        let mut current_def: &FuncBody = body;
        let mut iters = 0;
        let result = loop {
            if self.fuel == 0 {
                self.err(&current_name, "type function fuel exhausted", span);
                break tv!(Type::Any);
            }
            self.fuel -= 1;
            iters += 1;
            if iters > MAX_ITERS {
                self.err(
                    &current_name,
                    format!("type function tail recursion exceeded max iterations ({MAX_ITERS})"),
                    span,
                );
                break tv!(Type::Any);
            }
            match self.eval_block(&current_name, &current_def.4) {
                Return::Value(v) => break v,
                Return::Break(Some(v)) => break v,
                Return::Tail(next_name, next_args, next_span) => {
                    let Some(symbol) = self.viewer.lookup_anywhere(&next_name) else {
                        break self.call_type_fn(&next_name, next_args, next_span);
                    };
                    let SymbolType::TypeFunction(next_id) = symbol.symbol_type.clone() else {
                        self.err(&next_name, "not a type function", next_span);
                        break tv!(Type::Any);
                    };
                    let Some(next_def) = self.type_fns.get(next_id) else {
                        self.err(&next_name, "type function body missing", next_span);
                        break tv!(Type::Any);
                    };
                    let Some(next_args_filled) =
                        self.fill_default_args(&next_name, &next_def.params, &next_args, next_span)
                    else {
                        break tv!(Type::Any);
                    };
                    let Some(next_frame) = self.bind_params(
                        &next_name,
                        &next_def.params,
                        &next_args_filled,
                        next_span,
                    ) else {
                        break tv!(Type::Any);
                    };
                    if let Some(top) = self.frames.last_mut() {
                        *top = next_frame;
                    }
                    current_name = next_name;
                    current_def = &next_def.body;
                }
                Return::Break(None) | Return::Continue | Return::None => {
                    break tv!(Type::Never);
                }
            }
        };
        if let Some(ret) = &body.2
            && ret.tys.iter().any(kind_spelling)
        {
            let mut bad: Option<String> = None;
            for ty in ret.tys.iter() {
                let kind = self.eval_kind_kctx(ty);
                if let Err(msg) = kind_accepts(&kind, &result) {
                    bad = Some(msg);
                    break;
                }
            }
            if let Some(msg) = bad {
                self.err(name, format!("return kind mismatch, {msg}"), span);
                while self.frames.len() > saved_len {
                    self.frames.pop();
                }
                self.call_span_stack.pop();
                self.depth -= 1;
                return tv!(Type::Any);
            }
        }
        while self.frames.len() > saved_len {
            self.frames.pop();
        }
        self.call_span_stack.pop();
        self.depth -= 1;
        if let constraintsp!(cs) = &(result).kind {
            let mut cache = self.results.lock().unwrap_or_else(|e| e.into_inner());
            if idx < cache.len() {
                cache[idx].2 = constraints!(cs.clone());
            }
            return constraints!(cs.clone());
        }
        let tagged = tagged(result, idx);
        let mut cache = self.results.lock().unwrap_or_else(|e| e.into_inner());
        if idx < cache.len()
            && matches!(
                &(cache[idx].2).kind,
                TypeKind::Ext(TypeLeaf::Final(DukaType {
                    kind: TypeKind::Any,
                    ..
                }))
            )
        {
            cache[idx].2 = tagged.clone();
        }
        drop(cache);
        tagged
    }

    fn contains_rec_param(ty: &Type) -> bool {
        match &(ty).kind {
            TypeKind::Param(p) => p.starts_with(REC_PARAM_PREFIX),
            TypeKind::Union(us) => us.iter().any(Self::contains_rec_param),
            TypeKind::Tuple(items, rest) => items
                .iter()
                .chain(rest.as_deref())
                .any(Self::contains_rec_param),
            TypeKind::Record(fields, _) => fields.iter().any(|(_, v)| Self::contains_rec_param(v)),
            TypeKind::Array(Some(inner)) => Self::contains_rec_param(inner),
            TypeKind::Table(k, v, mt) => {
                k.as_deref().is_some_and(Self::contains_rec_param)
                    || v.as_deref().is_some_and(Self::contains_rec_param)
                    || mt.as_deref().is_some_and(Self::contains_rec_param)
            }
            TypeKind::Recursive(inner) => Self::contains_rec_param(inner),
            TypeKind::Function(Some(ft)) => {
                ft.params.iter().any(Self::contains_rec_param)
                    || ft.returns.iter().any(Self::contains_rec_param)
            }
            TypeKind::Object { args, .. } => args.iter().any(Self::contains_rec_param),
            _ => false,
        }
    }

    /// Whether a type mentions the `Self` of the table being read.
    ///
    /// A nested `Rec` binds its own `Self`, so this stops at one: an outer
    /// table must not become recursive just because a field holds a table that
    /// is.
    fn mentions_self_marker(ty: &Type) -> bool {
        match &(ty).kind {
            TypeKind::Param(p) => &**p == SELF_MARKER,
            TypeKind::Union(us) => us.iter().any(Self::mentions_self_marker),
            TypeKind::Tuple(items, rest) => items
                .iter()
                .chain(rest.as_deref())
                .any(Self::mentions_self_marker),
            TypeKind::Record(fields, mt) => {
                fields.iter().any(|(_, v)| Self::mentions_self_marker(v))
                    || mt.as_deref().is_some_and(Self::mentions_self_marker)
            }
            TypeKind::Array(Some(inner)) => Self::mentions_self_marker(inner),
            TypeKind::Table(k, v, mt) => {
                k.as_deref().is_some_and(Self::mentions_self_marker)
                    || v.as_deref().is_some_and(Self::mentions_self_marker)
                    || mt.as_deref().is_some_and(Self::mentions_self_marker)
            }
            TypeKind::Function(Some(ft)) => {
                ft.params
                    .iter()
                    .chain(ft.returns.iter())
                    .any(Self::mentions_self_marker)
                    || ft.type_vars.iter().any(|v| {
                        v.bound.as_deref().is_some_and(Self::mentions_self_marker)
                            || v.default.as_deref().is_some_and(Self::mentions_self_marker)
                    })
            }
            TypeKind::Object { args, mt, .. } => {
                args.iter().any(Self::mentions_self_marker)
                    || mt.as_deref().is_some_and(Self::mentions_self_marker)
            }
            // A nested recursion is its own boundary.
            TypeKind::Recursive(_) => false,
            _ => false,
        }
    }

    fn call_rust(
        &mut self,
        name: &str,
        func: TypeFunctionBuiltin,
        args: Box<[TypeValue]>,
        span: Span,
        marks: Option<Box<[Range<usize>]>>,
    ) -> TypeValue {
        // A builtin receives the type-context values as they are. A type
        // function is a value and its body belongs in the context; collapsing
        // here would replace it with a bare function type before the builtin
        // could use it (for example a `__mul` stored in a metatable).
        let args: Box<[TypeValue]> = args;
        let answer = {
            let mut env = TypeNativeApi::new(
                &self.contributed,
                &mut self.provided,
                marks.as_deref(),
                self.objects,
                self.enums,
                self.modules,
            );
            func.call(&mut env, args.clone())
        };
        match answer {
            Err(msg) => {
                self.err(name, format!("builtin type function error: {msg}"), span);
                tv!(Type::Any)
            }
            Ok((result, constraints)) => {
                // What this call guarantees, on top of the value. The subject of
                // each is the argument position of *this* call, so the flow can
                // bind it to the name that argument was written as. It was
                // computed with the value, not after it.
                let start = self.contributed.borrow().len();
                self.contributed.borrow_mut().extend(constraints);
                {
                    let mut c = self.contributed.borrow_mut();
                    name_what_was_named(&mut c[start..], &args);
                }
                self.results
                    .lock()
                    .unwrap()
                    .push((name.into(), args, result.clone()));
                result
            }
        }
    }

    /// # In Kind Context!
    fn eval_kind_kctx(&mut self, desc: &TypeDesc) -> Kind<NoExt> {
        match desc {
            TypeDesc::AnyTypeKind(_) => Kind::AnyType,
            TypeDesc::ShapeTypeKind(shape, args, _) => {
                let args: Box<[Kind<NoExt>]> =
                    args.iter().map(|a| self.eval_kind_kctx(a)).collect();
                Kind::Shape(*shape, args)
            }
            TypeDesc::ConstLitKind(bound, _) => Kind::LiteralType(match bound {
                Some(b) => self.eval_type(b).to_type().into(),
                None => Type::Any.into(),
            }),
            TypeDesc::Union(members) => {
                Kind::Either(members.iter().map(|m| self.eval_kind_kctx(m)).collect())
            }
            TypeDesc::FnLit(params, body) => {
                let param_kinds = params
                    .iter()
                    .map(|p| {
                        p.source()
                            .map(|s| self.eval_kind_kctx(s))
                            .unwrap_or(Kind::AnyType)
                    })
                    .collect();
                let returns = body
                    .2
                    .as_ref()
                    .map(|r| {
                        r.tys
                            .iter()
                            .map(|t| self.eval_kind_kctx(t))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_else(|| {
                        let ty = body.4.0.first().map_or(Type::Any, |stmt| match &stmt.0 {
                            NodeKind::Return(vals, _) => {
                                vals.first().map_or(Type::Any, |v| match &v.0 {
                                    NodeKind::TypeLit(t) => self.eval_type(t).to_type(),
                                    _ => Type::Any,
                                })
                            }
                            _ => Type::Any,
                        });
                        vec![Kind::OfType(ty.into())]
                    });
                Kind::TypeFn(Some(Box::new(duka_shared::dtype::FunctionKind {
                    params: param_kinds,
                    returns: returns.into(),
                })))
            }
            TypeDesc::Function(Some(sig)) => {
                let kind_members = sig
                    .params
                    .iter()
                    .chain(sig.returns.iter())
                    .any(kind_spelling);
                if kind_members {
                    Kind::TypeFn(Some(Box::new(duka_shared::dtype::FunctionKind {
                        params: sig.params.iter().map(|p| self.eval_kind_kctx(p)).collect(),
                        returns: sig.returns.iter().map(|r| self.eval_kind_kctx(r)).collect(),
                    })))
                } else {
                    let ty = self.eval_type(desc).to_type();
                    self.kind_of_type_kctx(ty)
                }
            }
            TypeDesc::Pure(ty) => self.kind_of_type_kctx(ty.clone()),
            _ => {
                let ty = self.eval_type(desc).to_type();
                self.kind_of_type_kctx(ty)
            }
        }
    }

    /// # In Kind Context!
    fn kind_of_type_kctx(&mut self, ty: Type) -> Kind<NoExt> {
        match &(ty).kind {
            TypeKind::Any | TypeKind::Unknown => Kind::AnyType,
            t => Kind::OfType(DukaType::new(t.clone())),
        }
    }

    fn fill_default_args(
        &mut self,
        fn_name: &str,
        params: &[TypeFnParam],
        args: &[TypeValue],
        span: Span,
    ) -> Option<Box<[TypeValue]>> {
        let fixed = params
            .iter()
            .filter(|p| !matches!(p, TypeFnParam::Var(..)))
            .count();
        let open = fixed != params.len();
        let required = params
            .iter()
            .take(fixed)
            .filter(|p| p.default().is_none())
            .count();
        if args.len() < required || (!open && args.len() > fixed) {
            self.err(
                fn_name,
                format!("expected {required} arguments, got {}", args.len()),
                span,
            );
            return None;
        }
        if args.len() >= fixed {
            return Some(args.to_vec().into_boxed_slice());
        }
        let mut expanded = args.to_vec();
        let mut frame = HashMap::new();
        for (param, arg) in params.iter().take(args.len()).zip(args.iter()) {
            if let Some(name) = param.name() {
                frame.insert(name.0.clone().into_boxed_str(), (arg.clone(), false));
            }
        }
        let saved_len = self.frames.len();
        self.frames.push(frame);
        let mut ok = true;
        for index in args.len()..fixed {
            let param = &params[index];
            let Some(default) = param.default() else {
                ok = false;
                break;
            };
            let value = self.eval_type(default);
            if let Some(name) = param.name()
                && let Some(top) = self.frames.last_mut()
            {
                top.insert(name.0.clone().into_boxed_str(), (value.clone(), false));
            }
            expanded.push(value);
        }
        self.frames.truncate(saved_len);
        if !ok {
            self.err(
                fn_name,
                format!("expected {required} arguments, got {}", args.len()),
                span,
            );
            return None;
        }
        Some(expanded.into_boxed_slice())
    }

    fn bind_params(
        &mut self,
        fn_name: &str,
        params: &[TypeFnParam],
        args: &[TypeValue],
        span: Span,
    ) -> Option<HashMap<Box<str>, (TypeValue, bool)>> {
        // the rest parameter takes whatever is left, so the count that has to
        // line up is the count of the parameters before it
        let fixed = params
            .iter()
            .filter(|p| !matches!(p, TypeFnParam::Var(..)))
            .count();
        let open = fixed != params.len();
        if args.len() < fixed || (!open && args.len() != fixed) {
            self.err(
                fn_name,
                format!("expected {fixed} arguments, got {}", args.len()),
                span,
            );
            return None;
        }
        let mut frame = HashMap::new();
        for (param, arg) in params.iter().zip(args.iter()) {
            if let Some(name) = param.name() {
                frame.insert(name.0.clone().into_boxed_str(), (arg.clone(), false));
            }
        }
        // a pack is sugar for the array that holds the arguments that were left
        if let Some(TypeFnParam::Var(_, Some((name, _)))) =
            params.iter().find(|p| matches!(p, TypeFnParam::Var(..)))
        {
            let left = args.iter().skip(fixed).map(|v| v.to_type()).collect();
            frame.insert(
                name.clone().into_boxed_str(),
                (tv!(Type::TypeTuple(left, None)), false),
            );
        } else if params.iter().any(|p| matches!(p, TypeFnParam::Var(..))) {
            let left = args.iter().skip(fixed).map(|v| v.to_type()).collect();
            frame.insert("...".into(), (tv!(Type::TypeTuple(left, None)), false));
        }
        self.frames.push(frame.clone());
        for (param, arg) in params.iter().zip(args.iter()) {
            let verdict = match param.source() {
                Some(source) => kind_accepts(&self.eval_kind_kctx(source), arg),
                None => Ok(()),
            };
            if let Err(msg) = verdict {
                let name = param.name().map(|n| n.0.as_str()).unwrap_or("...");
                self.frames.pop();
                self.err(
                    fn_name,
                    format!("argument {name} has invalid kind, {msg}"),
                    span,
                );
                return None;
            }
        }
        self.frames.pop();
        Some(frame)
    }

    fn eval_block(
        &mut self,
        fn_name: &str,
        block: &crate::parser::ast::Block,
    ) -> Return<TypeValue> {
        macro_rules! expr_r {
            ($who: expr) => {
                match $who {
                    ExprReturn::Value(v) => v,
                    ExprReturn::Return(v) => return Return::Value(v),
                }
            };
        }
        #[inline]
        fn r<T>(o: Option<T>) -> Return<T> {
            match o {
                Some(x) => Return::Value(x),
                None => Return::None,
            }
        }
        for stmt in &block.0 {
            let ret = match &(stmt.0) {
                NodeKind::Break(l, exprs, _) => {
                    if l.is_some() {
                        self.err(
                            fn_name,
                            "label for break isn't supported yet in type context",
                            stmt.1,
                        );
                    }
                    Return::Break(if !exprs.is_empty() {
                        let mut values = vec![];
                        for expr in exprs.iter() {
                            values.push(expr_r!(self.eval_expr_to_type(fn_name, expr, stmt.1)));
                        }
                        Some(if values.len() == 1 {
                            values.pop().unwrap_or_default()
                        } else {
                            DukaType::TypeTuple(values, None)
                        })
                    } else {
                        None
                    })
                }
                NodeKind::Continue(l) => {
                    if l.is_some() {
                        self.err(
                            fn_name,
                            "label for continue isn't supported yet in type context",
                            stmt.1,
                        );
                    }
                    Return::Continue
                }
                NodeKind::Return(exprs, _) => {
                    if exprs.len() == 1
                        && let Some((tail_name, tail_args, tail_span)) =
                            self.tailcall_target(&exprs[0])
                    {
                        let mut args = vec![];
                        for arg in tail_args.iter() {
                            args.push(expr_r!(self.eval_expr_to_type(fn_name, arg, arg.1)));
                        }
                        return Return::Tail(tail_name, args.into(), tail_span);
                    }
                    r(if !exprs.is_empty() {
                        let mut values = vec![];
                        for expr in exprs.iter() {
                            values.push(expr_r!(self.eval_expr_to_type(fn_name, expr, stmt.1)));
                        }
                        Some(if values.len() == 1 {
                            values.pop().unwrap_or_default()
                        } else {
                            DukaType::TypeTuple(values, None)
                        })
                    } else {
                        None
                    })
                }
                NodeKind::If(if_stmt) => self.eval_if(fn_name, &if_stmt),
                NodeKind::Match(m) => self.eval_match(fn_name, &m),
                NodeKind::TypeAlias((key, span), ty) => {
                    let ty = self.eval_type(&ty);
                    let Some(frame) = self.frames.last_mut() else {
                        self.err(fn_name, "no scope to declare a type alias", *span);
                        return Return::None;
                    };
                    frame.insert(key.0.0.clone().into_boxed_str(), (ty, false));
                    Return::None
                }
                NodeKind::Define(names, exprs, is_global, _) => {
                    if *is_global {
                        self.err(
                            fn_name,
                            "global declarations are not allowed in a type function",
                            stmt.1,
                        );
                        return Return::None;
                    }
                    if names.len() != 1 || exprs.len() != 1 {
                        self.err(
                            fn_name,
                            "a type local requires a single initializer",
                            stmt.1,
                        );
                        return Return::None;
                    }
                    let (name, _) = &names[0].0.0;
                    let ty = expr_r!(self.eval_expr_to_type(fn_name, &exprs[0], exprs[0].1));
                    let Some(frame) = self.frames.last_mut() else {
                        self.err(fn_name, "no scope to declare a type local", stmt.1);
                        return Return::None;
                    };
                    frame.insert(name.clone().into_boxed_str(), (ty, true));
                    Return::None
                }
                NodeKind::Assign(paths, exprs) => {
                    for (p, e) in paths.iter().zip(exprs.iter()) {
                        self.eval_type_assign(fn_name, p, e, p.get_span())
                    }
                    Return::None
                }
                NodeKind::While(cond, body, ..) => {
                    let mut iters = 0;
                    while self.eval_cond(fn_name, &cond) {
                        iters += 1;
                        if iters > MAX_ITERS {
                            self.err(
                                fn_name,
                                format!("type function loop exceeded max iterations ({MAX_ITERS})"),
                                stmt.1,
                            );
                            return Return::None;
                        }
                        match self.eval_block(fn_name, &body) {
                            Return::Break(_) => break,
                            Return::Value(v) => return Return::Value(v),
                            Return::Continue => continue,
                            Return::None => (),
                            Return::Tail(n, a, s) => return Return::Tail(n, a, s),
                        };
                    }
                    Return::None
                }
                NodeKind::ForNumeric(path, start, limit, step, body, ..) => {
                    let start_t = self.eval_expr_to_type(fn_name, &start, start.1).into();
                    let limit_t = self.eval_expr_to_type(fn_name, &limit, limit.1).into();
                    let step_t = match step {
                        Some(s) => self.eval_expr_to_type(fn_name, &s, s.1).into(),
                        None => tv!(Type::Literal(ConstValue::Int(1))),
                    };
                    let (Some(mut i), Some(stop), Some(inc)) = (
                        literal_num(&start_t),
                        literal_num(&limit_t),
                        literal_num(&step_t),
                    ) else {
                        self.err(
                            fn_name,
                            "numeric for in type function requires numeric literal bounds",
                            stmt.1,
                        );
                        return Return::None;
                    };
                    if inc == 0.0 {
                        self.err(fn_name, "numeric for step cannot be zero", stmt.1);
                        return Return::None;
                    }
                    let Path::Base((key, _)) = path else {
                        self.err(fn_name, "unsupported for target in type function", stmt.1);
                        return Return::None;
                    };
                    let mut iters = 0;
                    while (inc > 0.0 && i < stop) || (inc < 0.0 && i > stop) {
                        iters += 1;
                        if iters > MAX_ITERS {
                            self.err(
                                fn_name,
                                format!("type function loop exceeded max iterations ({MAX_ITERS})"),
                                stmt.1,
                            );
                            return Return::None;
                        }
                        self.frames.push(HashMap::from([(
                            key.clone().into_boxed_str(),
                            (tv!(Type::Literal(num_cv(i))), false),
                        )]));
                        let res = self.eval_block(fn_name, &body);
                        self.frames.pop();
                        match res {
                            Return::Break(_) => break,
                            Return::Value(v) => return Return::Value(v),
                            Return::Continue => continue,
                            Return::None => (),
                            Return::Tail(n, a, s) => return Return::Tail(n, a, s),
                        };
                        i += inc;
                    }
                    Return::None
                }
                NodeKind::ForGeneric(paths, exprs, body, ..) => {
                    if exprs.len() != 1 {
                        self.err(
                            fn_name,
                            "type function for-in only supports a single loop expression",
                            stmt.1,
                        );
                        return Return::None;
                    }
                    let Some(iter) = exprs.first() else {
                        return Return::None;
                    };
                    let iter_t: TypeValue = self.eval_expr_to_type(fn_name, iter, iter.1).into();
                    match &(iter_t).kind {
                        tvp!(TypeKind::Tuple(tuple, _)) => match paths.iter().as_slice() {
                            [Path::Base((val, _))] => {
                                for t in tuple {
                                    self.frames.push(HashMap::from([(
                                        val.clone().into_boxed_str(),
                                        (tv!(t.clone()), false),
                                    )]));
                                    let res = self.eval_block(fn_name, &body);
                                    self.frames.pop();
                                    match res {
                                        Return::Break(_) => break,
                                        Return::Value(v) => return Return::Value(v),
                                        Return::Continue => continue,
                                        Return::None => (),
                                        Return::Tail(n, a, s) => return Return::Tail(n, a, s),
                                    };
                                }
                            }
                            [Path::Base((key, _)), Path::Base((val, _))] => {
                                for (i, t) in tuple.into_iter().enumerate() {
                                    self.frames.push(HashMap::from([
                                        (
                                            key.clone().into_boxed_str(),
                                            (
                                                tv!(Type::Literal(ConstValue::Int(i as DukaInt,))),
                                                false,
                                            ),
                                        ),
                                        (val.clone().into_boxed_str(), (tv!(t.clone()), false)),
                                    ]));
                                    let res = self.eval_block(fn_name, &body);
                                    self.frames.pop();
                                    match res {
                                        Return::Break(_) => break,
                                        Return::Value(v) => return Return::Value(v),
                                        Return::Continue => continue,
                                        Return::None => (),
                                        Return::Tail(n, a, s) => return Return::Tail(n, a, s),
                                    };
                                }
                            }
                            _ => {
                                self.err(
                                    fn_name,
                                    "unsupported for-in target in type function",
                                    stmt.1,
                                );
                                return Return::None;
                            }
                        },
                        TypeKind::Ext(TypeLeaf::Final(
                            ty @ DukaType {
                                kind: TypeKind::Object { .. },
                                ..
                            },
                        )) => {
                            let Some(obj) = self.object_class(ty) else {
                                return Return::None;
                            };
                            let properties: Vec<_> = obj.members.to_vec();
                            let methods: Vec<_> = obj.methods.to_vec();
                            match paths.iter().as_slice() {
                                [Path::Base((key, _)), Path::Base((val, _))] => {
                                    // `Self` in this class's members means the
                                    // class, but only while those members are
                                    // read: the loop body is the surrounding
                                    // type function's, not the class's.
                                    let saved = self.self_ty.replace(tv!(ty.clone()));
                                    let entries: Vec<(Box<str>, TypeValue)> = properties
                                        .iter()
                                        .map(|i| (i.name.clone(), self.eval_type(&i.ty)))
                                        .chain(methods.iter().map(|i| {
                                            (
                                                i.name.clone(),
                                                tv!(Type::Function(Some(
                                                    crate::analyzer::typechecker::resolve_self_in_sig(
                                                        &i.sig, &ty
                                                    )
                                                ))),
                                            )
                                        }))
                                        .collect();
                                    self.self_ty = saved;
                                    for (k, v) in entries {
                                        self.frames.push(HashMap::from([
                                            (
                                                key.clone().into_boxed_str(),
                                                (
                                                    tv!(Type::Literal(ConstValue::String(
                                                        k.clone().into_boxed_bytes(),
                                                    ),)),
                                                    false,
                                                ),
                                            ),
                                            (val.clone().into_boxed_str(), (v, false)),
                                        ]));
                                        let res = self.eval_block(fn_name, &body);
                                        self.frames.pop();
                                        match res {
                                            Return::Break(_) => break,
                                            Return::Value(v) => return Return::Value(v),
                                            Return::Continue => continue,
                                            Return::None => (),
                                            Return::Tail(n, a, s) => return Return::Tail(n, a, s),
                                        };
                                    }
                                }
                                _ => {
                                    self.err(
                                        fn_name,
                                        "unsupported for-in target in type function",
                                        stmt.1,
                                    );
                                    return Return::None;
                                }
                            }
                        }
                        tvp!(TypeKind::Record(properties, _)) => match paths.iter().as_slice() {
                            [Path::Base((key, _)), Path::Base((val, _))] => {
                                for (k, v) in properties.into_iter() {
                                    self.frames.push(HashMap::from([
                                        (
                                            key.clone().into_boxed_str(),
                                            (tv!(Type::Literal(k.clone())), false),
                                        ),
                                        (val.clone().into_boxed_str(), (tv!((**v).clone()), false)),
                                    ]));
                                    let res = self.eval_block(fn_name, &body);
                                    self.frames.pop();
                                    match res {
                                        Return::Break(_) => break,
                                        Return::Value(v) => return Return::Value(v),
                                        Return::Continue => continue,
                                        Return::None => (),
                                        Return::Tail(n, a, s) => return Return::Tail(n, a, s),
                                    };
                                }
                            }
                            _ => {
                                self.err(
                                    fn_name,
                                    "unsupported for-in target in type function",
                                    stmt.1,
                                );
                                return Return::None;
                            }
                        },
                        _ => {
                            self.err(fn_name, "type cannot be iterated in type function", stmt.1);
                            return Return::None;
                        }
                    };
                    Return::None
                }
                NodeKind::Do(blk, ..) => {
                    self.frames.push(HashMap::new());
                    let res = self.eval_block(fn_name, &blk);
                    self.frames.pop();
                    if matches!(res, Return::Break(_)) {
                        Return::None // 拦截
                    } else {
                        res
                    }
                }
                NodeKind::Call(callee, call_args) => {
                    let mut arg_marks = Vec::with_capacity(call_args.len());
                    let tv_args: Box<[TypeValue]> = call_args
                        .iter()
                        .map(|a| {
                            let start = self.contributed.borrow().len();
                            let v = self.eval_expr_to_type(fn_name, a, a.1).into();
                            arg_marks.push(start..self.contributed.borrow().len());
                            v
                        })
                        .collect();
                    let callee_tv: TypeValue =
                        self.eval_expr_to_type(fn_name, &callee, stmt.1).into();
                    if let closurep!(c) = &(callee_tv.without_tag()).kind {
                        self.arg_marks = Some(arg_marks.into_boxed_slice());
                        let _ = self.apply_closure(c, tv_args, stmt.1);
                    }
                    Return::None
                }
                NodeKind::Expr(expr) => {
                    if let ExprReturn::Return(v) = self.eval_expr_to_type(fn_name, &expr, stmt.1) {
                        return Return::Value(v);
                    }
                    Return::None
                }
                _ => Return::None,
            };
            if !matches!(ret, Return::None) {
                return ret;
            }
        }
        Return::None
    }

    fn eval_if(
        &mut self,
        fn_name: &str,
        If(if_clause, else_ifs, else_clause): &If,
    ) -> Return<TypeValue> {
        if self.eval_cond(fn_name, &if_clause.1) {
            return self.eval_block(fn_name, &if_clause.0);
        }
        for clause in else_ifs.iter() {
            if self.eval_cond(fn_name, &clause.1) {
                return self.eval_block(fn_name, &clause.0);
            }
        }
        if let Some(else_b) = else_clause {
            return self.eval_block(fn_name, else_b);
        }
        Return::None
    }

    /// The closure a path names, if it names one. A parameter that was handed a
    /// type function is in a frame, and a type function reached through a module
    /// is a value the path reads, so both have to be asked before the name is
    /// treated as a plain call.
    fn lookup_path_closure(
        &mut self,
        fn_name: &str,
        path: &Path,
        span: Span,
    ) -> Option<Box<TypeClosure>> {
        if let Path::Base((name, _)) = path
            && let Some(found) = self.lookup_frame(name)
            && let Some(c) = self.closure_of_value(&found)
        {
            return Some(c);
        }
        match self.eval_path_to_type(fn_name, path, span) {
            Some(value) => match &value.kind {
                closurep!(c) => Some(c.clone()),
                _ => match &value.untag().kind {
                    closurep!(c) => Some(c.clone()),
                    _ => None,
                },
            },
            None => None,
        }
    }

    /// Whether a type-level value reads as true: `nil` and `false` do not,
    /// everything else does. This is the one place that reading is written down,
    /// so a `where` clause and the `if` beside it cannot disagree about what a
    /// value means.
    /// Whether a type-level value answers a requirement.
    ///
    /// Duka's own notion of truthiness: `nil` and `false` fail, everything else
    /// answers. A literal that came back from a type function arrives tagged
    /// with the id of the function that produced it, and a tag says nothing
    /// about the answer, so the tag comes off first.
    pub(crate) fn truth(value: &TypeValue) -> bool {
        let ty = value.as_type();
        match ty.map(|t| &t.kind) {
            Some(TypeKind::Literal(ConstValue::Nil))
            | Some(TypeKind::Nil)
            | Some(TypeKind::Never)
            | Some(TypeKind::Literal(ConstValue::Bool(false))) => false,
            Some(TypeKind::Literal(ConstValue::Bool(true))) => true,
            _ => true,
        }
    }

    fn eval_cond(&mut self, fn_name: &str, expr: &Expr) -> bool {
        let v: TypeValue = self.eval_expr_to_type(fn_name, expr, expr.1).into();
        Self::truth(&v)
    }

    fn eval_match(&mut self, fn_name: &str, m: &Match) -> Return<TypeValue> {
        let target: TypeValue = self.eval_expr_to_type(fn_name, m.0.as_ref(), m.0.1).into();
        for clause in m.1.iter() {
            let mut bindings = HashMap::new();
            if self.match_pattern(fn_name, &clause.0, &target, &mut bindings, m.0.1) {
                self.frames.push(bindings);
                let res = self.eval_block(fn_name, &clause.1);
                self.frames.pop();
                return res;
            }
        }
        if let Some(else_b) = &m.2 {
            return self.eval_block(fn_name, else_b);
        }
        Return::None
    }

    fn match_pattern(
        &mut self,
        fn_name: &str,
        pattern: &(PatternTerm, Option<Box<Expr>>),
        target: &TypeValue,
        bindings: &mut HashMap<Box<str>, (TypeValue, bool)>,
        span: Span,
    ) -> bool {
        (match &(pattern.0) {
            PatternTerm::Constant(expr) => {
                // A pattern like `"a"` is one value of `string`: it can match
                // whenever the subject may be that value, not only when its
                // type is exactly the literal. Reading it as equality dropped
                // the clause -- and the type it returns -- from every `match`
                // on a widened subject.
                let pattern = TypeValue::from(self.eval_expr_to_type(fn_name, &expr, expr.1));
                overlaps(&pattern.to_type(), &target.to_type())
            }
            PatternTerm::Bind((key, _), ty) => {
                let current = target.to_type();
                let bound = match ty {
                    Some(desc) => {
                        let want = self.eval_type(&desc).to_type();
                        // a bind that promises a type the subject cannot have
                        // cannot be reached
                        if !overlaps(&want, &current) {
                            return false;
                        }
                        // the narrower of the two is what the body can rely on
                        if current.accepts(&want) {
                            want
                        } else {
                            current
                        }
                    }
                    None => current,
                };
                bindings.insert(key.clone().into_boxed_str(), (tv(bound), false));
                true
            }
            PatternTerm::Not(a) => {
                !self.match_pattern(fn_name, &(*a.clone(), None), target, bindings, span)
            }
            // PatternTerm::Custom(keyword, params, subs) => match keyword.0.as_str() {
            //     csugar::REGEX_PAT => {
            //         let Some(pat_expr) = params.first() else {
            //             return false;
            //         };
            //         let Type::Literal(ConstValue::String(target_str)) = target.to_type() else {
            //             return false;
            //         };

            //         let Type::Literal(ConstValue::String(str)) = self
            //             .eval_expr_to_type(fn_name, pat_expr, pat_expr.1)
            //             .to_type()
            //         else {
            //             return false;
            //         };

            //         let Ok(pattern) = str::from_utf8(&str) else {
            //             return false;
            //         };
            //         let Ok(target) = str::from_utf8(&target_str) else {
            //             return false;
            //         };

            //         let compiled = match regex::compile(pattern) {
            //             Ok(k) => k,
            //             Err(e) => {
            //                 self.err(fn_name, e.to_string(), pat_expr.1);
            //                 return false;
            //             }
            //         };
            //         match regex::Runner::new(&compiled).search(target, 0) {
            //             Some(mat) => {
            //                 for (range, sub) in mat.captures.into_iter().zip(subs) {
            //                     if !self.match_pattern(
            //                         fn_name,
            //                         &(sub.clone(), None),
            //                         &tv!(Type::Literal(ConstValue::String(
            //                             target[range.0..range.1].as_bytes().into(),
            //                         ))),
            //                         bindings,
            //                         span,
            //                     ) {
            //                         return false;
            //                     }
            //                 }
            //                 true
            //             }
            //             None => false,
            //         }
            //     }
            //     _ => false,
            // },
            PatternTerm::Compound(a, b, op) => match op {
                PatternOp::And => {
                    self.match_pattern(fn_name, &(*a.clone(), None), target, bindings, span)
                        && self.match_pattern(fn_name, &(*b.clone(), None), target, bindings, span)
                }
                PatternOp::Or => {
                    self.match_pattern(fn_name, &(*a.clone(), None), target, bindings, span)
                        || self.match_pattern(fn_name, &(*b.clone(), None), target, bindings, span)
                }
                PatternOp::Xor => {
                    self.match_pattern(fn_name, &(*a.clone(), None), target, bindings, span)
                        ^ self.match_pattern(fn_name, &(*b.clone(), None), target, bindings, span)
                }
            },
            PatternTerm::Type((name, _), args) => {
                self.match_type_ctor(fn_name, &name, &args, target, bindings, span)
            }
            PatternTerm::Array(items) => {
                let tvp!(TypeKind::Tuple(types, _)) = &(target).kind else {
                    return false;
                };
                let width = |item: &PatternArrayTerm| match item {
                    PatternArrayTerm::Discard(count) => *count,
                    PatternArrayTerm::DiscardMany => 0,
                    PatternArrayTerm::Term(_) => 1,
                };
                // one `...` may sit between the fixed ends of the pattern
                let mut many_at = None;
                for (pos, item) in items.iter().enumerate() {
                    if matches!(item, PatternArrayTerm::DiscardMany) {
                        if many_at.is_some() {
                            self.err(fn_name, "invalid ... pattern", span);
                            return false;
                        }
                        many_at = Some(pos);
                    }
                }
                let head_end = many_at.unwrap_or(items.len());
                let head_w: usize = items[..head_end].iter().map(width).sum();
                let tail_w: usize = match many_at {
                    Some(pos) => items[pos + 1..].iter().map(width).sum(),
                    None => 0,
                };
                // without `...` the pattern asks for the whole tuple; with one it
                // asks for its fixed ends and lets `...` absorb the middle
                if types.len() < head_w + tail_w || (many_at.is_none() && types.len() != head_w) {
                    return false;
                }
                let mut head_i = 0usize;
                let mut tail_i = 0usize;
                for (pos, item) in items.iter().enumerate() {
                    let after_many = many_at.is_some_and(|m| pos > m);
                    let idx = if after_many {
                        types.len() - tail_w + tail_i
                    } else {
                        head_i
                    };
                    match item {
                        PatternArrayTerm::Discard(count) => {
                            if after_many {
                                tail_i += *count;
                            } else {
                                head_i += *count;
                            }
                        }
                        PatternArrayTerm::DiscardMany => {}
                        PatternArrayTerm::Term(t) => {
                            if !self.match_pattern(
                                fn_name,
                                &(t.clone(), None),
                                &tv!(types[idx].clone()),
                                bindings,
                                span,
                            ) {
                                return false;
                            }
                            if after_many {
                                tail_i += 1;
                            } else {
                                head_i += 1;
                            }
                        }
                    }
                }
                true
            }
            PatternTerm::Table(_) => {
                self.err(
                    fn_name,
                    "structural (table) matching in type functions is not yet supported",
                    span,
                );
                false
            }
            _ => false,
        }) && ({
            if let Some(g) = &pattern.1 {
                self.eval_cond(fn_name, g)
            } else {
                true
            }
        })
    }

    fn match_type_ctor(
        &mut self,
        fn_name: &str,
        name: &str,
        args: &[PatternTerm],
        target: &TypeValue,
        bindings: &mut HashMap<Box<str>, (TypeValue, bool)>,
        span: Span,
    ) -> bool {
        let (target_ty, tag_id) = match &(target).kind {
            tvp!(ty) => (ty.clone(), None),
            taggedp! { ty, id } => (ty.to_type(), Some(*id)),
            _ => return false,
        };
        if let Some(id) = tag_id {
            let entry = self
                .results
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(id)
                .cloned();
            if let Some((ctor, call_args, _)) = entry
                && ctor.as_ref() == name
            {
                for (i, pat) in args.iter().enumerate() {
                    let Some(orig) = call_args.get(i) else {
                        return false;
                    };
                    if !self.match_pattern(fn_name, &(pat.clone(), None), orig, bindings, span) {
                        return false;
                    }
                }
                return true;
            }
        }
        match (name, &target_ty.kind) {
            (ctype::ARR, TypeKind::Array(inner_t)) | (ctype::LIST, TypeKind::Array(inner_t)) => {
                if args.is_empty() {
                    return true;
                }
                if args.len() != 1 {
                    self.err(
                        fn_name,
                        format!("'{name}' pattern expects 0 or 1 arguments"),
                        span,
                    );
                    return false;
                }
                match inner_t.as_deref() {
                    Some(t) => self.match_pattern(
                        fn_name,
                        &(args[0].clone(), None),
                        &tv!(t.clone()),
                        bindings,
                        span,
                    ),
                    None => {
                        self.err(fn_name, "cannot structurally match an untyped list", span);
                        false
                    }
                }
            }
            (ctype::TAB, TypeKind::Table(k, v, _)) => {
                if args.is_empty() {
                    return true;
                }
                if args.len() != 2 {
                    self.err(
                        fn_name,
                        "'Table' pattern expects 0 or 2 arguments".to_string(),
                        span,
                    );
                    return false;
                }
                let (Some(k), Some(v)) = (k.as_deref(), v.as_deref()) else {
                    self.err(fn_name, "cannot structurally match an untyped table", span);
                    return false;
                };
                self.match_pattern(
                    fn_name,
                    &(args[0].clone(), None),
                    &tv!(k.clone()),
                    bindings,
                    span,
                ) && self.match_pattern(
                    fn_name,
                    &(args[1].clone(), None),
                    &tv!(v.clone()),
                    bindings,
                    span,
                )
            }
            (ctype::FUN, TypeKind::Function(ft)) => {
                let (params, returns) = if let Some(ft) = ft {
                    (
                        tv!(Type::TypeTuple(ft.params.to_vec(), None)),
                        tv!(Type::TypeTuple(ft.returns.to_vec(), None)),
                    )
                } else {
                    (tv!(Type::Any), tv!(Type::Any))
                };
                self.match_pattern(fn_name, &(args[0].clone(), None), &params, bindings, span)
                    && self.match_pattern(
                        fn_name,
                        &(args[1].clone(), None),
                        &returns,
                        bindings,
                        span,
                    )
            }
            (ctype::OBJ, ty @ TypeKind::Object { .. }) => {
                let ty = DukaType::new(ty.clone());
                let Some(obj) = self.object_class(&ty) else {
                    return false;
                };
                let properties: Vec<_> = obj.members.to_vec();
                let methods: Vec<_> = obj.methods.to_vec();
                // `Self` in an object's members means the class they are read
                // off, so the table built for the pattern carries that meaning.
                let saved = self.self_ty.replace(tv!(ty.clone()));
                let inner: Vec<(ConstValue, Box<Type>)> = properties
                    .iter()
                    .map(|i| {
                        (
                            ConstValue::String(i.name.as_bytes().to_vec().into_boxed_slice()),
                            Box::new(self.eval_type(&i.ty).to_type()),
                        )
                    })
                    .chain(methods.iter().map(|i| {
                        (
                            ConstValue::String(i.name.as_bytes().to_vec().into_boxed_slice()),
                            Box::new(Type::Function(Some(
                                crate::analyzer::typechecker::resolve_self_in_sig(&i.sig, &ty),
                            ))),
                        )
                    }))
                    .collect();
                self.self_ty = saved;
                let props = tv!(Type::TypeTable(inner, None));
                self.match_pattern(fn_name, &(args[0].clone(), None), &props, bindings, span)
            }
            _ => false,
        }
    }

    fn tailcall_target<'b>(&self, expr: &'b Expr) -> Option<(Box<str>, &'b [Expr], Span)> {
        let NodeKind::Call(callee, args) = &expr.0 else {
            return None;
        };
        let NodeKind::Access(path) = &callee.0 else {
            return None;
        };
        let Path::Base((name, _)) = path.as_ref() else {
            return None;
        };
        let Some(symbol) = self.viewer.lookup_anywhere(name) else {
            return None;
        };
        if matches!(&symbol.symbol_type, SymbolType::TypeFunction(_)) {
            return Some((name.clone().into(), args, expr.1));
        }
        None
    }

    fn get_type_metamethod(&self, tab: &TypeValue, who: &str) -> Option<TypeClosure> {
        match &(tab.untag()).kind {
            TypeKind::Record(_, Some(mt)) => match &(mt.as_ref()).kind {
                TypeKind::Record(fields, _) => fields
                    .iter()
                    .find(|(k, _)| matches!(k, ConstValue::String(s) if &**s == who.as_bytes()))
                    .and_then(|(_, m)| self.closure_of_value(m).map(|v| *v)),
                _ => return None,
            },
            _ => return None,
        }
    }

    /// The left half of the binary protocol, with the left operand already
    /// evaluated. A protocol that needs the right operand evaluates it once and
    /// hands it back so the literal path can reuse it instead of reading the
    /// expression a second time -- a recursive call must not run twice.
    fn user_binary_left(
        &mut self,
        fn_name: &str,
        lhs: &TypeValue,
        right: &Expr,
        op: BinOp,
        span: Span,
    ) -> UserBinary {
        let eval_right = |me: &mut Self| -> TypeValue {
            me.eval_expr_to_type(fn_name, right, right.1).into()
        };
        if let TypeKind::Ext(TypeLeaf::UserData(d)) = &(lhs.untag()).kind {
            let rhs = eval_right(self);
            return match d.payload.binary(op, &rhs) {
                Some(v) => UserBinary::Done(v),
                None => UserBinary::Continue(Some(rhs)),
            };
        }
        if let Some((method, not)) = MetaMethod::from_binop(&op)
            && let TypeKind::Record(_, Some(_)) = &(lhs.untag().kind)
            && let Some(method) = self.get_type_metamethod(lhs, method.name())
        {
            let rhs = eval_right(self);
            let mut val = self.apply_closure_with(&method, [lhs.clone(), rhs].into(), span, None);

            if not && let TypeKind::Literal(ConstValue::Bool(b)) = &mut val.kind {
                *b = !*b;
            }

            return UserBinary::Done(val);
        }
        UserBinary::Continue(None)
    }

    /// The commutative half: a right operand that is userdata or a record with
    /// the metamethod answers for an operation whose left side did not.
    fn user_binary_right(
        &mut self,
        left: &TypeValue,
        right: &TypeValue,
        op: BinOp,
        span: Span,
    ) -> Option<TypeValue> {
        if !op.is_comm() {
            return None;
        }
        if let TypeKind::Ext(TypeLeaf::UserData(d)) = &(right.untag()).kind {
            return d.payload.binary(op, left);
        }
        if let Some((method, not)) = MetaMethod::from_binop(&op)
            && let TypeKind::Record(_, Some(_)) = &(right.untag().kind)
            && let Some(method) = self.get_type_metamethod(right, method.name())
        {
            let mut val =
                self.apply_closure_with(&method, [right.clone(), left.clone()].into(), span, None);
            if not && let TypeKind::Literal(ConstValue::Bool(b)) = &mut val.kind {
                *b = !*b;
            }
            return Some(val);
        }
        None
    }

    fn closure_of_value(&self, value: &TypeValue) -> Option<Box<TypeClosure>> {
        match &(value.untag()).kind {
            TypeKind::Ext(TypeLeaf::Closure(c)) => Some(c.clone()),
            _ => None,
        }
    }

    fn closures_of_value(&self, value: &TypeValue) -> Vec<Box<TypeClosure>> {
        match &(value.untag()).kind {
            TypeKind::Ext(TypeLeaf::Closure(c)) => vec![c.clone()],
            TypeKind::Union(items) => items
                .iter()
                .filter_map(|v| self.closure_of_value(v))
                .collect(),
            _ => vec![],
        }
    }

    fn unsupported(&mut self, fn_name: &str, span: Span) -> TypeValue {
        self.err(
            fn_name,
            "unsupported expression in type function body",
            span,
        );
        tv!(Type::Any)
    }

    fn eval_expr_to_type(
        &mut self,
        fn_name: &str,
        expr: &Expr,
        caller_span: Span,
    ) -> ExprReturn<TypeValue> {
        fn cmp(
            a: ConstValue,
            b: ConstValue,
            fi: fn(DukaInt, DukaInt) -> bool,
            ff: fn(DukaFloat, DukaFloat) -> bool,
        ) -> ConstValue {
            match (a, b) {
                (ConstValue::Float(a), ConstValue::Float(b)) => ConstValue::Bool(ff(a, b)),
                (ConstValue::Float(a), ConstValue::Int(b)) => {
                    ConstValue::Bool(ff(a, b as DukaFloat))
                }
                (ConstValue::Int(a), ConstValue::Float(b)) => {
                    ConstValue::Bool(ff(a as DukaFloat, b))
                }
                (ConstValue::Int(a), ConstValue::Int(b)) => ConstValue::Bool(fi(a, b)),
                _ => unreachable!(),
            }
        }
        #[inline]
        fn bcalc(a: DukaInt, b: DukaInt, f: fn(DukaInt, DukaInt) -> DukaInt) -> ConstValue {
            ConstValue::Int(f(a, b))
        }
        fn calc(
            a: ConstValue,
            b: ConstValue,
            fi: fn(DukaInt, DukaInt) -> DukaInt,
            ff: fn(DukaFloat, DukaFloat) -> DukaFloat,
        ) -> ConstValue {
            match (a, b) {
                (ConstValue::Float(a), ConstValue::Float(b)) => ConstValue::Float(ff(a, b)),
                (ConstValue::Float(a), ConstValue::Int(b)) => {
                    ConstValue::Float(ff(a, b as DukaFloat))
                }
                (ConstValue::Int(a), ConstValue::Float(b)) => {
                    ConstValue::Float(ff(a as DukaFloat, b))
                }
                (ConstValue::Int(a), ConstValue::Int(b)) => ConstValue::Int(fi(a, b)),
                _ => unreachable!(),
            }
        }

        ExprReturn::Value(match &(expr.0) {
            NodeKind::Table(fields) => {
                let r = fields
                    .iter()
                    .map(|f| match f {
                        Field::KeyValue(Node(_, span), ..) | Field::Value(Node(_, span)) => Err((
                            "key-value and value are not supported for typed table",
                            span,
                        )),
                        Field::NameValue(n, v, _) => Ok((
                            ConstValue::String(n.0.as_bytes().to_vec().into_boxed_slice()),
                            self.eval_expr_to_type(fn_name, v, caller_span),
                        )),
                    })
                    .collect::<Result<Vec<_>, _>>();
                match r {
                    Ok(k) => DukaType::TypeTable(
                        k.into_iter()
                            .map(|(k, v)| (k, Box::new(TypeValue::from(v))))
                            .collect(),
                        None,
                    ),
                    Err(e) => {
                        self.err(fn_name, e.0, *e.1);
                        tv!(Type::Any)
                    }
                }
            }
            NodeKind::Array(items) => {
                let mut out: Vec<TypeValue> = vec![];
                for i in items.iter() {
                    let v = self.eval_expr_to_type(fn_name, i, caller_span);
                    if matches!(i.0, NodeKind::VarArg)
                        && let ExprReturn::Value(inner_v) = &v
                        && let TypeKind::Tuple(inner, _) = &(inner_v.untag()).kind
                    {
                        out.extend(inner.iter().cloned());
                        continue;
                    }
                    out.push(TypeValue::from(v));
                }
                DukaType::TypeTuple(out, None)
            }
            NodeKind::VarArg => self
                .find_frame("...")
                .and_then(|idx| self.frames[idx].get("...").map(|(v, _)| v.clone()))
                .unwrap_or_else(|| tv!(Type::TypeTuple(vec![], None))),
            NodeKind::If(ifb) => match self.eval_if(fn_name, &ifb) {
                Return::Value(v) => v,
                Return::Tail(name, args, span) => self.call_type_fn(&name, args, span),
                _ => tv!(Type::Never),
            },
            NodeKind::Unary(who, op) => {
                let ty: TypeValue = self.eval_expr_to_type(fn_name, &who, caller_span).into();
                // A pattern (like unit) has its own unary algebra for `not`.
                if let TypeKind::Ext(TypeLeaf::UserData(d)) = &(ty.untag()).kind
                    && let Some(v) = d.payload.unary(op.clone())
                {
                    return ExprReturn::Value(v);
                }

                // then we only handle literal types

                let untagged = ty.without_tag();
                match (&untagged.kind, op) {
                    (tvp!(TypeKind::Literal(ConstValue::Int(n))), UnOp::BitNot) => {
                        tv!(Type::Literal(ConstValue::Int(!n)))
                    }
                    (tvp!(TypeKind::Literal(ConstValue::Bool(b))), UnOp::Not) => {
                        tv!(Type::Literal(ConstValue::Bool(!b)))
                    }
                    (tvp!(TypeKind::Literal(ConstValue::Int(i))), UnOp::Minus) => {
                        tv!(Type::Literal(ConstValue::Int(-i)))
                    }
                    (tvp!(TypeKind::Literal(ConstValue::Float(f))), UnOp::Minus) => {
                        tv!(Type::Literal(ConstValue::Float(-f)))
                    }
                    (tvp!(TypeKind::Literal(ConstValue::String(s))), UnOp::Length) => {
                        tv!(Type::Literal(ConstValue::Int(s.len() as DukaInt)))
                    }
                    (tvp!(TypeKind::Record(l, _)), UnOp::Length) => {
                        tv!(Type::Literal(ConstValue::Int(l.len() as DukaInt)))
                    }
                    (tvp!(TypeKind::Tuple(l, _)), UnOp::Length) => {
                        tv!(Type::Literal(ConstValue::Int(l.len() as DukaInt)))
                    }
                    _ => self.unsupported(fn_name, caller_span),
                }
            }
            NodeKind::Do(bl, ..) => match self.eval_block(fn_name, &bl) {
                Return::Value(v) => return ExprReturn::Return(v),
                Return::Tail(name, args, span) => {
                    return ExprReturn::Return(self.call_type_fn(&name, args, span));
                }
                Return::Break(Some(v)) => v,
                Return::Break(None) => {
                    self.err(
                        fn_name,
                        "break in a do block must carry a value",
                        caller_span,
                    );
                    tv!(Type::Any)
                }
                _ => {
                    self.err(fn_name, "no type returned from this do block", caller_span);
                    tv!(Type::Any)
                }
            },
            NodeKind::Empty => tv!(Type::Never),
            // function closures are here
            NodeKind::TypeLit(ty) => self.eval_type(&ty),
            NodeKind::Literal(cv) => tv!(Type::Literal(cv.clone())),
            NodeKind::Access(path) => self
                .eval_path_to_type(fn_name, path.as_ref(), caller_span)
                .unwrap_or_default(),
            NodeKind::Call(callee, args) => {
                let mut arg_marks = Vec::with_capacity(args.len());
                let args: Box<[TypeValue]> = args
                    .iter()
                    .map(|a| {
                        let start = self.contributed.borrow().len();
                        let v = self.eval_expr_to_type(fn_name, a, a.1).into();
                        arg_marks.push(start..self.contributed.borrow().len());
                        v
                    })
                    .collect();
                // a path may reach a type function, or a parameter that holds
                // one, and the path is what says which
                let path = match &callee.0 {
                    NodeKind::Access(path) => path.as_ref(),
                    _ => {
                        // A callee that is not a path can still evaluate to a
                        // closure: `Make()(x)` where Make returns a type fn.
                        let value = self.eval_expr_to_type(fn_name, &callee, caller_span);
                        if let ExprReturn::Value(v) = value
                            && let Some(c) = self.closure_of_value(&v)
                        {
                            self.arg_marks = Some(arg_marks.into_boxed_slice());
                            return ExprReturn::Value(self.apply_closure(&c, args, caller_span));
                        }
                        self.err(
                            fn_name,
                            "unsupported callee, only a type function name",
                            caller_span,
                        );
                        return ExprReturn::Value(tv!(Type::Any));
                    }
                };
                // `RequireType` names a module rather than a type, so it is answered before
                // anything tries to look it up as one. It has to come first: the
                // closure lookup below evaluates the path to see whether it reaches
                // a closure, and that evaluation reports an unknown name it cannot
                // find -- so asking it about a name that was never a type reports a
                // type that does not exist.
                if let Path::Base((callee_name, _)) = path
                    && callee_name == ctype::REQUIRE
                {
                    return ExprReturn::Value(tv!(Type::Any));
                }
                // A parenthesized expression callee can evaluate to a closure returned by
                // another call, e.g. `(Make())(x)`. Read it before the general path walk.
                if let Path::Expr(inner) = path {
                    let value = self.eval_expr_to_type(fn_name, inner, caller_span);
                    if let ExprReturn::Value(v) = value
                        && let Some(c) = self.closure_of_value(&v)
                    {
                        self.arg_marks = Some(arg_marks.into_boxed_slice());
                        return ExprReturn::Value(self.apply_closure(&c, args, caller_span));
                    }
                }
                // A path applied to arguments is read with the arguments. This comes before the
                // closure lookup on purpose: that lookup evaluates the path to see
                // whether it reaches a closure, which is a different question, and
                // answering it first drops the arguments on the floor -- the
                // function is applied with none and its mismatch never reported.
                if !matches!(path, Path::Base(..)) {
                    let argv: Box<[TypeValue]> = args.clone();
                    if let Some(v) = self.eval_path_applied(
                        fn_name,
                        path,
                        (!argv.is_empty()).then_some(argv.as_ref()),
                        caller_span,
                    ) {
                        return ExprReturn::Value(v);
                    }
                    return ExprReturn::Value(tv!(Type::Any));
                }
                // A frame parameter can hold a union of type functions. That is
                // applied value-wise (each closure contributes an answer) rather
                // than through the single-closure path lookup below.
                if let Path::Base((name, _)) = path
                    && let Some(found) = self.lookup_frame(name)
                    && matches!(&(found.untag()).kind, TypeKind::Union(_))
                    && !self.closures_of_value(&found).is_empty()
                {
                    let marks = Some(arg_marks.into_boxed_slice());
                    self.arg_marks = marks.clone();
                    return ExprReturn::Value(self.apply_value(
                        name,
                        found,
                        args,
                        caller_span,
                        marks,
                    ));
                }
                if let Some(c) = self.lookup_path_closure(fn_name, path, caller_span) {
                    self.arg_marks = Some(arg_marks.into_boxed_slice());
                    return ExprReturn::Value(self.apply_closure(&c, args, caller_span));
                }
                // a bare name that is not a closure is still a named type
                // function, a builtin, or an alias
                if let Path::Base((callee_name, _)) = path {
                    let callee_name = callee_name.clone();
                    // left for the call itself to pick up: only a builtin can
                    // be a combinator, and only this argument list carries the
                    // marks of the operands that were handed to it
                    self.arg_marks = Some(arg_marks.into_boxed_slice());
                    return ExprReturn::Value(self.call_type_fn(&callee_name, args, caller_span));
                }
                self.err(
                    fn_name,
                    "unsupported callee, only a type function name",
                    caller_span,
                );
                tv!(Type::Any)
            }
            // The two short-circuiting connectives. A requirement reads as
            // `A and B`, and the short circuit is not an optimisation: it is the
            // only way to write a condition over something not known yet,
            // because the side that was not needed never has to be evaluable.
            //
            // The answer is a `bool` rather than a literal, so a requirement
            // that succeeded reads the same whether it produced `true` or
            // `false` itself.
            NodeKind::Binary(a, b, op @ (BinOp::And | BinOp::Or)) => {
                let raw_left: TypeValue = self.eval_expr_to_type(fn_name, &a, a.1).into();
                // A standalone pattern is userdata and composes through its
                // binary protocol; only then is the right side needed before
                // truthiness decides. Everything else short circuits, so the
                // side that is not needed is never evaluated.
                if let UserBinary::Done(v) =
                    self.user_binary_left(fn_name, &raw_left, &b, op.clone(), caller_span)
                {
                    return ExprReturn::Value(v);
                }

                // then we only handle boolean literal types

                let left = Self::truth(&raw_left);
                let short = match op {
                    BinOp::And => !left,
                    _ => left,
                };
                if short {
                    return ExprReturn::Value(tv!(Type::Literal(ConstValue::Bool(match op {
                        BinOp::And => false,
                        _ => true,
                    },))));
                }
                let right: TypeValue = self.eval_expr_to_type(fn_name, &b, b.1).into();
                tv!(Type::Literal(ConstValue::Bool(Self::truth(&right))))
            }
            // `xor` reads both sides by definition, so it cannot short circuit.
            NodeKind::Binary(a, b, BinOp::Xor) => {
                // `xor` reads both sides by definition, so a userdata operand
                // may compose before truthiness is compared.
                let left: TypeValue = self.eval_expr_to_type(fn_name, &a, a.1).into();
                let preset = match self.user_binary_left(
                    fn_name,
                    &left,
                    &b,
                    BinOp::Xor,
                    caller_span,
                ) {
                    UserBinary::Done(v) => return ExprReturn::Value(v),
                    UserBinary::Continue(rhs) => rhs,
                };
                let right: TypeValue = match preset {
                    Some(v) => v,
                    None => self.eval_expr_to_type(fn_name, &b, b.1).into(),
                };
                if let Some(v) = self.user_binary_right(&left, &right, BinOp::Xor, caller_span) {
                    return ExprReturn::Value(v);
                }
                let left = Self::truth(&left);
                let right = Self::truth(&right);
                tv!(Type::Literal(ConstValue::Bool(left != right)))
            }

            NodeKind::Binary(a, b, BinOp::Equal) => {
                let ta = TypeValue::from(self.eval_expr_to_type(fn_name, &a, a.1)).without_tag();
                let tb = TypeValue::from(self.eval_expr_to_type(fn_name, &b, b.1)).without_tag();
                tv!(Type::Literal(ConstValue::Bool(ta == tb)))
            }
            NodeKind::Binary(a, b, BinOp::NotEqual) => {
                let ta = TypeValue::from(self.eval_expr_to_type(fn_name, &a, a.1)).without_tag();
                let tb = TypeValue::from(self.eval_expr_to_type(fn_name, &b, b.1)).without_tag();
                tv!(Type::Literal(ConstValue::Bool(ta != tb)))
            }
            NodeKind::Binary(a, b, op) => {
                let left =
                    TypeValue::from(self.eval_expr_to_type(fn_name, &a, caller_span)).without_tag();
                let preset = match self.user_binary_left(
                    fn_name,
                    &left,
                    &b,
                    op.clone(),
                    caller_span,
                ) {
                    UserBinary::Done(v) => return ExprReturn::Value(v),
                    UserBinary::Continue(rhs) => rhs,
                };
                let right = match preset {
                    Some(v) => v,
                    None => TypeValue::from(self.eval_expr_to_type(fn_name, &b, caller_span))
                        .without_tag(),
                };

                if matches!(op, BinOp::BitAnd) {
                    for (base, pred) in [(&left, &right), (&right, &left)] {
                        if let Some(p) = as_pred(pred) {
                            let mut result = base.clone();
                            result.modifiers.push_mark(TypeMark::Pattern(p.clone()));
                            return ExprReturn::Value(result);
                        }
                    }
                }

                if let Some(val) = self.user_binary_right(&left, &right, op.clone(), caller_span) {
                    return ExprReturn::Value(val);
                }

                // then we only handle literal types

                let left_lit = left.to_type().literal_value().cloned();
                let right_lit = right.to_type().literal_value().cloned();
                let left_ok = left_lit.is_some();
                let right_ok = right_lit.is_some();
                if !left_ok || !right_ok {
                    if !left_ok && !right_ok {
                        // Both sides are still parameters, so the call did not
                        // give this body the concrete operands it needs.
                        self.err_at_call(fn_name, "neither operand is a concrete type");
                        return ExprReturn::Value(tv!(Type::Any));
                    }
                    let (span, related, msg, note) = match (left_ok, right_ok) {
                        (false, true) => (
                            a.1,
                            b.1,
                            "the left operand is not a concrete type",
                            "the right operand is written here",
                        ),
                        (true, false) => (
                            b.1,
                            a.1,
                            "the right operand is not a concrete type",
                            "the left operand is written here",
                        ),
                        _ => (
                            a.1,
                            b.1,
                            "neither operand is a concrete type",
                            "the other operand is written here",
                        ),
                    };
                    self.err_related(fn_name, msg, span, related, note);
                    return ExprReturn::Value(tv!(Type::Any));
                }
                let (Some(a), Some(b)) = (left_lit, right_lit) else {
                    unreachable!()
                };
                // an integer operation that cannot hold its answer reports the
                // failure instead of panicking on the way past it
                if let (ConstValue::Int(x), ConstValue::Int(y)) = (&a, &b) {
                    let failure = match op {
                        BinOp::Add => x.checked_add(*y).is_none().then_some("integer overflow"),
                        BinOp::Sub => x.checked_sub(*y).is_none().then_some("integer overflow"),
                        BinOp::Multiply => {
                            x.checked_mul(*y).is_none().then_some("integer overflow")
                        }
                        BinOp::Divide | BinOp::IDivide | BinOp::Mod => {
                            let fits = if matches!(op, BinOp::Mod) {
                                x.checked_rem(*y).is_some()
                            } else {
                                x.checked_div(*y).is_some()
                            };
                            if fits {
                                None
                            } else if *y == 0 {
                                Some("cannot divide by zero")
                            } else {
                                Some("integer overflow")
                            }
                        }
                        BinOp::ShiftL | BinOp::ShiftR => (!(0..i64::BITS as i64).contains(y))
                            .then_some("shift amount is out of range"),
                        _ => None,
                    };
                    if let Some(msg) = failure {
                        self.err(fn_name, msg, caller_span);
                        return ExprReturn::Value(tv!(Type::Any));
                    }
                }
                tv!(Type::Literal(match (a, b, op) {
                    (ConstValue::String(a), ConstValue::String(b), BinOp::Concat) => {
                        let c = [a, b].concat();
                        ConstValue::String(c.into_boxed_slice())
                    }
                    (a, b, BinOp::Concat) => {
                        ConstValue::String(format!("{}{}", a, b).into_bytes().into_boxed_slice())
                    }
                    (ConstValue::Int(a), ConstValue::Int(b), op) if op.is_bits() => match op {
                        BinOp::BitAnd => bcalc(a, b, BitAnd::bitand),
                        BinOp::BitXor => bcalc(a, b, BitXor::bitxor),
                        BinOp::BitOr => bcalc(a, b, BitOr::bitor),
                        BinOp::ShiftL => bcalc(a, b, Shl::shl),
                        BinOp::ShiftR => bcalc(a, b, Shr::shr),
                        _ => unreachable!(),
                    },
                    (
                        a @ ConstValue::Float(..) | a @ ConstValue::Int(..),
                        b @ ConstValue::Float(..) | b @ ConstValue::Int(..),
                        op,
                    ) => match op {
                        BinOp::Add => calc(a.clone(), b.clone(), Add::add, Add::add),
                        BinOp::Sub => calc(a.clone(), b.clone(), Sub::sub, Sub::sub),
                        BinOp::Multiply => calc(a.clone(), b.clone(), Mul::mul, Mul::mul),
                        BinOp::Divide => calc(a.clone(), b.clone(), Div::div, Div::div),
                        BinOp::IDivide => match (a, b) {
                            (ConstValue::Float(a), ConstValue::Float(b)) => {
                                ConstValue::Float(a.div(b))
                            }
                            (ConstValue::Float(a), ConstValue::Int(b)) => {
                                ConstValue::Int(a.div(b as DukaFloat) as DukaInt)
                            }
                            (ConstValue::Int(a), ConstValue::Float(b)) => {
                                ConstValue::Int((a as DukaFloat).div(b) as DukaInt)
                            }
                            (ConstValue::Int(a), ConstValue::Int(b)) => ConstValue::Int(a.div(b)),
                            _ => unreachable!(),
                        },
                        BinOp::Mod => calc(a.clone(), b.clone(), Rem::rem, Rem::rem),
                        BinOp::Less => cmp(a.clone(), b.clone(), |a, b| a < b, |a, b| a < b),
                        BinOp::LessEqual => cmp(a.clone(), b.clone(), |a, b| a <= b, |a, b| a <= b),
                        BinOp::Greater => cmp(a.clone(), b.clone(), |a, b| a > b, |a, b| a > b),
                        BinOp::GreaterEqual =>
                            cmp(a.clone(), b.clone(), |a, b| a >= b, |a, b| a >= b),
                        _ => return ExprReturn::Value(self.unsupported(fn_name, caller_span)),
                    },
                    _ => {
                        return ExprReturn::Value(self.unsupported(fn_name, caller_span));
                    }
                }))
            }
            NodeKind::Match(m) => match self.eval_match(fn_name, &m) {
                Return::Value(v) => v,
                Return::Tail(name, args, span) => self.call_type_fn(&name, args, span),
                _ => {
                    self.err(fn_name, "no match clause matched the type", caller_span);
                    tv!(Type::Any)
                }
            },
            _ => {
                self.err(
                    fn_name,
                    "unsupported expression in type function body",
                    caller_span,
                );
                tv!(Type::Any)
            }
        })
    }

    /// Reads a path, optionally applying it to arguments.
    ///
    /// The arguments matter because a member read and a member applied are different
    /// questions: `mod.thing` asks for the value a module exports, and `mod.thing(t)`
    /// asks for the type that exporting gives back when given `t`. Before an
    /// application was held as an expression this was the difference between
    /// `TypeDesc::Access` with and without `args`, and it is the one thing the
    /// expression shape does not carry on its own.
    fn eval_path_applied(
        &mut self,
        fn_name: &str,
        path: &Path,
        args: Option<&[TypeValue]>,
        span: Span,
    ) -> Option<TypeValue> {
        self.eval_path_to_type_inner(fn_name, path, args, span)
    }

    fn eval_path_to_type(&mut self, fn_name: &str, path: &Path, span: Span) -> Option<TypeValue> {
        self.eval_path_to_type_inner(fn_name, path, None, span)
    }

    /// The module `require("name")` names, when a path is rooted at one.
    ///
    /// `require("m")` is an application, so the module it names lives inside that
    /// application's argument rather than in the path. Reading the module off the
    /// path is what lets `require("m").thing` find an export: `m` was never a type,
    /// so evaluating the root and then reading a member off the result would read a
    /// member of whatever the application happened to evaluate to.
    fn module_of_path(&self, root: &Path) -> Option<&'a ModuleType> {
        let m = Self::require_key_of(root)?;
        let modules = self.modules?;
        let provider = self.provider?;
        resolve_module_type(modules, &m, self.source.name.path(), provider)
    }

    /// The module name in `RequireType("m")`, when a path is rooted at one.
    ///
    /// This answers what the name is, and not whether the module can be read. Those are
    /// two questions: a module that is named but missing reads as `any`, which is the
    /// whole point of a `RequireType` at all, and reading it as a type value would turn
    /// a missing module into an error about a member of `any`.
    fn require_key_of(root: &Path) -> Option<String> {
        let Path::Expr(expr) = root else {
            return None;
        };
        let Node(NodeKind::TypeLit(TypeDesc::Expr(inner)), _) = &**expr else {
            return None;
        };
        let Node(NodeKind::Call(callee, args), _) = &**inner else {
            return None;
        };
        let NodeKind::Access(path) = &callee.0 else {
            return None;
        };
        let Path::Base((name, _)) = &**path else {
            return None;
        };
        if name.as_str() != ctype::REQUIRE {
            return None;
        }
        let [
            Node(
                NodeKind::TypeLit(TypeDesc::Pure(DukaType {
                    kind: TypeKind::Literal(ConstValue::String(m)),
                    ..
                })),
                _,
            ),
        ] = &args[..]
        else {
            return None;
        };
        Some(String::from_utf8_lossy(m).into_owned())
    }

    fn eval_path_to_type_inner(
        &mut self,
        fn_name: &str,
        mut path: &Path,
        call_args: Option<&[TypeValue]>,
        span: Span,
    ) -> Option<TypeValue> {
        let mut base_type;
        let mut suffixes = vec![];
        loop {
            match &(path) {
                Path::Base((key, _)) => {
                    if let Some(t) = self.lookup_frame(&key) {
                        base_type = t;
                        break;
                    }
                    if let Some(t) = Type::from_keyword(&key) {
                        if suffixes.is_empty() {
                            return Some(tv!(t));
                        } else {
                            self.err(fn_name, "unsupported name in path", span);
                            return None;
                        }
                    }
                    if let Some(t) = self.type_values.get(key.as_str()) {
                        base_type = t.clone();
                        break;
                    }
                    // The type namespace, not the value one. A name resolved here is being read
                    // as a type, and what the type context starts with is read
                    // from the same table a local is.
                    base_type = match self.viewer.lookup_type(&key) {
                        Some(symbol) => match symbol.symbol_type.clone() {
                            SymbolType::TypeAlias(id) => {
                                if let Some((_, tv)) = self.aliases.get(id) {
                                    self.eval_type(tv)
                                } else {
                                    self.err(fn_name, "unknown type alias", span);
                                    return None;
                                }
                            }
                            SymbolType::ObjectClass(id) => {
                                if let Some(o) = self.objects.get(id) {
                                    tv!(DukaType::new(TypeKind::Object {
                                        id,
                                        name: o.name.clone(),
                                        base: o.base,
                                        args: Box::new([]),
                                        module: self.module.clone(),
                                        mt: None,
                                    }))
                                } else {
                                    self.err(fn_name, "unknown object type", span);
                                    return None;
                                }
                            }
                            SymbolType::TypeFunction(id) => {
                                if let Some(fn_def) = self.type_fns.get(id) {
                                    closure!(Box::new(TypeClosure::duka(
                                        &key,
                                        fn_def.params.clone(),
                                        fn_def.body.clone(),
                                        vec![],
                                    )))
                                } else {
                                    self.err(fn_name, "unknown type function", span);
                                    return None;
                                }
                            }
                            SymbolType::InlineTypeFunction(id) => {
                                self.inline_value(&key, id).unwrap_or_default()
                            }
                            _ => {
                                self.err(fn_name, format!("'{key}' is not a type"), span);
                                return None;
                            }
                        },
                        None => {
                            self.err(fn_name, format!("unknown type '{key}'"), span);
                            return None;
                        }
                    };
                    break;
                }
                Path::Expr(expr) => {
                    // A root that names a module is not read as a type. `m` has
                    // no type to evaluate to, and the member read below is what
                    // finds anything -- so the module is held here and the value
                    // is a placeholder nothing can mistake for an answer.
                    //
                    // `RequireType` is answered even when the module cannot be read,
                    // and that is not a fallback bolted on: a module named but
                    // missing is what `any` is *for* here. Reporting an unknown key
                    // off the placeholder instead would turn "I cannot see this
                    // module" into "this module has no such member", which is a
                    // different and wrong answer.
                    if let Some(module) = self.module_of_path(path) {
                        base_type = self.module_table(module, span);
                    } else {
                        base_type = self.eval_expr_to_type(fn_name, &expr, span).into();
                    }
                    break;
                }
                Path::Chain(next, suffix) => {
                    path = &next;
                    suffixes.push(suffix);
                    continue;
                }
            }
        }

        // `m.Pair<int, string>` puts the arguments on the path, after the name they
        // belong to -- and the suffixes come off the path in reverse, so they are
        // read first and handed to the name they were written next to.
        let mut pending_type_args: Option<Vec<TypeValue>> = None;
        for s in suffixes.into_iter().rev() {
            match &(s) {
                PathSuffix::NilCheck(_) => continue, // FIXME
                PathSuffix::TypeArgs(args, _) => {
                    pending_type_args = Some(args.iter().map(|a| self.eval_type(a)).collect());
                    continue;
                }
                PathSuffix::Dot((k, _)) | PathSuffix::Colon((k, _)) => {
                    let Some(v) = self.eval_type_access(
                        fn_name,
                        base_type,
                        tv!(Type::Literal(ConstValue::String(k.as_bytes().into()))),
                        span,
                    ) else {
                        self.err(fn_name, "unknown key", span);
                        return None;
                    };
                    base_type = match pending_type_args.take() {
                        Some(args) => match &(v).kind {
                            closurep!(c) => self.apply_closure_with(c, args.into(), span, None),
                            other => DukaType::new(other.clone()),
                        },
                        None => v,
                    };
                }
                PathSuffix::Index(expr) => {
                    let member: TypeValue = self.eval_expr_to_type(fn_name, &expr, span).into();
                    let Some(v) = self.eval_type_access(fn_name, base_type, member, span) else {
                        self.err(fn_name, "unknown index", span);
                        return None;
                    };
                    base_type = v;
                }
            }
        }

        // A path that reaches a type function is applied to the arguments written
        // after it: `m.Pick(int)` and `f.Pick(int)` mean the same thing, and the
        // module branch above answers the first, so the rest is answered here.
        if let Some(args) = call_args
            && let closurep!(c) = &(base_type).kind
        {
            return Some(self.apply_closure(&c, args.to_vec().into(), span));
        }

        Some(base_type)
    }
}

// Eval type in AST
impl Visitor for EvalCtx<'_> {
    fn visit_node(&mut self, stmt: &Stmt) {
        match &stmt.0 {
            NodeKind::Define(names, ..) => {
                for an in names.iter() {
                    if let Some(ty) = &an.0.2 {
                        self.eval_type(ty);
                    }
                }
            }
            NodeKind::TypeAlias(_, ty) => {
                self.eval_type(ty);
            }
            NodeKind::FunctionDecl(_, _, body, _) => {
                self.eval_func_annotations(body);
            }
            NodeKind::TypeFunction(_, params, body) => {
                self.eval_type_fn_annotations(params, body);
            }
            NodeKind::Match(m) => {
                for clause in m.1.iter() {
                    if let PatternTerm::Bind(_, Some(ty)) = &clause.0.0 {
                        self.eval_type(ty);
                    }
                }
            }
            NodeKind::Access(path) => {
                self.eval_path(path.as_ref());
            }
            _ => {}
        }
    }
}

// Eval type in AST
impl EvalCtx<'_> {
    fn eval_func_annotations(&mut self, body: &crate::parser::ast::FuncBody) {
        for param in body.0.iter() {
            if let Param::Named(_, Some(ty), _) = param {
                self.eval_type(ty);
            }
        }
        if let Some(ty) = &body.2 {
            for t in ty.tys.iter() {
                self.eval_type(t);
            }
        }
    }

    fn eval_type_fn_annotations(
        &mut self,
        params: &[TypeFnParam],
        body: &crate::parser::ast::FuncBody,
    ) {
        for param in params.iter() {
            if let TypeFnParam::Typed((_, _), ty, _) = param {
                self.eval_type(ty);
            }
            if let Some(default) = param.default() {
                self.eval_type(default);
            }
        }
        if let Some(ty) = &body.2 {
            for t in ty.tys.iter() {
                self.eval_type(t);
            }
        }
    }

    fn eval_path(&mut self, path: &Path) {
        match path {
            Path::Base(_) | Path::Expr(_) => {}
            Path::Chain(p, PathSuffix::TypeArgs(args, _)) => {
                self.eval_path(p.as_ref());
                for a in args.iter() {
                    self.eval_type(a);
                }
            }
            Path::Chain(p, _) => self.eval_path(p.as_ref()),
        }
    }
}

fn literal_num(t: &TypeValue) -> Option<f64> {
    match &(t).kind {
        tvp!(TypeKind::Literal(cv)) => match cv {
            ConstValue::Int(i) => Some(*i as f64),
            ConstValue::Float(f) => Some(*f),
            _ => None,
        },
        _ => None,
    }
}

fn num_cv(v: f64) -> ConstValue {
    if v.fract() == 0.0 {
        ConstValue::Int(v as i64)
    } else {
        ConstValue::Float(v)
    }
}
/// Rewrites every subject in a constraint to the same one.
fn reify(c: &Constraint, name: &Box<str>) -> Constraint {
    match c {
        Constraint::Is(_, t) => Constraint::Is(Subject::TypeParam(name.clone()), t.clone()),
        Constraint::IsNot(_, t) => Constraint::IsNot(Subject::TypeParam(name.clone()), t.clone()),
        Constraint::Sub(_, t) => Constraint::Sub(Subject::TypeParam(name.clone()), t.clone()),
        Constraint::Has(_, n) => Constraint::Has(Subject::TypeParam(name.clone()), n.clone()),
        Constraint::Instance(_, t) => {
            Constraint::Instance(Subject::TypeParam(name.clone()), t.clone())
        }
        Constraint::Never(_) => Constraint::Never(Subject::TypeParam(name.clone())),
        Constraint::And(cs) => Constraint::And(cs.iter().map(|c| reify(c, name)).collect()),
        Constraint::Or(cs) => Constraint::Or(cs.iter().map(|c| reify(c, name)).collect()),
        Constraint::Not(c) => Constraint::Not(Box::new(reify(c, name))),
    }
}

/// How an operand's answer reads when a combinator composes.
///
/// Every operand was evaluated, and an operand's guarantees only mean
/// something if that operand is what carried the answer; these are the three
/// answers a composition can tell apart.
#[derive(Clone, Copy, PartialEq)]
enum Reading {
    /// bottom -- `never`, `nil`, `false`: this side did not carry the answer
    Failed,
    /// a variable: whether it carried the answer is not known here
    Undecided,
    /// decided and not a failure: this side carried the answer
    Settled,
}

impl Reading {
    fn of(t: &Type) -> Self {
        if !concept_holds(t) {
            Reading::Failed
        } else if mentions_variable(t) {
            Reading::Undecided
        } else {
            Reading::Settled
        }
    }
}

/// Whether a type still holds a variable -- a type parameter, or `any`, which
/// is what a name no one has written anything about reads as.
fn mentions_variable(t: &Type) -> bool {
    match &(t).kind {
        TypeKind::Param(_) | TypeKind::Any => true,
        TypeKind::Union(us) => us.iter().any(mentions_variable),
        TypeKind::Tuple(us, rest) => us.iter().chain(rest.as_deref()).any(mentions_variable),
        TypeKind::Record(fields, _) => fields.iter().any(|(_, v)| mentions_variable(v)),
        TypeKind::Array(Some(inner)) => mentions_variable(inner),
        TypeKind::Table(k, v, mt) => {
            k.as_deref().is_some_and(mentions_variable)
                || v.as_deref().is_some_and(mentions_variable)
                || mt.as_deref().is_some_and(mentions_variable)
        }
        TypeKind::Recursive(inner) => mentions_variable(inner),
        TypeKind::Function(Some(ft)) => {
            ft.params.iter().any(mentions_variable) || ft.returns.iter().any(mentions_variable)
        }
        TypeKind::Object { args, .. } => args.iter().any(mentions_variable),
        _ => false,
    }
}

/// The opposite of an atomic promise, where there is one.
///
/// `is` and `is not` are each the other read the other way round, so each can
/// be inverted exactly. Anything else -- a sub type, a member, a whole list --
/// has a more complicated opposite, one no single constraint carries, so it is
/// left out rather than guessed at. The flow's own `negate` reads them the
/// same way.
fn negate_constraint(c: &Constraint) -> Option<Constraint> {
    match c {
        Constraint::Is(s, t) => Some(Constraint::IsNot(s.clone(), t.clone())),
        Constraint::IsNot(s, t) => Some(Constraint::Is(s.clone(), t.clone())),
        _ => None,
    }
}

/// Keeps only what the operands that answered promised.
///
/// Every operand of a combinator contributed on the way in, so the flat list
/// also holds claims made by operands that did not answer -- and `Not(A, C)`
/// does not promise what `C` promised, it promises `C` failed. Each operand's
/// answer is read for what it means here: a `never` side was not the one that
/// carried the answer, a decided side was, and a side still written as a
/// variable is not known here at all.
pub(crate) fn compose_contributions(
    contributed: &RefCell<Vec<Constraint>>,
    name: &str,
    args: &[TypeValue],
    marks: &[Range<usize>],
) {
    let (Some(first), Some(last)) = (marks.first(), marks.last()) else {
        return;
    };
    if marks.len() != args.len() {
        return;
    }
    let readings: Vec<Reading> = args.iter().map(|a| Reading::of(&a.to_type())).collect();
    // `Any` hands over a decided side, or the one side left when every other
    // side failed; two undecided sides have nothing in common a flat list could
    // carry. `All` hands over every side that did not fail, because the answer
    // being read means each of them held. `Not` hands over its first side, and
    // inverts the second -- which only carried the answer by failing.
    let keep: Vec<bool> = match name {
        ccallish::ANY => {
            if readings.contains(&Reading::Settled) {
                readings.iter().map(|r| *r == Reading::Settled).collect()
            } else {
                let survivors: Vec<usize> = (0..readings.len())
                    .filter(|i| readings[*i] != Reading::Failed)
                    .collect();
                (0..readings.len())
                    .map(|i| survivors.len() == 1 && i == survivors[0])
                    .collect()
            }
        }
        ccallish::ALL => readings.iter().map(|r| *r != Reading::Failed).collect(),
        ccallish::NOT => (0..readings.len())
            .map(|i| i == 0 || (i == 1 && readings[1] != Reading::Settled))
            .collect(),
        _ => return,
    };
    let mut c = contributed.borrow_mut();
    if last.end > c.len() {
        return;
    }
    let mut rebuilt: Vec<Constraint> = Vec::with_capacity(c.len());
    rebuilt.extend_from_slice(&c[..first.start]);
    for (i, mark) in marks.iter().enumerate() {
        if !keep[i] {
            continue;
        }
        // the second side of `Not` only carried the answer by failing, so its
        // promises read the other way round -- and only a single claim can be
        // read that way, because the opposite of claims taken together is not
        // the claims read apart
        let negate = name == "Not" && i == 1;
        if negate && mark.end - mark.start != 1 {
            continue;
        }
        for x in &c[mark.clone()] {
            match (negate, negate_constraint(x)) {
                (false, _) => rebuilt.push(x.clone()),
                (true, Some(n)) => rebuilt.push(n),
                (true, None) => {}
            }
        }
    }
    rebuilt.extend_from_slice(&c[last.end..]);
    *c = rebuilt;
}

/// Rewrites what a type function gave its caller so that a claim about one of
/// its parameters names what the caller passed instead.
///
/// A claim about `t` inside a function called with `u` is a claim about `u` at
/// the call site. Doing this at every call boundary is what lets a claim travel
/// through a forwarding type function -- the name in the body is not a name the
/// caller can use. A claim about a concrete type has no variable to name at the
/// call site, so it is dropped rather than left to be read as some parameter.
type RenameMap = Vec<(Box<str>, Option<Box<str>>)>;

fn rename_map(params: &[TypeFnParam], args: &[TypeValue]) -> RenameMap {
    params
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            let name = match p {
                TypeFnParam::Typed((n, _), _, _) => n.clone().into_boxed_str(),
                TypeFnParam::Name(n, _) | TypeFnParam::Kinded(n, _, _, _) => {
                    n.0.clone().into_boxed_str()
                }
                TypeFnParam::Var(..) => return None,
            };
            let to = match args.get(i) {
                Some(v) => {
                    let ty = v.to_type();
                    match &ty.kind {
                        TypeKind::Param(m) => Some(m.clone()),
                        _ => None,
                    }
                }
                None => None,
            };
            Some((name, to))
        })
        .collect()
}

fn rename_contributed(c: &mut Vec<Constraint>, start: usize, rename: &RenameMap) {
    if start > c.len() {
        return;
    }
    let tail = c.split_off(start);
    c.extend(tail.into_iter().filter_map(|x| rename_through(x, rename)));
}

fn rename_through(c: Constraint, rename: &RenameMap) -> Option<Constraint> {
    match c {
        Constraint::Is(s, t) => rename_subject(s, rename).map(|s| Constraint::Is(s, t)),
        Constraint::IsNot(s, t) => rename_subject(s, rename).map(|s| Constraint::IsNot(s, t)),
        Constraint::Sub(s, t) => rename_subject(s, rename).map(|s| Constraint::Sub(s, t)),
        Constraint::Has(s, n) => rename_subject(s, rename).map(|s| Constraint::Has(s, n)),
        Constraint::Instance(s, t) => rename_subject(s, rename).map(|s| Constraint::Instance(s, t)),
        Constraint::Never(s) => rename_subject(s, rename).map(Constraint::Never),
        Constraint::And(cs) => {
            let cs: Vec<Constraint> = cs
                .into_iter()
                .filter_map(|x| rename_through(x, rename))
                .collect();
            (!cs.is_empty()).then_some(Constraint::And(cs))
        }
        Constraint::Or(cs) => {
            let mut out = Vec::with_capacity(cs.len());
            for x in cs {
                out.push(rename_through(x, rename)?);
            }
            Some(Constraint::Or(out))
        }
        Constraint::Not(c) => rename_through(*c, rename).map(|c| Constraint::Not(Box::new(c))),
    }
}

fn rename_subject(s: Subject, rename: &RenameMap) -> Option<Subject> {
    match s {
        Subject::TypeParam(n) => {
            let Some((_, to)) = rename.iter().find(|(from, _)| from.as_ref() == n.as_ref()) else {
                return Some(Subject::TypeParam(n));
            };
            to.clone().map(Subject::TypeParam)
        }
        // A position inside the type function that made the claim is not a
        // position in the caller's value arguments.
        Subject::Arg(_) => None,
        Subject::Local(n) => Some(Subject::Local(n)),
    }
}

fn name_what_was_named(v: &mut [Constraint], args: &[TypeValue]) {
    let arg = |k: &Constraint| match k {
        Constraint::IsNot(Subject::Arg(i), _)
        | Constraint::Sub(Subject::Arg(i), _)
        | Constraint::Is(Subject::Arg(i), _)
        | Constraint::Instance(Subject::Arg(i), _)
        | Constraint::Has(Subject::Arg(i), _)
        | Constraint::Never(Subject::Arg(i)) => Some(*i),
        _ => None,
    };
    let named_of = |i: usize| -> Option<Box<str>> {
        let ty = args.get(i)?.to_type();
        match &ty.kind {
            TypeKind::Param(n) => Some(n.clone()),
            _ => None,
        }
    };
    for k in v.iter_mut() {
        if let Some(i) = arg(k)
            && let Some(n) = named_of(i)
        {
            *k = reify(k, &n);
            continue;
        }
        match k {
            Constraint::And(cs) | Constraint::Or(cs) => {
                for c in cs.iter_mut() {
                    if let Some(i) = arg(c)
                        && let Some(n) = named_of(i)
                    {
                        *c = reify(c, &n);
                    }
                }
            }
            _ => {}
        }
    }
}
