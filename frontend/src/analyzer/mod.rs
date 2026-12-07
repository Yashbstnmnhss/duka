macro_rules! tv {
    ($($t:tt)*) => {
        ::duka_shared::dtype::DukaType::Ext(crate::analyzer::typevalue::TypeLeaf::Final($($t)*))
    };
}
macro_rules! closure {
    ($($t:tt)*) => {
        ::duka_shared::dtype::DukaType::Ext(crate::analyzer::typevalue::TypeLeaf::Closure($($t)*))
    };
}
macro_rules! constraints {
    ($($t:tt)*) => {
        ::duka_shared::dtype::DukaType::Ext(crate::analyzer::typevalue::TypeLeaf::Constraints($($t)*))
    };
}
macro_rules! tvp {
    (TypeKind::Ext($($t:tt)*)) => {
        ::duka_shared::dtype::TypeKind::Ext($($t)*)
    };
    (TypeKind::Literal($p:pat)) => {
        ::duka_shared::dtype::TypeKind::Ext(crate::analyzer::typevalue::TypeLeaf::Final(
            ::duka_shared::dtype::DukaType { kind: ::duka_shared::dtype::TypeKind::Literal($p), .. }
        ))
    };
    (TypeKind::Tuple($($p:tt)*)) => {
        ::duka_shared::dtype::TypeKind::Ext(crate::analyzer::typevalue::TypeLeaf::Final(
            ::duka_shared::dtype::DukaType { kind: ::duka_shared::dtype::TypeKind::Tuple($($p)*), .. }
        ))
    };
    (TypeKind::Record($($p:tt)*)) => {
        ::duka_shared::dtype::TypeKind::Ext(crate::analyzer::typevalue::TypeLeaf::Final(
            ::duka_shared::dtype::DukaType { kind: ::duka_shared::dtype::TypeKind::Record($($p)*), .. }
        ))
    };
    (TypeKind::Union($($p:tt)*)) => {
        ::duka_shared::dtype::TypeKind::Ext(crate::analyzer::typevalue::TypeLeaf::Final(
            ::duka_shared::dtype::DukaType { kind: ::duka_shared::dtype::TypeKind::Union($($p)*), .. }
        ))
    };
    (TypeKind::Object $($p:tt)*) => {
        ::duka_shared::dtype::TypeKind::Ext(crate::analyzer::typevalue::TypeLeaf::Final(
            ::duka_shared::dtype::DukaType { kind: ::duka_shared::dtype::TypeKind::Object $($p)*, .. }
        ))
    };
    ($t:pat) => {
        ::duka_shared::dtype::TypeKind::Ext(crate::analyzer::typevalue::TypeLeaf::Final($t))
    };
}

macro_rules! closurep {
    ($($t:tt)*) => {
        ::duka_shared::dtype::TypeKind::Ext(crate::analyzer::typevalue::TypeLeaf::Closure($($t)*))
    };
}
macro_rules! constraintsp {
    ($($t:tt)*) => {
        ::duka_shared::dtype::TypeKind::Ext(crate::analyzer::typevalue::TypeLeaf::Constraints($($t)*))
    };
}
macro_rules! taggedp {
    ($($t:tt)*) => {
        ::duka_shared::dtype::TypeKind::Ext(crate::analyzer::typevalue::TypeLeaf::Tagged { $($t)* })
    };
}

pub mod attributes;
pub mod builtin;
pub mod eval;
pub mod modules;
pub mod objects;
pub mod postadapter;
pub mod prelude;
pub mod typechecker;
pub mod typeexpr;
pub mod typevalue;
pub mod visitors;

use duka_shared::{
    attributes::{AttrError, AttrUsage},
    config::DukaAnalyzerConfig,
    constants::{catt, ccallish, cpar, ctype},
    docs::{BuiltinInfo, ConstraintMeta, WhereMeta},
    dtype::{FunctionType, Type, TypeVar, TypeVarMode},
    errors::{DukaErrorKind, DukaSemanticError, DukaSpannedError, Span},
    types::{DukaAdapter, DukaAnalyzer, DukaTypeChecker, SourceInfo},
    utils::{ScopeType, SymbolTable, SymbolType},
    value::ConstValue,
};
use std::collections::{HashMap, HashSet};

use crate::parser::ast::Field;

/// Reads an expression that is made entirely of constants. Table and array
/// literals qualify, so `@const local Schema = { ... }` is a compile-time
/// value rather than a table built at runtime.
/// The same read with a name resolver, so a constant can refer to an earlier
/// constant declaration (`@const local A = 1; @const local B = { a = A }`).
pub(crate) fn const_value_in(
    expr: &Node,
    resolve: &mut dyn FnMut(&str) -> Option<ConstValue>,
) -> Option<ConstValue> {
    match &expr.0 {
        NodeKind::Literal(cv) => Some(cv.clone()),
        NodeKind::Access(path) => match &**path {
            Path::Base((name, _)) => resolve(name),
            _ => None,
        },
        NodeKind::Array(items) => Some(ConstValue::Array(
            items
                .iter()
                .map(|item| const_value_in(item, resolve))
                .collect::<Option<Box<[_]>>>()?,
        )),
        NodeKind::Table(fields) => {
            let mut entries = vec![];
            for field in fields.iter() {
                let (key, value) = match field {
                    Field::NameValue((name, _), value, _) => (
                        ConstValue::String(name.as_bytes().to_vec().into_boxed_slice()),
                        const_value_in(value, resolve)?,
                    ),
                    Field::KeyValue(key, value, _) => (
                        const_value_in(key, resolve)?,
                        const_value_in(value, resolve)?,
                    ),
                    Field::Value(_) => return None,
                };
                entries.push((key, value));
            }
            Some(ConstValue::Table(entries.into()))
        }
        _ => None,
    }
}
use std::sync::{Arc, Mutex};

pub use builtin::TypeBuiltinsContext;
pub use eval::TypeEval;
pub use modules::{
    DukaSourceProvider, ModuleBuildCache, ModuleMap, ModuleType, build_module_types,
    build_module_types_cached,
};
pub mod destructuring;
pub use typechecker::TypeChecker;
pub use typevalue::TypeClosure;
pub use typevalue::TypeValue;

/// What a builtin says about its own call.
///
/// A signature says what a call takes and what it answers; this says what the
/// call has to discharge and what its values have to satisfy. Neither is a
/// type, so neither travels in one.
#[derive(Debug, Clone, Default)]
pub struct BuiltinRules {
    /// The `where` list the call has to discharge
    pub where_clauses: Box<[WhereMeta]>,
    /// The constraints the call's values have to satisfy
    pub constraints: Box<[ConstraintMeta]>,
    /// The returns as written, so a call can read them once the variables are
    /// solved: a type function call in the return is a question only the call
    /// site can answer.
    pub returns: duka_shared::docs::ReturnMeta,
}

impl DukaTypeChecker for TypeChecker {
    type InputData = AnalyzerData;
    type InputType = DukaChunk;
    type ProviderType<'a> = Option<&'a dyn DukaSourceProvider>;
    type OutputData = CheckerData;

    fn check(
        &self,
        chunk: &Self::InputType,
        data: Self::InputData,
        provider: Self::ProviderType<'_>,
    ) -> (Self::OutputData, Vec<DukaSpannedError>) {
        let (data, errors) = TypeEval.analyze_with_provider(chunk, data, provider);
        let errors: Vec<_> = errors.collect();
        let (data, errs) = self.analyze_with_modules(chunk, data, provider);
        (data, errors.into_iter().chain(errs).collect())
    }
}

use crate::{
    analyzer::{
        objects::{func_body_span, is_metamethod_name, object_span},
        postadapter::RewriteItems,
        prelude::{inject_builtins, inject_type_builtins, inject_type_prelude},
        typechecker::ModuleValue,
        typeexpr::make_fn_decl,
        visitors::{
            CalcFoldTransformer, DesugarTransformer, ExportDesugarer, LabelChecker, LoopChecker,
            MeaninglessTransformer, ParamDefaultDesugar, ParamDestructureDesugar, VarArgChecker,
        },
    },
    parser::ast::{
        Attrs, Block, DukaChunk, EnumDef, EnumVariant, Expr, FuncBody, If, IfClause, Match,
        MatchClause, Node, NodeKind, ObjectDef, ObjectProperty, Param, Path, PathSuffix,
        PatternArrayTerm, PatternFieldTerm, Stmt, TypeDesc, TypeField, TypeFnParam, TypeParam,
        TypeParamMode, WhereClause, doc_text, has_attr,
    },
};

pub use objects::{
    DeclaredTypeParam, EnumType, EnumVariantInfo, MethodLink, ObjectMember, ObjectMethod,
    ObjectType, PatternVariant, declared_type_params, declared_type_params_of,
};

pub trait Visit {
    fn visit<V: Visitor>(&self, visitor: &mut V);
}
pub trait VisitMut {
    fn visit_mut<V: VisitorMut>(&mut self, visitor: &mut V);
}

impl<T: Visit> Visit for Option<T> {
    fn visit<V: Visitor>(&self, visitor: &mut V) {
        if let Some(self_) = self {
            self_.visit(visitor);
        }
    }
}
impl<T: VisitMut> VisitMut for Option<T> {
    fn visit_mut<V: VisitorMut>(&mut self, visitor: &mut V) {
        if let Some(self_) = self {
            self_.visit_mut(visitor);
        }
    }
}
impl<T: Visit> Visit for Box<[T]> {
    fn visit<V: Visitor>(&self, visitor: &mut V) {
        for el in self {
            el.visit(visitor);
        }
    }
}
impl<T: VisitMut> VisitMut for Box<[T]> {
    fn visit_mut<V: VisitorMut>(&mut self, visitor: &mut V) {
        for el in self {
            el.visit_mut(visitor);
        }
    }
}

impl<T: Visit> Visit for Box<T> {
    fn visit<V: Visitor>(&self, visitor: &mut V) {
        (**self).visit(visitor);
    }
}
impl<T: VisitMut> VisitMut for Box<T> {
    fn visit_mut<V: VisitorMut>(&mut self, visitor: &mut V) {
        (**self).visit_mut(visitor);
    }
}

impl<T: Visit> Visit for Vec<T> {
    fn visit<V: Visitor>(&self, visitor: &mut V) {
        for self_ in self {
            self_.visit(visitor);
        }
    }
}
impl<T: VisitMut> VisitMut for Vec<T> {
    fn visit_mut<V: VisitorMut>(&mut self, visitor: &mut V) {
        for self_ in self {
            self_.visit_mut(visitor);
        }
    }
}

impl<A: Visit, B: Visit> Visit for (A, B) {
    fn visit<V: Visitor>(&self, visitor: &mut V) {
        self.0.visit(visitor);
        self.1.visit(visitor);
    }
}
impl<A: VisitMut, B: VisitMut> VisitMut for (A, B) {
    fn visit_mut<V: VisitorMut>(&mut self, visitor: &mut V) {
        self.0.visit_mut(visitor);
        self.1.visit_mut(visitor);
    }
}

impl<A, B, C: Visit> Visit for (A, B, C) {
    fn visit<V: Visitor>(&self, visitor: &mut V) {
        self.2.visit(visitor);
    }
}
impl<A, B, C: VisitMut> VisitMut for (A, B, C) {
    fn visit_mut<V: VisitorMut>(&mut self, visitor: &mut V) {
        self.2.visit_mut(visitor);
    }
}

pub trait Visitor {
    fn visit_node(&mut self, _node: &Node) {}
    fn visit_stmt(&mut self, _stmt: &Stmt) {}
    fn visit_expr(&mut self, _expr: &Expr) {}
    /// A name written in a type position, reached while walking a type.
    ///
    /// The derived visitor skips whole fields rather than parts of one, and a
    /// `Named` is a name and a span -- neither of which is a node -- so the walk
    /// cannot step into it. This is the one place a type hands a name out, which
    /// is what lets the checker see every name in a type without walking the shape
    /// by hand.
    fn visit_type_name(&mut self, _name: &str, _span: &Span) {}
    fn before(&mut self) {}
    fn after(&mut self) {}
    fn visit_if_clause_block(&mut self, _block: &IfClause, _enter: bool) {}
    /// The clauses of an `if` after the first, reached as a group: the first
    /// clause is a field of its own, so this is the only walk that sees the
    /// whole `if` around the clauses that are read one after another.
    fn visit_if_clauses_block(&mut self, _block: &If, _enter: bool) {}
    /// The `else` of an `if`, which is reached with every condition above it
    /// known to be false.
    fn visit_if_else_block(&mut self, _block: &If, _enter: bool) {}
    fn visit_match_else_block(&mut self, _block: &Match, _enter: bool) {}
    fn visit_match_clause_block(&mut self, _block: &MatchClause, _enter: bool) {}
    fn visit_func_block(&mut self, _block: &FuncBody, _enter: bool) {}
    fn visit_do_stmt_block(&mut self, _block: &NodeKind, _enter: bool) {}
    fn visit_do_expr_block(&mut self, _block: &NodeKind, _enter: bool) {}
    fn visit_loop_stmt_block(&mut self, _block: &NodeKind, _enter: bool) {}
    fn visit_block(&mut self, _enter: bool) {}

    fn report(&self) -> impl Iterator<Item = DukaSpannedError> {
        std::iter::empty()
    }
}
pub trait VisitorMut {
    fn visit_node(&mut self, _node: &mut Node) {}
    fn visit_stmt(&mut self, _stmt: &mut Stmt) {}
    fn visit_expr(&mut self, _expr: &mut Expr) {}
    /// The mutable half of [`Visitor::visit_type_name`]. A name is not a node, so
    /// there is nothing to descend into -- the hook exists so that a rewrite can
    /// see one, and a name that should change changes here.
    fn visit_type_name(&mut self, _name: &mut Box<str>, _span: &mut Span) {}
    /// Notice, if you are going to override this function, you need to handle deeply visiting manually
    fn visit_block(&mut self, block: &mut Block)
    where
        Self: Sized,
    {
        for b in block.0.iter_mut() {
            b.visit_mut(self);
        }
    }
    fn before(&mut self) {}
    fn after(&mut self) {}

    fn report(&self) -> impl Iterator<Item = DukaSpannedError> {
        std::iter::empty()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EmptyAnalyzer;
impl DukaAnalyzer for EmptyAnalyzer {
    type InputType = DukaChunk;
    type InputData = DukaAnalyzerConfig;
    type OutputData = ();
    fn analyze(
        &self,
        _: &Self::InputType,
        _: Self::InputData,
    ) -> (Self::OutputData, impl Iterator<Item = DukaSpannedError>) {
        ((), std::iter::empty())
    }
}

pub type AnalyzerData = (DukaAnalyzerConfig, ScopeAnalysis);
pub type CheckerData = (AnalyzerData, RewriteItems);
pub type CallResults = Vec<(Box<str>, Box<[TypeValue]>, TypeValue)>;

#[derive(Debug, Clone)]
pub struct TypeFn {
    pub name: Box<str>,
    pub params: Box<[TypeFnParam]>,
    pub body: Box<FuncBody>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct InlineTypeFn {
    pub name: Box<str>,
    pub params: Box<[TypeFnParam]>,
    pub ret_ty: TypeDesc,
    pub span: Span,
}

#[derive(Debug, Default)]
pub struct ScopeAnalysis {
    pub symbols: SymbolTable,
    pub objects: Vec<ObjectType>,
    pub enums: Vec<EnumType>,
    pub type_fns: Vec<TypeFn>,
    pub inline_type_fns: Vec<InlineTypeFn>,
    pub aliases: Vec<(Box<str>, TypeDesc)>,
    /// The type functions and values the type context comes with, by name.
    ///
    /// A builtin is nothing but one of these: a closure to apply, or a value to
    /// read. A name in here resolves to that value exactly as a local does, so
    /// nothing below this point has to know what a builtin is.
    pub type_values: HashMap<Box<str>, TypeValue>,
    pub type_results: CallResults,
    pub call_cache: Arc<Mutex<CallResults>>,
    pub links: Vec<MethodLink>,
    pub uses: HashMap<Span, usize>,
    pub loop_labels: Vec<(Box<str>, Span)>,
    pub loop_label_uses: Vec<(Box<str>, Span)>,
    /// what each type parameter of a generic call was solved to, plus the
    /// bound it was declared with, so a language server can show `T = int`
    /// instead of only the substituted signature
    pub generic_bindings: Vec<(Span, Vec<GenericBinding>)>,
    /// The type parameter list each generic declaration was written with, keyed
    /// by the span of the name it was declared under.
    ///
    /// The symbol table keeps a parameter per name, which cannot answer `<T,
    /// ...V>`: order is part of what was written, and so is the `...`. Recording
    /// the list once is what lets the editor render a declaration as written
    /// instead of reading the text back and reading it apart again.
    pub declared_type_params: HashMap<usize, Box<[DeclaredTypeParam]>>,
    /// The methods every userdata type declares, keyed by the name that tells
    /// one userdata from another.
    ///
    /// A userdata is a payload the runtime owns, and the methods are how a
    /// program reaches it. The type says which payload it is; the methods are
    /// kept here, beside the class table, because a type is a name and a table
    /// of members is not.
    ///
    /// The last field says whether the method is static: a static method takes
    /// no receiver, so a `:` call does not hand it one.
    pub userdata_types: HashMap<Box<str>, Box<[(Box<str>, Type, bool)]>>,
    /// What a builtin says about its own call, keyed by the name it is called
    /// by.
    ///
    /// A `where` list and a set of constraints are not types, so they cannot
    /// travel in a signature; they are kept here instead, beside the other
    /// facts about the builtins, and read at the call that has to discharge
    /// them.
    pub builtin_rules: HashMap<Box<str>, BuiltinRules>,
    /// What the chunk's own `---!` run said, for a reader with the cursor
    /// anywhere a declaration is not.
    pub chunk_doc: Option<Box<str>>,
    /// What each name written as a member of a type resolved to, keyed by where
    /// that name is written.
    ///
    /// A member read in a type position is a reference like any other -- it
    /// names something, here usually something in another file, and binds
    /// nothing -- and the pass that resolved it is the only one that knows what.
    /// So it is recorded while it is resolved rather than left for a reader to
    /// work out again: a language server cannot evaluate a type by itself, and
    /// `RequireType("m").Alias` is not something a symbol table answers.
    pub type_at_span: HashMap<Span, Arc<Type>>,
    /// The dotted path each member name is written in, keyed by the span of the
    /// name: `a.b.c` files `b` under "a.b" and `c` under "a.b.c". A reader asking
    /// what a name is part of answers from this instead of reading the source
    /// back out of the text around the cursor.
    pub member_paths: HashMap<Span, Box<str>>,
    pub modules: ModuleMap,
    /// The value `require` hands an importer for this very file: what it
    /// exports, by name, with the type and attributes each carries.
    ///
    /// The map above is the dependencies this file read; this is the file
    /// itself, which is what a documentation pass needs and the reason it is
    /// recorded here rather than only on the module it belongs to.
    pub module_value: ModuleValue,
    /// The class declarations this file wrote, as written: the symbol table
    /// keeps the shape a class has, and a document wants the attributes and
    /// the members beside it.
    pub object_defs: Vec<ObjectDef>,
    /// The enum declarations this file wrote, as written.
    pub enum_defs: Vec<EnumDef>,
    pub pattern_variants: Vec<PatternVariant>,
    /// The declarations a rewrite saw, as written.
    ///
    /// `export` is sugar too: the rewrite turns it into a write into the module
    /// table, and what an importer is handed is read off these.
    pub exports: Vec<Node>,
}

/// What a name in a generic call's answer is, which decides where it is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingKind {
    /// a slot the call solved for
    Parameter,
    /// `where type C = E`
    TypeBinding,
    /// `where Sized(T)`
    Concept,
}

/// One solved type parameter of a generic call
#[derive(Debug, Clone)]
pub struct GenericBinding {
    pub name: Box<str>,
    pub value: Box<str>,
    pub bound: Option<Box<str>>,
    pub kind: BindingKind,
    /// `value` still structured, so a hover can substitute into a type.
    pub value_type: Option<Arc<Type>>,
}
#[derive(Debug, Clone, PartialEq)]
pub struct ScopeAnalyzer;
impl DukaAnalyzer for ScopeAnalyzer {
    type InputType = DukaChunk;
    type InputData = DukaAnalyzerConfig;
    type OutputData = AnalyzerData;

    fn analyze(
        &self,
        chunk: &Self::InputType,
        config: Self::InputData,
    ) -> (Self::OutputData, impl Iterator<Item = DukaSpannedError>) {
        struct ScopeVisitor(
            ScopeAnalysis,
            Arc<SourceInfo>,
            Vec<DukaSpannedError>,
            DukaAnalyzerConfig,
        );

        /// A type-level expression can compute a record, so its fields are
        /// fields of this alias too. The visitor stores a `TypeDesc` by value
        /// because its callback cannot hand back a borrow of what it was given.
        struct CollectRecords(Vec<TypeDesc>);
        impl Visitor for CollectRecords {
            fn visit_node(&mut self, expr: &Expr) {
                if let NodeKind::TypeLit(td) = &expr.0 {
                    self.0.push(td.clone());
                }
            }
        }

        impl ScopeVisitor {
            #[inline]
            fn err(&mut self, kind: impl Into<DukaErrorKind>, span: Span) {
                self.2.push(DukaSpannedError {
                    kind: kind.into(),
                    span,
                    level: Default::default(),
                    source_info: self.1.clone(),
                    related: [].into(),
                })
            }
            #[inline]
            fn check_name(&mut self, name: &str, span: Span, type_context: bool) {
                let error = if type_context {
                    cpar::TYPE_PRESERVED.contains(&name)
                } else {
                    cpar::PRESERVED.contains(&name) || ccallish::CALLISHES.contains(&name)
                };
                if error {
                    self.err(DukaSemanticError::PreservedName(name.into()), span);
                }
            }

            #[inline]
            fn record_attribute(
                &mut self,
                id: usize,
                at: AttrUsage,
                attrs: &Attrs,
            ) -> Result<bool, (AttrError, Span, String)> {
                Ok(self
                    .0
                    .symbols
                    .set_attributes(id, attributes::from_attrs(attrs, at)?))
            }

            /// Keeps the type parameter list a declaration was written with, so
            /// a reader can render `<T, ...V>` without reading the text back.
            fn record_type_param_list(&mut self, id: usize, body: &FuncBody) {
                if body.1.is_empty() {
                    return;
                }
                self.0
                    .declared_type_params
                    .insert(id, declared_type_params(body));
            }

            /// Declares every record literal reachable from an annotation as a
            /// field of `owner`. A field is a member, so it takes no part in
            /// value resolution; the span it is written at is what lets a hover
            /// on the declaration read the field instead of guessing from the
            /// shape of the tokens around it.
            fn declare_record_fields(&mut self, ty: &TypeDesc, owner: usize) {
                match ty {
                    TypeDesc::Pattern(_, _) | TypeDesc::Qualified(..) => {}
                    TypeDesc::Splice(inner, _) => self.declare_record_fields(inner, owner),
                    TypeDesc::TypeTable(fields) => {
                        for field in fields.iter() {
                            self.0.symbols.declare_field(
                                field.key.as_ref(),
                                field.span,
                                field.ty.as_type(),
                                owner,
                            );
                            self.declare_record_fields(&field.ty, owner);
                        }
                    }
                    TypeDesc::Array(inner) => {
                        if let Some(inner) = inner.as_deref() {
                            self.declare_record_fields(inner, owner);
                        }
                    }
                    TypeDesc::NonNil(inner) | TypeDesc::Nilable(inner) | TypeDesc::Rec(inner) => {
                        self.declare_record_fields(inner, owner)
                    }
                    TypeDesc::Table(k, v) => {
                        for inner in [k, v].into_iter().flatten() {
                            self.declare_record_fields(inner, owner);
                        }
                    }
                    TypeDesc::Union(ts) | TypeDesc::TypeTuple(ts, _) => {
                        for inner in ts.iter() {
                            self.declare_record_fields(inner, owner);
                        }
                    }
                    TypeDesc::Generic(_, args, _) => {
                        for inner in args.iter() {
                            self.declare_record_fields(inner, owner);
                        }
                    }
                    TypeDesc::Function(ft) => {
                        let Some(ft) = ft.as_ref() else { return };
                        for inner in ft.params.iter().chain(ft.returns.iter()) {
                            self.declare_record_fields(inner, owner);
                        }
                    }
                    TypeDesc::FnLit(params, body) => {
                        for p in params.iter() {
                            if let TypeFnParam::Typed(_, t, _) = p {
                                self.declare_record_fields(t, owner);
                            }
                        }
                        if let Some(ret) = body.2.as_ref() {
                            for t in ret.tys.iter() {
                                self.declare_record_fields(t, owner);
                            }
                        }
                    }
                    // a type-level expression can compute a record, so its
                    // fields are fields of this alias too
                    TypeDesc::Expr(expr) => {
                        let mut collect = CollectRecords(vec![]);
                        expr.visit(&mut collect);
                        for td in collect.0.iter() {
                            self.declare_record_fields(td, owner);
                        }
                    }
                    TypeDesc::Pure(_) | TypeDesc::Named(..) | TypeDesc::TypeOf(..) => (),
                    TypeDesc::SelfType(_) => (),
                    TypeDesc::AnyTypeKind(_) => (),
                    TypeDesc::ShapeTypeKind(_, args, _) => {
                        for inner in args.iter() {
                            self.declare_record_fields(inner, owner);
                        }
                    }
                    TypeDesc::ConstLitKind(bound, _) => {
                        if let Some(bound) = bound.as_deref() {
                            self.declare_record_fields(bound, owner);
                        }
                    }
                }
            }
        }

        impl ScopeVisitor {
            /// The dotted path a member name is written in, recorded for every
            /// `a.b` the file contains.
            fn note_member_paths(&mut self, path: &Path) {
                if let Path::Chain(base, suffix) = path {
                    if let PathSuffix::Dot((_, span)) | PathSuffix::Colon((_, span)) = suffix
                        && let Some(full) = dotted_path(path)
                    {
                        self.0.member_paths.insert(*span, full.into_boxed_str());
                    }
                    self.note_member_paths(base);
                }
            }
        }

        impl Visitor for ScopeVisitor {
            fn visit_node(&mut self, stmt: &Stmt) {
                match stmt.0 {
                    NodeKind::Label(ref lab) => {
                        if let Err(last_span) = self.0.symbols.declare_label(lab.0.as_str(), lab.1)
                        {
                            self.2.push(DukaSpannedError {
                                kind: DukaSemanticError::DuplicatedItem(
                                    "label".into(),
                                    lab.0.as_str().into(),
                                )
                                .into(),
                                level: Default::default(),
                                span: lab.1,
                                related: [("it has been already declared here".into(), last_span)]
                                    .into(),
                                source_info: self.1.clone(),
                            });
                        }
                    }
                    NodeKind::Goto(ref lab) => {
                        // the label a goto names belongs to a function, so the
                        // goto is recorded in that function's scope beside the
                        // labels it may land on
                        self.0.symbols.declare_goto(lab.0.as_str(), lab.1);
                    }
                    NodeKind::ForNumeric(ref path, _, _, _, _, ref label) => {
                        if let Path::Base((name, span)) = path {
                            self.check_name(name, *span, false);
                            self.0.symbols.declare_variable(name.as_str(), *span, false);
                        }
                        if let Some(label) = label {
                            self.0
                                .loop_labels
                                .push((label.0.clone().into_boxed_str(), label.1));
                        }
                    }
                    NodeKind::While(_, _, _, ref label) | NodeKind::Do(_, _, ref label) => {
                        if let Some(label) = label {
                            self.0
                                .loop_labels
                                .push((label.0.clone().into_boxed_str(), label.1));
                        }
                    }
                    NodeKind::Break(Some(ref label), _, _)
                    | NodeKind::Continue(Some(ref label)) => {
                        self.0
                            .loop_label_uses
                            .push((label.0.clone().into_boxed_str(), label.1));
                    }
                    NodeKind::Assign(ref names, ..) => {
                        for name in names {
                            self.note_member_paths(name);
                            let key = name.to_string().into_boxed_str();

                            if self.0.symbols.lookup(&key, name.get_span()).is_some() {
                                continue;
                            }

                            let span = name.get_span();
                            self.check_name(&key, span, false);
                            self.0
                                .symbols
                                .declare_variable(key, span, !self.3.var_default_local);
                        }
                    }
                    NodeKind::FunctionDecl(ref name, ref attrs, ref body, global) => {
                        let key = name.to_string().into_boxed_str();
                        let span = name.get_span();
                        self.check_name(&key, span, false);
                        let id = self.0.symbols.declare_function(key, span, global);
                        if let Err((e, s, n)) =
                            self.record_attribute(id, AttrUsage::Function, attrs)
                        {
                            self.err(DukaSemanticError::from_attr_error(e, n), s)
                        }
                        self.record_type_param_list(id, body);
                    }
                    NodeKind::Define(ref names, ref exprs, global, _) => {
                        for (idx, (((key, span), attrs, _ty), _)) in names.iter().enumerate() {
                            self.check_name(key, *span, false);
                            let id = if !global
                                && has_attr(attrs, catt::CONST)
                                && let Some(cv) = exprs.get(idx).and_then(|expr| {
                                    const_value_in(expr, &mut |name| {
                                        self.0.symbols.lookup_anywhere(name).and_then(|symbol| {
                                            match &symbol.symbol_type {
                                                SymbolType::Constant(cv) => Some(cv.clone()),
                                                _ => None,
                                            }
                                        })
                                    })
                                }) {
                                self.0
                                    .symbols
                                    .declare_constant(key.as_str(), *span, cv.clone())
                            } else {
                                self.0.symbols.declare_variable(key.as_str(), *span, global)
                            };

                            if let Err((e, s, n)) =
                                self.record_attribute(id, AttrUsage::Variable, attrs)
                            {
                                self.err(DukaSemanticError::from_attr_error(e, n), s);
                            }
                        }
                    }
                    NodeKind::ForGeneric(ref paths, _, _, _, ref label) => {
                        if let Some(label) = label {
                            self.0
                                .loop_labels
                                .push((label.0.clone().into_boxed_str(), label.1));
                        }
                        for path in paths.iter() {
                            if let Path::Base((name, span)) = path {
                                self.check_name(name, *span, false);
                                self.0.symbols.declare_variable(name.as_str(), *span, false);
                            }
                        }
                    }
                    NodeKind::Destructing(ref names, _, global) => {
                        // A destructuring is its own statement, and a name it binds
                        // is a binding like any other. Without this the names are in
                        // no scope at all until the desugarer has read the pattern
                        // apart, which is why a reader saw no `a` in `local {a, b}`
                        // at all rather than an `a` of the wrong type.
                        for name in destructuring::names(names) {
                            self.check_name(&name.0, name.1, global);
                            self.0
                                .symbols
                                .declare_variable(name.0.as_str(), name.1, global);
                        }
                    }
                    NodeKind::TypeAlias(ref name, ref ty) => {
                        let (key, span) = name;
                        self.check_name(&key.0.0, *span, true);
                        let id = self.0.aliases.len();
                        self.0
                            .aliases
                            .push((key.0.0.clone().into_boxed_str(), (**ty).clone()));
                        let owner = self
                            .0
                            .symbols
                            .declare_type_alias(key.0.0.as_str(), *span, id);
                        if let Err((e, s, n)) =
                            self.record_attribute(owner, AttrUsage::TypeAlias, &key.1)
                        {
                            self.err(DukaSemanticError::from_attr_error(e, n), s);
                        }
                        self.declare_record_fields(ty, owner);
                    }
                    NodeKind::TypeFunction(ref name, ref params, ref body) => {
                        let (key, span) = name;
                        self.check_name(&key.0.0, *span, true);
                        let id = self.0.type_fns.len();
                        self.0.type_fns.push(TypeFn {
                            name: key.0.0.clone().into_boxed_str(),
                            params: params.clone(),
                            body: body.clone(),
                            span: *span,
                        });
                        let owner =
                            self.0
                                .symbols
                                .declare_type_function(key.0.0.as_str(), *span, id);
                        self.record_type_param_list(owner, body);
                        if let Err((e, s, n)) =
                            self.record_attribute(owner, AttrUsage::TypeFunction, &key.1)
                        {
                            self.err(DukaSemanticError::from_attr_error(e, n), s);
                        }
                    }
                    NodeKind::InlineTypeFunction(ref name, ref params, ref ret_ty) => {
                        let (key, span) = name;
                        self.check_name(&key.0.0, *span, true);
                        let id = self.0.inline_type_fns.len();
                        self.0.inline_type_fns.push(InlineTypeFn {
                            name: key.0.0.clone().into_boxed_str(),
                            params: params.clone(),
                            ret_ty: ret_ty.as_ref().clone(),
                            span: *span,
                        });
                        let owner = self.0.symbols.declare_inline_type_function(
                            key.0.0.as_str(),
                            *span,
                            id,
                        );
                        if let Err((e, s, n)) =
                            self.record_attribute(owner, AttrUsage::TypeFunction, &key.1)
                        {
                            self.err(DukaSemanticError::from_attr_error(e, n), s);
                        }
                    }
                    NodeKind::Object(ref od) => {
                        let id = self.0.objects.len();
                        let name = od.name.0.clone().into_boxed_str();
                        let decl_span = od.name.1;
                        self.check_name(&name, decl_span, false);
                        let owner = self.0.symbols.declare_object_class(
                            name.clone(),
                            decl_span,
                            od.global,
                            id,
                        );
                        if let Err((e, s, n)) =
                            self.record_attribute(owner, AttrUsage::Object, &od.attrs)
                        {
                            self.err(DukaSemanticError::from_attr_error(e, n), s);
                        }
                        let mut members = vec![];
                        for p in od.properties.iter() {
                            let ObjectProperty::NameValue(n, _, ty) = p else {
                                continue;
                            };
                            let ty = ty.clone().unwrap_or(TypeDesc::Pure(Type::Any));
                            self.0
                                .symbols
                                .declare_field(n.0.as_str(), n.1, ty.as_type(), owner);
                            members.push(ObjectMember {
                                name: n.0.clone().into_boxed_str(),
                                ty,
                                span: n.1,
                            });
                        }
                        let mut methods = vec![];
                        for (name, _, body) in od.static_methods.iter() {
                            self.check_name(&name.0, name.1, false);
                            methods.push(ObjectMethod {
                                name: name.0.clone().into_boxed_str(),
                                sig: method_sig(body),
                                span: name.1,
                                body_span: func_body_span(body),
                                is_static: !is_metamethod_name(&name.0),
                            });
                        }
                        for (name, _, body) in od.methods.iter() {
                            self.check_name(&name.0, name.1, false);
                            methods.push(ObjectMethod {
                                name: name.0.clone().into_boxed_str(),
                                sig: method_sig(body),
                                span: name.1,
                                body_span: func_body_span(body),
                                is_static: false,
                            });
                        }
                        self.0.objects.push(ObjectType {
                            name,
                            global: od.global,
                            base: None,
                            base_ref: od
                                .base
                                .as_ref()
                                .map(|(b, sp)| (b.clone().into_boxed_str(), *sp)),
                            type_params: declared_type_params_of(&od.type_params),
                            members: members.into(),
                            methods: methods.into(),
                            decl_span: stmt.1,
                        });
                    }
                    NodeKind::Access(ref path) => {
                        self.note_member_paths(path);
                        if let Some((name, span)) = path_deref_name(path.as_ref())
                            && let Some(symbol) = self.0.symbols.lookup(name, span)
                        {
                            self.0.uses.insert(span, symbol.id);
                        }
                    }
                    _ => (),
                }
            }
            fn visit_if_clause_block(&mut self, _block: &IfClause, enter: bool) {
                if enter {
                    self.0.symbols.enter(ScopeType::Default);
                } else {
                    self.0.symbols.exit();
                }
            }
            fn visit_if_clauses_block(&mut self, _block: &If, enter: bool) {
                if enter {
                    self.0.symbols.enter(ScopeType::Default);
                } else {
                    self.0.symbols.exit();
                }
            }
            fn visit_if_else_block(&mut self, _block: &If, enter: bool) {
                if enter {
                    self.0.symbols.enter(ScopeType::Default);
                } else {
                    self.0.symbols.exit();
                }
            }
            fn visit_match_else_block(&mut self, _block: &Match, enter: bool) {
                if enter {
                    self.0.symbols.enter(ScopeType::Default);
                } else {
                    self.0.symbols.exit();
                }
            }
            fn visit_match_clause_block(&mut self, _block: &MatchClause, enter: bool) {
                if enter {
                    self.0.symbols.enter(ScopeType::Default);
                } else {
                    self.0.symbols.exit();
                }
            }
            fn visit_func_block(&mut self, block: &FuncBody, enter: bool) {
                if enter {
                    self.0.symbols.enter(ScopeType::Function);
                    // `<T: num>` declares a type slot of this function. The body
                    // can read the name, but only in a type position, so it is
                    // declared as a type parameter rather than as a local.
                    for TypeParam((name, span), bound, default, ..) in block.1.iter() {
                        self.0.symbols.declare_type_param(
                            name.as_str(),
                            *span,
                            bound.as_ref().map(|b| b.to_string().into_boxed_str()),
                            default.as_ref().map(|d| d.to_string().into_boxed_str()),
                        );
                    }
                    // `type V = E` introduces a type, so it is declared here.
                    // `T: B` and `Concept(T)` name types that are declared
                    // elsewhere -- a type parameter, a local, a parameter -- so
                    // they are references to those and are left alone. A binding
                    // declared by a clause is recorded before the signature is
                    // read, which is why `where type C = T` can be used in the
                    // return annotation above it.
                    for clause in block.3.iter() {
                        // A destructuring introduces a type per name, each standing
                        // for the same source, so a hover on any of them answers
                        // the same way. A concept's outputs are types too and are
                        // readable in the signature and the body just like `type`.
                        let (names, source) = match clause {
                            WhereClause::Bind(names, value, _) => {
                                (names, value.to_string().into_boxed_str())
                            }
                            WhereClause::Match(names, ..) => {
                                (names, format!("match {names}").into_boxed_str())
                            }
                            WhereClause::Bound(..) | WhereClause::Require(..) => continue,
                        };
                        for name in destructuring::names(names) {
                            self.0.symbols.declare_type_binding(
                                name.0.as_str(),
                                name.1,
                                source.clone(),
                            );
                        }
                    }
                    for param in block.0.iter() {
                        match param {
                            Param::Named((name, span), ty, _) => {
                                self.0.symbols.declare_parameter(
                                    name.as_str(),
                                    *span,
                                    ty.as_ref().map_or(Type::Any, |ty| ty.as_type()),
                                );
                            }
                            Param::Destructure(pattern, ty, _) => {
                                let declared = ty.as_ref().map_or(Type::Any, |ty| ty.as_type());
                                for name in destructuring::names(pattern) {
                                    self.0.symbols.declare_parameter(
                                        name.0.as_str(),
                                        name.1,
                                        declared.clone(),
                                    );
                                }
                            }
                            Param::Var(..) | Param::Pack(..) => {}
                        }
                    }
                } else {
                    self.0.symbols.exit();
                }
            }
            fn visit_do_stmt_block(&mut self, _block: &NodeKind, enter: bool) {
                if enter {
                    self.0.symbols.enter(ScopeType::Default);
                } else {
                    self.0.symbols.exit();
                }
            }
            fn visit_do_expr_block(&mut self, _block: &NodeKind, enter: bool) {
                self.visit_do_stmt_block(_block, enter);
            }
            fn visit_loop_stmt_block(&mut self, _block: &NodeKind, enter: bool) {
                if enter {
                    self.0.symbols.enter(ScopeType::Loop);
                } else {
                    self.0.symbols.exit();
                }
            }
        }

        let mut visitors = ScopeVisitor(
            ScopeAnalysis::default(),
            chunk.source_info.clone().into(),
            vec![],
            config.clone(),
        );
        chunk.visit(&mut visitors);
        let mut analysis = visitors.0;
        analysis.chunk_doc = doc_text(&chunk.attrs);
        visitors.2.extend(resolve_bases(
            &mut analysis,
            chunk.source_info.clone().into(),
        ));
        ((config, analysis), visitors.2.into_iter())
    }
}

fn resolve_bases(analysis: &mut ScopeAnalysis, source: Arc<SourceInfo>) -> Vec<DukaSpannedError> {
    let mut errors = Vec::new();
    let by_name: HashMap<Box<str>, usize> = analysis
        .objects
        .iter()
        .enumerate()
        .map(|(i, o)| (o.name.clone(), i))
        .collect();
    for (i, obj) in analysis.objects.iter_mut().enumerate() {
        if let Some((name, span)) = obj.base_ref.clone() {
            match by_name.get(&name) {
                Some(kind) if *kind != i => obj.base = Some(*kind),
                _ => errors.push(DukaSpannedError {
                    kind: DukaSemanticError::UnknownBase(name).into(),
                    span,
                    level: Default::default(),
                    related: [].into(),
                    source_info: source.clone(),
                }),
            }
        }
    }
    for i in 0..analysis.objects.len() {
        if has_cycle(&analysis.objects, i) {
            let class = &analysis.objects[i];
            errors.push(DukaSpannedError {
                kind: DukaSemanticError::CircularExtends(class.name.clone()).into(),
                level: Default::default(),
                span: class
                    .base_ref
                    .as_ref()
                    .map(|(_, sp)| *sp)
                    .unwrap_or(class.decl_span),
                related: [].into(),
                source_info: source.clone(),
            });
        }
    }
    errors
}

fn has_cycle(objects: &[ObjectType], start: usize) -> bool {
    let mut seen = HashSet::new();
    let mut cur = objects[start].base;
    while let Some(id) = cur {
        if !seen.insert(id) {
            return true;
        }
        cur = match objects.get(id) {
            Some(o) => o.base,
            None => break,
        };
    }
    false
}

fn dotted_path(path: &Path) -> Option<String> {
    match path {
        Path::Base((name, _)) => Some(name.clone()),
        Path::Chain(base, suffix) => {
            let base = dotted_path(base)?;
            match suffix {
                PathSuffix::Dot((n, _)) | PathSuffix::Colon((n, _)) => Some(format!("{base}.{n}")),
                _ => None,
            }
        }
        Path::Expr(_) => None,
    }
}

fn path_deref_name(path: &Path) -> Option<(&str, Span)> {
    match path {
        Path::Chain(base, _) => path_deref_name(base),
        Path::Expr(_) => None,
        Path::Base((name, span)) => Some((name.as_str(), *span)),
    }
}

fn method_sig(body: &FuncBody) -> FunctionType {
    // a name one of the signature's own type parameters declared answers as
    // that parameter, so the call site can solve for it
    let param_of = |ty: &TypeDesc| -> Option<Box<str>> {
        let inner = match ty {
            TypeDesc::Nilable(i) | TypeDesc::NonNil(i) => i.as_ref(),
            other => other,
        };
        let TypeDesc::Named(name, _) = inner else {
            return None;
        };
        body.1
            .iter()
            .any(|TypeParam((n, _), ..)| n.as_str() == &**name)
            .then(|| name.clone())
    };
    let var_of = |name: &str| -> Type {
        body.1
            .iter()
            .position(|TypeParam((n, _), ..)| n.as_str() == name)
            .map(Type::Var)
            .unwrap_or_else(|| Type::Param(name.into()))
    };
    FunctionType {
        params: body
            .named_params()
            .map(|(_, ty)| match ty {
                Some(ty) => param_of(ty)
                    .map(|name| var_of(&name))
                    .unwrap_or_else(|| ty.as_type()),
                None => Type::Any,
            })
            .collect(),
        required_params: {
            let named = body.0.iter().filter(|p| p.name().is_some()).count();
            let defaults = body.0.iter().filter(|p| p.default().is_some()).count();
            (defaults > 0).then_some(named - defaults)
        },
        var_arg: body.has_var_arg(),
        var_arg_bind: body.var_arg_bind().map(|(n, _)| n.clone().into_boxed_str()),
        returns: body
            .2
            .as_ref()
            .map(|r| {
                r.tys
                    .iter()
                    .filter_map(|t| {
                        param_of(t)
                            .map(|name| var_of(&name))
                            .or_else(|| t.base_type())
                    })
                    .collect()
            })
            .unwrap_or_default(),
        return_var_arg: body
            .2
            .as_ref()
            .is_some_and(|r| r.var_arg || r.var_arg_bind.is_some())
            .then(|| Box::new(Type::Any)),
        return_var_arg_bind: body
            .2
            .as_ref()
            .and_then(|r| r.var_arg_bind.as_ref())
            .map(|(n, _)| n.clone().into_boxed_str()),
        type_vars: body
            .1
            .iter()
            .map(
                |TypeParam((name, _), bound, default, mode, behavior)| TypeVar {
                    name: name.clone().into_boxed_str(),
                    bound: bound.as_ref().map(|b| Box::new(b.as_type())),
                    default: default.as_ref().map(|d| Box::new(d.as_type())),
                    behavior: behavior.into_type_var(),
                    mode: match mode {
                        TypeParamMode::Fixed => TypeVarMode::Fixed,
                        TypeParamMode::Pack => TypeVarMode::Pack,
                    },
                },
            )
            .collect(),
        decl: make_fn_decl(body),
        ..Default::default()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeAnalyzer<'a> {
    builtins: &'a [BuiltinInfo],
    checker: TypeChecker,
}

impl<'a> TypeAnalyzer<'a> {
    /// 用运行时注册表和默认的类型 builtin 上下文构造。
    pub fn new(builtins: &'a [BuiltinInfo]) -> Self {
        Self {
            builtins,
            checker: TypeChecker::default(),
        }
    }

    /// 由宿主提供自己的类型 builtin 上下文。
    pub fn with_type_context(builtins: &'a [BuiltinInfo], ctx: TypeBuiltinsContext) -> Self {
        Self {
            builtins,
            checker: TypeChecker::with_type_context(ctx),
        }
    }
}

impl DukaTypeChecker for TypeAnalyzer<'_> {
    type InputType = DukaChunk;
    type InputData = AnalyzerData;
    type OutputData = CheckerData;
    type ProviderType<'a> = Option<&'a dyn DukaSourceProvider>;

    fn check(
        &self,
        chunk: &crate::parser::ast::DukaChunk,
        data: AnalyzerData,
        provider: Option<&dyn DukaSourceProvider>,
    ) -> (Self::OutputData, Vec<DukaSpannedError>) {
        let (cfg, mut analysis) = data;
        let mut errors = inject_type_prelude(&mut analysis);
        inject_builtins(&mut analysis, self.builtins, &cfg);
        inject_type_builtins(&mut analysis, &cfg, self.checker.type_context());
        let (data, errors2) = self.checker.check(chunk, (cfg, analysis), provider);
        errors.extend(errors2);
        (data, errors)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BasicAnalyzer;
impl DukaAnalyzer for BasicAnalyzer {
    type InputType = DukaChunk;
    type InputData = AnalyzerData;
    type OutputData = AnalyzerData;

    fn analyze(
        &self,
        chunk: &Self::InputType,
        data: Self::InputData,
    ) -> (Self::OutputData, impl Iterator<Item = DukaSpannedError>) {
        let errors = check(
            &mut LabelChecker::new(chunk.source_info.clone(), &data),
            chunk,
        )
        .into_iter()
        .chain(check(
            &mut LoopChecker::new(chunk.source_info.clone(), &data),
            chunk,
        ))
        .chain(check(
            &mut VarArgChecker::new(chunk.source_info.clone(), &data),
            chunk,
        ));
        (data, errors)
    }
}

/// What a rewrite hands back to the stages that run after it.
///
/// An `object` is sugar: the desugarer turns it into a table and a set of
/// closures, and nothing after the rewrite can read the class back out of that.
/// So the rewrite records what it saw, and the analysis is built from this rather
/// than from a form it is not supposed to know.
#[derive(Debug, Clone, Default)]
pub struct AdaptedData {
    pub objects: Vec<ObjectDef>,
    pub enums: Vec<EnumDef>,
    pub exports: Vec<Node>,
    pub pattern_variants: Vec<PatternVariant>,
}

impl AdaptedData {
    #[must_use]
    pub fn seed(
        self,
        analysis: &mut ScopeAnalysis,
        source_info: Arc<SourceInfo>,
    ) -> Option<DukaSpannedError> {
        let attr = seed_objects(analysis, &self.objects)
            .err()
            .or_else(|| seed_enums(analysis, &self.enums).err());
        analysis.object_defs = self.objects.clone();
        analysis.enum_defs = self.enums;
        analysis.pattern_variants = self.pattern_variants;
        // The classes that were just pushed carry the name they extend and not the
        // link to it: `seed_objects` only knows what the rewrite recorded. Without
        // this the table the type checker reads has `base: None` on every class,
        // and `Type::accepts` can only ever compare a class with itself.
        let base = resolve_bases(analysis, source_info.clone())
            .into_iter()
            .next();
        analysis.exports = self.exports;

        match (attr, base) {
            (Some((kind, span, msg)), _) => Some(DukaSpannedError {
                kind: DukaSemanticError::from_attr_error(kind, msg).into(),
                span,
                level: Default::default(),
                source_info,
                related: [].into(),
            }),
            (None, Some(e)) => Some(e),
            (None, None) => None,
        }
    }
}

/// A rewrite, chained with the one after it.
///
/// Same shape as [`AnalyzerChain`]: the outputs come back as a pair so a chain
/// hands every stage's own data to whoever asked for the chain.
pub struct AdapterChain<A: DukaAdapter, B: DukaAdapter>(pub A, pub B);

#[derive(Debug, Clone, PartialEq)]
pub struct EmptyAdapter;
impl DukaAdapter for EmptyAdapter {
    type InputType = DukaChunk;
    type OutputData = AdaptedData;

    fn adapt(
        &self,
        _: &mut Self::InputType,
    ) -> (Self::OutputData, impl Iterator<Item = DukaSpannedError>) {
        (AdaptedData::default(), std::iter::empty())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Adapter;
impl DukaAdapter for Adapter {
    type InputType = DukaChunk;
    type OutputData = AdaptedData;

    fn adapt(
        &self,
        chunk: &mut Self::InputType,
    ) -> (Self::OutputData, impl Iterator<Item = DukaSpannedError>) {
        let mut a = transform(
            &mut MeaninglessTransformer::new(chunk.source_info.clone()),
            chunk,
        );
        a.extend(transform(
            &mut ParamDestructureDesugar::new(chunk.source_info.clone()),
            chunk,
        ));
        a.extend(transform(
            &mut ParamDefaultDesugar::new(chunk.source_info.clone()),
            chunk,
        ));
        let pattern_variants = collect_pattern_variants(chunk);
        let mut desugar = DesugarTransformer::new(chunk.source_info.clone());
        let b = transform(&mut desugar, chunk);
        let mut ex = ExportDesugarer::new();
        ex.run(chunk);
        let c = transform(
            &mut CalcFoldTransformer::new(chunk.source_info.clone()),
            chunk,
        );
        a.extend(b);
        a.extend(c);
        (
            AdaptedData {
                objects: desugar.objects().to_vec(),
                enums: desugar.enums().to_vec(),
                exports: ex.exported().to_vec(),
                pattern_variants,
            },
            a.into_iter(),
        )
    }
}

pub fn seed_objects(
    analysis: &mut ScopeAnalysis,
    objects: &[ObjectDef],
) -> Result<(), (AttrError, Span, String)> {
    for od in objects {
        let id = analysis.objects.len();
        let name = od.name.0.clone().into_boxed_str();
        let owner = analysis
            .symbols
            .declare_object_class(name.clone(), od.name.1, od.global, id);

        analysis
            .symbols
            .set_attributes(owner, attributes::from_attrs(&od.attrs, AttrUsage::Object)?);

        let mut members = vec![];
        for p in od.properties.iter() {
            let ObjectProperty::NameValue(n, _, ty) = p else {
                continue;
            };
            let ty = ty.clone().unwrap_or(TypeDesc::Pure(Type::Any));
            analysis
                .symbols
                .declare_field(n.0.as_str(), n.1, ty.as_type(), owner);
            members.push(ObjectMember {
                name: n.0.clone().into_boxed_str(),
                ty,
                span: n.1,
            });
        }
        let mut methods = vec![];
        for (is_static, list) in [(true, &od.static_methods), (false, &od.methods)] {
            for (name, _, body) in list.iter() {
                methods.push(ObjectMethod {
                    name: name.0.clone().into_boxed_str(),
                    sig: method_sig(body),
                    span: name.1,
                    body_span: func_body_span(body),
                    is_static: is_static && !is_metamethod_name(&name.0),
                });
            }
        }
        analysis.objects.push(ObjectType {
            name,
            global: od.global,
            base: None,
            base_ref: od
                .base
                .as_ref()
                .map(|(b, sp)| (b.clone().into_boxed_str(), *sp)),
            type_params: declared_type_params_of(&od.type_params),
            members: members.into(),
            methods: methods.into(),
            decl_span: object_span(od),
        });
    }
    Ok(())
}

fn expr_label(e: &crate::parser::ast::Expr) -> String {
    use crate::parser::ast::{Field, NodeKind};
    match &e.0 {
        NodeKind::Literal(cv) => match cv {
            duka_shared::value::ConstValue::String(s) => {
                format!("\"{}\"", String::from_utf8_lossy(s))
            }
            other => other.to_string(),
        },
        NodeKind::Table(fields) => {
            let inner = fields
                .iter()
                .map(|f| match f {
                    Field::NameValue(n, v, _) => format!("{} = {}", n.0, expr_label(v)),
                    Field::KeyValue(k, v, _) => format!("[{}] = {}", expr_label(k), expr_label(v)),
                    Field::Value(v) => expr_label(v),
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{ {inner} }}")
        }
        NodeKind::Array(items) => format!(
            "[{}]",
            items.iter().map(expr_label).collect::<Vec<_>>().join(", ")
        ),
        NodeKind::Unary(v, op) => format!("{op}{}", expr_label(v)),
        NodeKind::Binary(l, r, op) => format!("{} {op} {}", expr_label(l), expr_label(r)),
        NodeKind::Access(p) => p.to_string(),
        _ => "...".to_owned(),
    }
}

fn pattern_variant_of(path: &crate::parser::ast::Path) -> Option<PatternVariant> {
    use crate::parser::ast::{Path, PathSuffix};
    fn base(path: &Path) -> Option<&str> {
        match path {
            Path::Base((n, _)) => Some(n.as_str()),
            Path::Chain(b, _) => base(b),
            _ => None,
        }
    }
    let (Some(en), Path::Chain(_, PathSuffix::Dot((variant, span)))) = (base(path), path) else {
        return None;
    };
    Some(PatternVariant {
        span: *span,
        enum_name: en.to_owned().into_boxed_str(),
        variant: variant.clone().into_boxed_str(),
    })
}

pub fn collect_pattern_variants(chunk: &crate::parser::ast::DukaChunk) -> Vec<PatternVariant> {
    use crate::parser::ast::{Destructuring, NodeKind, PatternTerm};
    struct Walk(Vec<PatternVariant>);
    impl Visitor for Walk {
        fn visit_node(&mut self, node: &crate::parser::ast::Node) {
            match &node.0 {
                NodeKind::Match(m) => {
                    for clause in m.1.iter() {
                        collect_term(&clause.0.0, &mut self.0);
                    }
                }
                NodeKind::Destructing(d, ..) => collect_destruct(d, &mut self.0),
                _ => {}
            }
        }
    }
    fn collect_term(term: &PatternTerm, out: &mut Vec<PatternVariant>) {
        match term {
            PatternTerm::Variant(path, ..) => {
                if let Some(v) = pattern_variant_of(path) {
                    out.push(v);
                }
            }
            PatternTerm::Compound(l, r, _) => {
                collect_term(l, out);
                collect_term(r, out);
            }
            PatternTerm::Not(inner) => collect_term(inner, out),
            PatternTerm::Table(fields) => {
                for f in fields.iter() {
                    match f {
                        PatternFieldTerm::Named(_, t) | PatternFieldTerm::Expr(_, t) => {
                            collect_term(t, out)
                        }
                        PatternFieldTerm::Array(a) => {
                            if let PatternArrayTerm::Term(t) = a {
                                collect_term(t, out);
                            }
                        }
                    }
                }
            }
            PatternTerm::Array(items) => {
                for i in items.iter() {
                    if let PatternArrayTerm::Term(t) = i {
                        collect_term(t, out);
                    }
                }
            }
            _ => {}
        }
    }
    fn collect_destruct(d: &Destructuring, out: &mut Vec<PatternVariant>) {
        if let Destructuring::Variant(path, ..) = d
            && let Some(v) = pattern_variant_of(path)
        {
            out.push(v);
        }
    }
    let mut w = Walk(vec![]);
    chunk.visit(&mut w);
    w.0
}

pub fn seed_enums(
    analysis: &mut ScopeAnalysis,
    enums: &[EnumDef],
) -> Result<(), (AttrError, Span, String)> {
    for ed in enums {
        let id = analysis.enums.len();
        let name = ed.name.0.clone().into_boxed_str();
        let owner = analysis
            .symbols
            .declare_enum(name.clone(), ed.name.1, ed.global, id);
        analysis
            .symbols
            .set_attributes(owner, attributes::from_attrs(&ed.attrs, AttrUsage::Enum)?);
        let is_flags = has_attr(&ed.attrs, catt::FLAGS);
        let variants = ed
            .variants
            .iter()
            .enumerate()
            .map(|(idx, v)| {
                let (n, params, param_names) = match v {
                    EnumVariant::Field(n, _) => (n, None, vec![]),
                    EnumVariant::Value(n, _) => (
                        n,
                        None,
                        ed.params
                            .iter()
                            .filter_map(|p| p.name().map(|n| n.0.clone().into_boxed_str()))
                            .collect::<Vec<_>>(),
                    ),
                    EnumVariant::Function(n, ps, named) => {
                        let params = if *named {
                            let fields = ps
                                .iter()
                                .filter_map(|p| match p {
                                    Param::Named(n, ty, _) => Some(TypeField::new(
                                        n.0.clone().into_boxed_str(),
                                        n.1,
                                        ty.clone().unwrap_or(TypeDesc::Pure(Type::Any)),
                                    )),
                                    _ => None,
                                })
                                .collect::<Vec<_>>();
                            vec![TypeDesc::TypeTable(fields.into())]
                        } else {
                            ps.iter()
                                .map(|p| match p {
                                    Param::Named(_, ty, _) => {
                                        ty.clone().unwrap_or(TypeDesc::Pure(Type::Any))
                                    }
                                    _ => TypeDesc::Pure(Type::Any),
                                })
                                .collect::<Vec<_>>()
                        };
                        let names = ps
                            .iter()
                            .filter_map(|p| p.name().map(|n| n.0.clone().into_boxed_str()))
                            .collect::<Vec<_>>();
                        (n, Some(params.into_boxed_slice()), names)
                    }
                };
                let value = if is_flags && matches!(v, EnumVariant::Field(_, None)) {
                    Some(format!("{}", 1usize << idx).into_boxed_str())
                } else {
                    match v {
                        EnumVariant::Field(_, Some(e)) => Some(expr_label(e).into_boxed_str()),
                        EnumVariant::Value(_, args) if !args.is_empty() => Some(
                            args.iter()
                                .map(expr_label)
                                .collect::<Vec<_>>()
                                .join(", ")
                                .into_boxed_str(),
                        ),
                        _ => None,
                    }
                };
                EnumVariantInfo {
                    name: n.0.clone().into_boxed_str(),
                    span: n.1,
                    params,
                    param_names: param_names.into(),
                    value,
                }
            })
            .collect();
        let object_id = if ed.params.is_empty() {
            None
        } else {
            let id = analysis.objects.len();
            let members = ed
                .params
                .iter()
                .filter_map(|p| {
                    let Param::Named(n, ty, _) = p else {
                        return None;
                    };
                    Some(ObjectMember {
                        name: n.0.clone().into_boxed_str(),
                        ty: ty.clone().unwrap_or(TypeDesc::Pure(Type::Any)),
                        span: n.1,
                    })
                })
                .collect::<Vec<_>>();
            analysis.objects.push(ObjectType {
                name: name.clone(),
                global: ed.global,
                base: None,
                base_ref: None,
                type_params: declared_type_params_of(&ed.type_params),
                members: members.into(),
                methods: [].into(),
                decl_span: ed.name.1,
            });
            Some(id)
        };
        analysis.enums.push(EnumType {
            name,
            global: ed.global,
            type_params: declared_type_params_of(&ed.type_params),
            repr: ed.repr.clone(),
            flags: has_attr(&ed.attrs, catt::FLAGS),
            params: ed.params.clone(),
            object_id,
            variants,
            decl_span: ed.name.1,
        });
    }
    Ok(())
}

/// Immutable check
pub fn check<V: Visitor>(visitor: &mut V, input: &DukaChunk) -> Vec<DukaSpannedError> {
    input.visit(visitor);
    visitor.report().collect()
}
/// Mutable transform
pub fn transform<V: VisitorMut>(
    visitor_mut: &mut V,
    input: &mut DukaChunk,
) -> Vec<DukaSpannedError> {
    input.visit_mut(visitor_mut);
    visitor_mut.report().collect()
}
