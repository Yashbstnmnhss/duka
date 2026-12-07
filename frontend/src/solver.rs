//! Constraint solving for generic type parameters
//!
//! The solver only knows about [`Type`] and a set of declared variables, it has
//! no notion of functions, scopes or modules, so it can be reasoned about (and
//! tested) on its own.

use std::collections::HashMap;

use duka_shared::dtype::{
    DukaType, FunctionType, Type, TypeKind, TypeVar, TypeVarBehavior, TypeVarMode, map_type,
};
use duka_shared::errors::Span;

use crate::analyzer::objects::{self, ObjectType};

/// A type variable declared by a generic signature
#[derive(Debug, Clone)]
pub struct VarDecl {
    pub name: Box<str>,
    /// `T: bound`, the bound may mention other variables
    pub bound: Option<Type>,
    /// `T = default`, used when nothing else determines the variable
    pub default: Option<Type>,
    pub span: Span,
    /// `...Ts` takes the remaining type arguments as a list rather than one type
    pub mode: TypeVarMode,
    /// `const T`: the variable wants what the argument *is*, not the type the
    /// argument widens to.
    ///
    /// The solver has no way to act on this -- by the time it is handed a list
    /// of types the literal is gone -- so it is read by whoever pairs the
    /// arguments up, and kept here because that is where a variable is.
    pub behavior: TypeVarBehavior,
}

/// `T = candidate`, produced by pairing a parameter type with an argument type
#[derive(Debug, Clone)]
struct Equality {
    var: Box<str>,
    candidate: Type,
    span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Diagnostic {
    /// a variable collected two candidates that do not agree
    Ambiguous {
        name: Box<str>,
        first: Type,
        second: Type,
        span: Span,
    },
    /// a candidate does not satisfy the declared bound
    BoundViolated {
        name: Box<str>,
        bound: Type,
        candidate: Type,
        span: Span,
    },
    /// explicit type arguments do not line up with the declaration
    ArityMismatch {
        expected: usize,
        given: usize,
        span: Span,
    },
}

#[derive(Debug, Clone, Default)]
pub struct Solution {
    pub bindings: HashMap<Box<str>, Type>,
    pub diagnostics: Vec<Diagnostic>,
    /// the call this solution came from, so a diagnostic can point at the call
    /// rather than at the type parameter's declaration
    pub span: Span,
}

/// The marker a call's own variables carry.
///
/// A signature is written once and called from everywhere, so its `T` and a
/// `T` in the calling scope are different variables that happen to share a
/// name. Renaming the callee's for the duration of one solve keeps them apart;
/// the marker is not something a declaration can spell, so nothing collides.
const FRESH: char = '\u{1}';

/// [`freshen`]'s name for one variable.
fn fresh_name(name: &str) -> Box<str> {
    format!("{name}{FRESH}").into_boxed_str()
}

fn rename_params(t: &Type, map: &HashMap<Box<str>, Box<str>>) -> Type {
    let rename_name =
        |n: &Box<str>| -> Box<str> { map.get(n).cloned().unwrap_or_else(|| n.clone()) };
    map_type(t, &mut |leaf| match &leaf.kind {
        TypeKind::Param(n) => map.get(n).map(|n| Type::Param(n.clone())),
        // A function type keeps its pack names in fields rather than in types,
        // and a `fn() -> ...Rs` is exactly where a pack is named. The whole
        // shape is rebuilt here so those fields are renamed with the rest.
        TypeKind::Function(Some(ft)) => Some(Type::Function(Some(FunctionType {
            params: ft.params.iter().map(|p| rename_params(p, map)).collect(),
            required_params: ft.required_params,
            var_arg: ft.var_arg,
            var_arg_bind: ft.var_arg_bind.as_ref().map(rename_name),
            returns: ft.returns.iter().map(|r| rename_params(r, map)).collect(),
            return_var_arg: ft
                .return_var_arg
                .as_deref()
                .map(|r| Box::new(rename_params(r, map))),
            return_var_arg_bind: ft.return_var_arg_bind.as_ref().map(rename_name),
            type_vars: ft
                .type_vars
                .iter()
                .map(|v| TypeVar {
                    name: rename_name(&v.name),
                    bound: v.bound.as_deref().map(|b| Box::new(rename_params(b, map))),
                    default: v
                        .default
                        .as_deref()
                        .map(|d| Box::new(rename_params(d, map))),
                    behavior: v.behavior,
                    mode: v.mode,
                })
                .collect(),
            decl: ft.decl.clone(),
            effects: ft.effects,
        }))),
        _ => None,
    })
}

/// A signature whose variables are renamed for one call, with the map from
/// each fresh name back to the declared one.
///
/// Solving pairs the callee's formals with the caller's actuals. Both are
/// written with names, and the same name in both is not the same variable, so
/// the callee's are renamed first and the answer is renamed back.
pub fn freshen(ft: &FunctionType) -> (FunctionType, HashMap<Box<str>, Box<str>>) {
    let mut back = HashMap::new();
    let mut forward = HashMap::new();
    for v in ft.type_vars.iter() {
        let fresh = fresh_name(&v.name);
        forward.insert(v.name.clone(), fresh.clone());
        back.insert(fresh, v.name.clone());
    }
    if forward.is_empty() {
        return (ft.clone(), back);
    }
    let rename = |t: &Type| rename_params(t, &forward);
    // A pack's name is a variable too, and the solver files the tail under it.
    let rename_var = |n: &Box<str>| forward.get(n).cloned().unwrap_or_else(|| n.clone());
    (
        FunctionType {
            params: ft.params.iter().map(rename).collect(),
            returns: ft.returns.iter().map(rename).collect(),
            return_var_arg: ft.return_var_arg.as_deref().map(|t| Box::new(rename(t))),
            var_arg_bind: ft.var_arg_bind.as_ref().map(rename_var),
            return_var_arg_bind: ft.return_var_arg_bind.as_ref().map(rename_var),
            type_vars: ft
                .type_vars
                .iter()
                .map(|v| TypeVar {
                    name: forward[&v.name].clone(),
                    bound: v.bound.as_deref().map(|t| Box::new(rename(t))),
                    default: v.default.as_deref().map(|t| Box::new(rename(t))),
                    behavior: v.behavior,
                    mode: v.mode,
                })
                .collect(),
            ..ft.clone()
        },
        back,
    )
}

/// Collects constraints for one generic signature and solves them
#[derive(Debug, Default)]
pub struct Solver<'a> {
    vars: Vec<VarDecl>,
    equalities: Vec<Equality>,
    solution: Solution,
    objects: &'a [ObjectType],
    /// `strictFunctionTypes`: which direction two signatures are read in when
    /// a candidate binding has to stand for the known one.
    fn_types: bool,
}

impl<'a> Solver<'a> {
    pub fn new(vars: Vec<VarDecl>) -> Self {
        Self {
            vars,
            equalities: vec![],
            solution: Solution::default(),
            objects: &[],
            fn_types: true,
        }
    }

    /// The class table the solver could not have on its own: `Type::Object.base`
    /// is an `ObjectId`, an index into the table, and two classes standing in
    /// for each other is the one thing `Type::accepts` cannot settle.
    pub fn with_objects(mut self, objects: &'a [ObjectType]) -> Self {
        self.objects = objects;
        self
    }

    /// The strictness the caller reads signatures with: off puts the pair back
    /// to the relaxed direction, matching the checker that asked for the solve.
    pub fn with_fn_types(mut self, fn_types: bool) -> Self {
        self.fn_types = fn_types;
        self
    }

    /// Ties a declared parameter list to the argument types of a call
    pub fn constrain_call(&mut self, formals: &[Type], actuals: &[Type], span: Span) {
        for (formal, actual) in formals.iter().zip(actuals.iter()) {
            self.collect(formal, actual, span);
        }
    }

    /// Ties a rest parameter's annotation to the tuple of the call's tail
    pub fn constrain_tail(&mut self, formal: &Type, tail: &Type, span: Span) {
        self.collect(formal, tail, span);
    }

    /// Solves the collected constraints, `given` are the explicit type arguments
    /// and take precedence over anything the call site implies
    pub fn solve(&mut self, given: Vec<Type>, call_span: Span) -> &Solution {
        self.solution.span = call_span;
        let inferred = given.is_empty();
        if !given.is_empty() {
            // A pack takes whatever is left over, so the count that has to line
            // up is the count of the fixed parameters before it. Zero for a
            // signature that is nothing but a pack, which is legal and means "all
            // of the type arguments, as a list".
            let fixed = self
                .vars
                .iter()
                .filter(|v| v.mode == TypeVarMode::Fixed)
                .count();
            // The upper bound is only a bound when nothing absorbs the rest. A
            // pack exists precisely to take however many type arguments are
            // written past it, so counting the declared parameters as a ceiling
            // made `<...Ts>` reject the second argument and every one after it --
            // a pack that could hold exactly one thing.
            //
            // `fixed` is the real requirement and does not move: a signature
            // `<T, ...Ts>` still needs one type for `T`.
            let absorbs_rest = self
                .vars
                .last()
                .is_some_and(|v| v.mode == TypeVarMode::Pack);
            if given.len() < fixed || (!absorbs_rest && given.len() > self.vars.len()) {
                self.solution.diagnostics.push(Diagnostic::ArityMismatch {
                    expected: fixed,
                    given: given.len(),
                    span: call_span,
                });
            } else {
                let mut rest = given.iter();
                for var in &self.vars {
                    // The pack is last, so everything not yet taken is its list.
                    // The list is a `Type::TypeTuple` like any other, which is
                    // what lets `Ts` be indexed, concatenated and counted with
                    // the operations that already work on tuples.
                    let ty = match var.mode {
                        TypeVarMode::Fixed => match rest.next() {
                            Some(ty) => ty.clone(),
                            None => Type::Any,
                        },
                        TypeVarMode::Pack => {
                            Type::TypeTuple(rest.by_ref().cloned().collect(), None)
                        }
                    };
                    self.solution.bindings.insert(var.name.clone(), ty);
                }
            }
        }
        if self.solution.diagnostics.is_empty() {
            // explicit type arguments replace inference, only the declared
            // bounds are still checked against them
            if inferred {
                for _ in 0..=self.vars.len() {
                    let mut changed = self.solve_equalities();
                    changed |= self.solve_bounds_forward();
                    changed |= self.solve_bounds_inverse();
                    if !changed {
                        break;
                    }
                }
            }
            self.check_bounds();
        }
        // a default may mention other variables (`U = array<T>`), so it is
        // substituted with whatever is known by the time we reach it, which is
        // why the variables are finalized in declaration order
        for var in &self.vars {
            if !self.solution.bindings.contains_key(&var.name) {
                let fallback = match &var.default {
                    Some(default) => self.substitute(default),
                    None => Type::Any,
                };
                self.solution.bindings.insert(var.name.clone(), fallback);
            }
        }
        &self.solution
    }

    /// Replaces every bound variable inside a type
    ///
    /// The bindings are all this needs and nothing else, so it lives on the
    /// solution rather than on the solver. That is what lets a caller hold the
    /// solution while reading a signature: `solve` hands back a borrow of the
    /// solver, so the solver cannot be lent out a second time at the same time.
    pub fn substitute(&self, ty: &Type) -> Type {
        self.solution.substitute(ty)
    }

    /// The return slots of `ft` read through this call's solution
    pub fn returns_of(&self, ft: &FunctionType) -> (Vec<Type>, Option<Box<Type>>) {
        self.solution.returns_of(ft)
    }

    fn is_var(&self, name: &str) -> bool {
        self.vars.iter().any(|v| v.name.as_ref() == name)
    }

    /// Whether a type carries enough information to constrain a variable, an
    /// opaque argument can neither infer nor be checked against a formal type
    pub fn has_info(ty: &Type) -> bool {
        match &(ty).kind {
            TypeKind::Any
            | TypeKind::Unknown
            | TypeKind::Nil
            | TypeKind::Never
            | TypeKind::Array(None) => false,
            TypeKind::Table(None, None, None) => false,
            _ => true,
        }
    }

    /// Whether a type mentions any declared variable
    fn mentions(&self, ty: &Type) -> bool {
        match &(ty).kind {
            TypeKind::Param(name) => self.is_var(name),
            TypeKind::Array(inner) => inner.as_deref().is_some_and(|t| self.mentions(t)),
            TypeKind::Table(k, v, mt) => {
                k.as_deref().is_some_and(|t| self.mentions(t))
                    || v.as_deref().is_some_and(|t| self.mentions(t))
                    || mt.as_deref().is_some_and(|t| self.mentions(t))
            }
            TypeKind::Union(ts) => ts.iter().any(|t| self.mentions(t)),
            TypeKind::Tuple(ts, rest) => ts.iter().chain(rest.as_deref()).any(|t| self.mentions(t)),
            TypeKind::Record(fields, _) => fields.iter().any(|(_, t)| self.mentions(t)),
            TypeKind::Object { args, .. } => args.iter().any(|t| self.mentions(t)),
            TypeKind::Function(Some(ft)) => {
                ft.params
                    .iter()
                    .chain(ft.returns.iter())
                    .any(|t| self.mentions(t))
                    // the name sits outside the slots but still holds a variable
                    || ft
                        .return_var_arg_bind
                        .as_deref()
                        .is_some_and(|b| self.is_var(b))
            }
            TypeKind::Recursive(inner) => self.mentions(inner),
            _ => false,
        }
    }

    /// The element types an array argument holds.
    ///
    /// A nilable array is a union with `nil`, and the `nil` is not an element
    /// type: the union says the argument may be nothing at all, not that it
    /// holds nothing.
    fn array_elements(actual: &Type) -> Vec<Type> {
        match &(actual.structural_base()).kind {
            TypeKind::Array(Some(inner)) => vec![*(*inner).clone()],
            TypeKind::Tuple(items, _) => items.clone(),
            TypeKind::Union(members) => members.iter().flat_map(Self::array_elements).collect(),
            _ => vec![],
        }
    }

    /// The key and value types a table argument holds, one pair per member of
    /// a union, so that a nilable table is read as the table it wraps.
    fn table_parts(actual: &Type) -> Vec<(Option<Type>, Option<Type>)> {
        match &(actual.structural_base()).kind {
            TypeKind::Table(k, v, _) => vec![(k.as_deref().cloned(), v.as_deref().cloned())],
            TypeKind::Record(fields, _) => {
                vec![(None, Some(Type::TypeTable(fields.clone(), None)))]
            }
            TypeKind::Union(members) => members.iter().flat_map(Self::table_parts).collect(),
            _ => vec![],
        }
    }

    /// Pairs a declared parameter type with an argument type and records every
    /// `T = candidate` it implies. Shapes that do not line up are skipped on
    /// purpose: the caller reports them when it checks the argument itself, so a
    /// mismatch is reported exactly once.
    fn collect(&mut self, formal: &Type, actual: &Type, span: Span) {
        if !Self::has_info(actual) {
            return;
        }
        match &(formal).kind {
            TypeKind::Param(name) if self.is_var(name) => {
                self.equalities.push(Equality {
                    var: name.clone(),
                    candidate: actual.clone(),
                    span,
                });
            }
            TypeKind::Array(formal_inner) => {
                let elements = Self::array_elements(actual);
                if let Some(formal_inner) = formal_inner
                    && !elements.is_empty()
                {
                    // an argument that may hold several types says the variable
                    // is one of them, not that it is any one of them
                    let element = Type::from_union_kept(elements);
                    self.collect(formal_inner, &element, span);
                }
            }
            TypeKind::Table(formal_k, formal_v, _) => {
                let key_info = formal_k.as_deref().is_some_and(Self::has_info);
                let value_info = formal_v.as_deref().is_some_and(Self::has_info);
                for (actual_k, actual_v) in Self::table_parts(actual) {
                    if key_info
                        && let (Some(fk), Some(ak)) = (formal_k.as_deref(), actual_k.as_ref())
                    {
                        self.collect(fk, ak, span);
                    }
                    if value_info
                        && let (Some(fv), Some(av)) = (formal_v.as_deref(), actual_v.as_ref())
                    {
                        self.collect(fv, av, span);
                    }
                }
            }
            TypeKind::Record(formals, _) => {
                if let TypeKind::Record(actuals, _) = &(actual).kind {
                    for (key, formal) in formals.iter() {
                        if let Some((_, actual)) = actuals.iter().find(|(k, _)| k == key) {
                            self.collect(formal, actual, span);
                        }
                    }
                }
            }
            TypeKind::Tuple(formals, _) => match &(actual).kind {
                TypeKind::Tuple(actuals, _) => {
                    for (formal, actual) in formals.iter().zip(actuals.iter()) {
                        self.collect(formal, actual, span);
                    }
                }
                TypeKind::Array(Some(actual)) => {
                    let actuals = match &(**actual).kind {
                        TypeKind::Union(members) => members.to_vec(),
                        other => vec![DukaType::new(other.clone())],
                    };
                    for (formal, actual) in formals.iter().zip(actuals.iter()) {
                        self.collect(formal, actual, span);
                    }
                }
                _ => {}
            },
            TypeKind::Object {
                id: formal_id,
                args: formal_args,
                ..
            } => {
                if let TypeKind::Object {
                    id: actual_id,
                    args: actual_args,
                    ..
                } = &(actual).kind
                    && formal_id == actual_id
                {
                    for (formal, actual) in formal_args.iter().zip(actual_args.iter()) {
                        self.collect(formal, actual, span);
                    }
                }
            }
            TypeKind::Function(Some(formal_fn)) => {
                if let TypeKind::Function(Some(actual_fn)) = &(actual).kind {
                    if let Some(eq) = self.return_pack_equality(formal_fn, actual_fn, span) {
                        self.equalities.push(eq);
                    }
                    for (formal, actual) in formal_fn.params.iter().zip(actual_fn.params.iter()) {
                        self.collect(formal, actual, span);
                    }
                    for (formal, actual) in formal_fn.returns.iter().zip(actual_fn.returns.iter()) {
                        self.collect(formal, actual, span);
                    }
                }
            }
            // a union contributes whichever member carries variables, `nil`
            // members and concrete members simply produce nothing
            TypeKind::Union(formals) => {
                for formal in formals.clone() {
                    if self.mentions(&formal) {
                        self.collect(&formal, actual, span);
                    }
                }
            }
            TypeKind::Recursive(inner) => self.collect(inner, actual, span),
            _ => {}
        }
    }

    /// The concrete returns past the template's fixed slots: what a bare
    /// `...Rs` or a trailing `(bool, ...Rs)` binds to.
    fn return_pack_equality(
        &self,
        template: &FunctionType,
        concrete: &FunctionType,
        span: Span,
    ) -> Option<Equality> {
        let bind = template
            .return_var_arg_bind
            .as_deref()
            .filter(|b| self.is_var(b))?;
        let skip = template.returns.len().min(concrete.returns.len());
        Some(Equality {
            var: bind.into(),
            candidate: Type::TypeTuple(
                concrete.returns[skip..].to_vec(),
                concrete.return_var_arg.clone(),
            ),
            span,
        })
    }

    /// `T = candidate`, the first binding wins, a compatible later candidate
    /// widens it and an incompatible one makes the variable ambiguous
    fn bind(&mut self, var: &str, candidate: Type, span: Span) -> bool {
        if !Self::has_info(&candidate) {
            return false;
        }
        match self.solution.bindings.get(var) {
            Some(known) if *known == candidate => false,
            Some(known) => {
                if objects::accepts(known, &candidate, self.objects, self.fn_types)
                    || objects::accepts(&candidate, known, self.objects, self.fn_types)
                {
                    let widened = known.clone() | candidate;
                    self.solution.bindings.insert(var.into(), widened);
                    true
                } else {
                    if !self.is_ambiguous(var) {
                        self.solution.diagnostics.push(Diagnostic::Ambiguous {
                            name: var.into(),
                            first: known.clone(),
                            second: candidate,
                            span,
                        });
                    }
                    false
                }
            }
            None => {
                self.solution.bindings.insert(var.into(), candidate);
                true
            }
        }
    }

    fn is_ambiguous(&self, var: &str) -> bool {
        self.solution
            .diagnostics
            .iter()
            .any(|d| matches!(d, Diagnostic::Ambiguous { name, .. } if name.as_ref() == var))
    }

    fn solve_equalities(&mut self) -> bool {
        let mut changed = false;
        for eq in std::mem::take(&mut self.equalities) {
            let candidate = self.substitute(&eq.candidate);
            changed |= self.bind(&eq.var, candidate, eq.span);
        }
        changed
    }

    /// An unbound variable with a concrete bound takes the bound as its type
    fn solve_bounds_forward(&mut self) -> bool {
        let mut changed = false;
        for var in self.vars.clone() {
            if self.solution.bindings.contains_key(&var.name) {
                continue;
            }
            let Some(bound) = &var.bound else { continue };
            let bound = self.substitute(bound);
            if self.mentions(&bound) || !Self::has_info(&bound) {
                continue;
            }
            self.solution.bindings.insert(var.name.clone(), bound);
            changed = true;
        }
        changed
    }

    /// `T := array<int>` together with `T: array<V>` determines `V`
    fn solve_bounds_inverse(&mut self) -> bool {
        let mut changed = false;
        for var in self.vars.clone() {
            let Some(bound) = &var.bound else { continue };
            let bound = self.substitute(bound);
            let Some(known) = self.solution.bindings.get(&var.name).cloned() else {
                continue;
            };
            if !Self::has_info(&bound) || !self.mentions(&bound) {
                continue;
            }
            let mut inferred = vec![];
            self.match_template(&bound, &known, var.span, &mut inferred);
            for eq in inferred {
                changed |= self.bind(&eq.var, eq.candidate, eq.span);
            }
        }
        changed
    }

    /// Matches a concrete type against a template, binding the variables the
    /// template mentions
    fn match_template(
        &mut self,
        template: &Type,
        concrete: &Type,
        span: Span,
        out: &mut Vec<Equality>,
    ) {
        match &(template).kind {
            TypeKind::Param(name) if self.is_var(name) => out.push(Equality {
                var: name.clone(),
                candidate: concrete.clone(),
                span,
            }),
            TypeKind::Array(template_inner) => {
                if let TypeKind::Array(Some(concrete_inner)) = &(concrete).kind
                    && let Some(template_inner) = template_inner
                {
                    self.match_template(template_inner, concrete_inner, span, out);
                }
            }
            TypeKind::Table(template_k, template_v, _) => {
                if let TypeKind::Table(concrete_k, concrete_v, _) = &(concrete).kind {
                    if let (Some(tk), Some(ck)) = (template_k.as_deref(), concrete_k.as_deref()) {
                        self.match_template(tk, ck, span, out);
                    }
                    if let (Some(tv), Some(cv)) = (template_v.as_deref(), concrete_v.as_deref()) {
                        self.match_template(tv, cv, span, out);
                    }
                }
            }
            TypeKind::Union(templates) => {
                for template in templates.clone() {
                    self.match_template(&template, concrete, span, out);
                }
            }
            TypeKind::Tuple(templates, _) => {
                if let TypeKind::Tuple(concretes, _) = &(concrete).kind {
                    for (template, concrete) in templates.iter().zip(concretes.iter()) {
                        self.match_template(template, concrete, span, out);
                    }
                }
            }
            TypeKind::Record(templates, _) => {
                if let TypeKind::Record(concretes, _) = &(concrete).kind {
                    for (key, template) in templates.iter() {
                        if let Some((_, concrete)) = concretes.iter().find(|(k, _)| k == key) {
                            self.match_template(template, concrete, span, out);
                        }
                    }
                }
            }
            TypeKind::Object {
                id: template_id,
                args: template_args,
                ..
            } => {
                if let TypeKind::Object {
                    id: concrete_id,
                    args: concrete_args,
                    ..
                } = &(concrete).kind
                    && template_id == concrete_id
                {
                    for (template, concrete) in template_args.iter().zip(concrete_args.iter()) {
                        self.match_template(template, concrete, span, out);
                    }
                }
            }
            TypeKind::Function(Some(template_fn)) => {
                if let TypeKind::Function(Some(concrete_fn)) = &(concrete).kind {
                    if let Some(eq) = self.return_pack_equality(template_fn, concrete_fn, span) {
                        out.push(eq);
                    }
                    for (template, concrete) in
                        template_fn.params.iter().zip(concrete_fn.params.iter())
                    {
                        self.match_template(template, concrete, span, out);
                    }
                    for (template, concrete) in
                        template_fn.returns.iter().zip(concrete_fn.returns.iter())
                    {
                        self.match_template(template, concrete, span, out);
                    }
                }
            }
            TypeKind::Recursive(inner) => self.match_template(inner, concrete, span, out),
            _ => {}
        }
    }

    /// Every binding has to satisfy its declared bound
    fn check_bounds(&mut self) {
        for var in self.vars.clone() {
            let Some(binding) = self.solution.bindings.get(&var.name).cloned() else {
                continue;
            };
            let Some(bound) = &var.bound else { continue };
            let bound = self.substitute(bound);
            // a bound that still mentions a variable cannot be checked
            if !Self::has_info(&bound)
                || self.mentions(&bound)
                || objects::accepts(&bound, &binding, self.objects, self.fn_types)
            {
                continue;
            }
            self.solution.diagnostics.push(Diagnostic::BoundViolated {
                name: var.name.clone(),
                bound,
                candidate: binding,
                span: var.span,
            });
        }
    }
}

impl Solution {
    /// Undoes [`freshen`]: the bindings come back under the names the
    /// declaration wrote, which is what hovers and `where` clauses read.
    pub fn rename_back(&mut self, back: &HashMap<Box<str>, Box<str>>) {
        if back.is_empty() {
            return;
        }
        let bindings = std::mem::take(&mut self.bindings);
        for (name, ty) in bindings {
            let name = back.get(&name).cloned().unwrap_or(name);
            self.bindings.insert(name, rename_params(&ty, back));
        }
        // A diagnostic names the variable it is about, and the reader knows it
        // by the name the declaration wrote.
        for d in self.diagnostics.iter_mut() {
            match d {
                Diagnostic::Ambiguous {
                    name,
                    first,
                    second,
                    ..
                }
                | Diagnostic::BoundViolated {
                    name,
                    bound: first,
                    candidate: second,
                    ..
                } => {
                    if let Some(original) = back.get(name) {
                        *name = original.clone();
                    }
                    *first = rename_params(first, back);
                    *second = rename_params(second, back);
                }
                Diagnostic::ArityMismatch { .. } => {}
            }
        }
    }

    /// Replaces every variable this solution decided, inside a type.
    ///
    /// A variable the solution says nothing about is left as it is rather than
    /// being answered with `any`: an undecided variable is still a question, and
    /// answering it would make every check that reads the result pass.
    pub fn substitute(&self, ty: &Type) -> Type {
        if let TypeKind::Param(name) = &ty.kind {
            let Some(mut out) = self.bindings.get(name).cloned() else {
                return ty.clone();
            };
            // The variable is the core; the modifiers around it are still the
            // signature's own. `C?` solved to `int` is `int?`, not `int`.
            if let Some(n) = ty.modifiers.nilability {
                out.modifiers.nilability = Some(n);
            }
            if let Some(i) = ty.modifiers.immutability {
                out.modifiers.immutability = Some(i);
            }
            for mark in ty.modifiers.marks() {
                out.modifiers.push_mark(mark.clone());
            }
            return out;
        }
        let kind = match &ty.kind {
            TypeKind::Array(Some(inner)) => TypeKind::Array(Some(Box::new(self.substitute(inner)))),
            TypeKind::Array(None) => TypeKind::Array(None),
            TypeKind::Table(k, v, mt) => TypeKind::Table(
                k.as_deref().map(|k| Box::new(self.substitute(k))),
                v.as_deref().map(|v| Box::new(self.substitute(v))),
                mt.as_deref().map(|m| Box::new(self.substitute(m))),
            ),
            TypeKind::Union(ts) => {
                return flatten(ts.iter().map(|t| self.substitute(t)).collect());
            }
            TypeKind::Tuple(ts, rest) => TypeKind::Tuple(
                ts.iter().map(|t| self.substitute(t)).collect(),
                rest.clone(),
            ),
            TypeKind::Record(fields, mt) => TypeKind::Record(
                fields
                    .iter()
                    .map(|(k, v)| (k.clone(), Box::new(self.substitute(v))))
                    .collect(),
                mt.as_ref().map(|m| Box::new(self.substitute(m))),
            ),
            TypeKind::Object {
                id,
                name,
                base,
                args,
                module,
                mt,
            } => TypeKind::Object {
                id: *id,
                name: name.clone(),
                base: *base,
                args: args.iter().map(|t| self.substitute(t)).collect(),
                module: module.clone(),
                mt: mt.as_deref().map(|m| Box::new(self.substitute(m))),
            },
            TypeKind::Function(Some(ft)) => {
                let (returns, return_var_arg) = self.returns_of(ft);
                TypeKind::Function(Some(FunctionType {
                    params: ft.params.iter().map(|t| self.substitute(t)).collect(),
                    required_params: ft.required_params,
                    var_arg: ft.var_arg,
                    var_arg_bind: ft.var_arg_bind.clone(),
                    returns: returns.into(),
                    return_var_arg,
                    // a name already read into the returns is spent
                    return_var_arg_bind: ft.return_var_arg_bind.clone().filter(|b| {
                        !matches!(
                            self.bindings.get(&**b).map(|t| &t.kind),
                            Some(TypeKind::Tuple(..))
                        )
                    }),
                    type_vars: ft.type_vars.clone(),
                    decl: ft.decl.clone(),
                    effects: ft.effects,
                }))
            }
            TypeKind::Enum {
                id,
                name,
                args,
                module,
                variant,
            } => TypeKind::Enum {
                id: *id,
                name: name.clone(),
                args: args.iter().map(|t| self.substitute(t)).collect(),
                module: module.clone(),
                variant: variant.clone(),
            },
            TypeKind::Recursive(inner) => TypeKind::Recursive(Box::new(self.substitute(inner))),
            other => other.clone(),
        };
        DukaType {
            kind,
            modifiers: ty.modifiers.clone(),
        }
    }

    /// The return slots once solved: a named pack reads as the tuple it bound
    /// to, past the slots declared in front of it; an unsolved name stays open
    pub fn returns_of(&self, ft: &FunctionType) -> (Vec<Type>, Option<Box<Type>>) {
        let declared = ft
            .returns
            .iter()
            .map(|t| self.substitute(t))
            .collect::<Vec<_>>();
        if let Some(bind) = &ft.return_var_arg_bind
            && let Some(TypeKind::Tuple(tail, rest)) = self.bindings.get(&**bind).map(|t| &t.kind)
        {
            let mut returns = declared;
            returns.extend(tail.iter().map(|t| self.substitute(t)));
            return (returns, rest.clone());
        }
        (declared, ft.return_var_arg.clone())
    }
}

/// `int | nil` substituted into `T | nil` must not produce a nested union,
/// `accepts` compares unions member by member. Folding through the shared
/// rebuild also turns a substituted `nil` back into the nilability modifier.
fn flatten(types: Vec<Type>) -> Type {
    Type::from_union_kept(types)
}

#[cfg(test)]
mod tests {
    use super::*;
    use duka_shared::errors::Position;
    use duka_shared::value::ConstValue;

    fn span() -> Span {
        Span {
            start: Position {
                line: 1,
                column: 1,
                at_char: 0,
            },
            end: Position {
                line: 1,
                column: 2,
                at_char: 1,
            },
        }
    }

    fn var(name: &str) -> VarDecl {
        VarDecl {
            name: name.into(),
            bound: None,
            default: None,
            span: span(),
            mode: TypeVarMode::Fixed,
            behavior: TypeVarBehavior::Default,
        }
    }

    fn with_bound(name: &str, bound: Type) -> VarDecl {
        VarDecl {
            bound: Some(bound),
            ..var(name)
        }
    }

    fn with_default(name: &str, default: Type) -> VarDecl {
        VarDecl {
            default: Some(default),
            ..var(name)
        }
    }

    fn param(name: &str) -> Type {
        Type::Param(name.into())
    }

    fn array(inner: Type) -> Type {
        Type::Array(Some(Box::new(inner)))
    }

    #[test]
    fn mutable_array_parameter_still_infers_its_element_type() {
        let formal = array(param("T")).readonly(duka_shared::dtype::Immutability::Mutable);
        let mut solver = Solver::new(vec![var("T")]);
        solver.constrain_call(&[formal], &[array(Type::Int)], span());

        assert_eq!(
            solver.solve(vec![], span()).bindings.get("T"),
            Some(&Type::Int)
        );
    }

    fn record(field: &str, ty: Type) -> Type {
        Type::TypeTable(
            [(
                ConstValue::String(field.as_bytes().to_vec().into_boxed_slice()),
                Box::new(ty),
            )]
            .into(),
            None,
        )
    }

    fn fn_type(param_ty: Type, return_ty: Type) -> Type {
        Type::Function(Some(FunctionType {
            params: [param_ty].into(),
            var_arg: false,
            returns: [return_ty].into(),
            return_var_arg: None,
            ..Default::default()
        }))
    }

    /// pairs a single parameter against a single argument
    fn pairs(formal: &Type, actual: &Type) -> Vec<(Box<str>, Type)> {
        let mut solver = Solver::new(vec![var("T"), var("V")]);
        solver.constrain_call(
            std::slice::from_ref(formal),
            std::slice::from_ref(actual),
            span(),
        );
        solver
            .equalities
            .iter()
            .map(|e| (e.var.clone(), e.candidate.clone()))
            .collect()
    }

    /// binds a variable from one argument and solves
    fn solve_from(vars: Vec<VarDecl>, var: &str, candidate: Type) -> Solution {
        let mut solver = Solver::new(vars);
        solver.constrain_call(&[param(var)], &[candidate], span());
        solver.solve(vec![], span()).clone()
    }

    #[test]
    fn array_binds_element_not_whole() {
        assert_eq!(
            pairs(&array(param("T")), &array(Type::Int)),
            vec![("T".into(), Type::Int)]
        );
    }

    #[test]
    fn a_tuple_actual_says_what_it_holds() {
        // the elements are one type, so the variable is that type
        assert_eq!(
            pairs(
                &array(param("T")),
                &Type::TypeTuple(vec![Type::Int, Type::Int, Type::Int], None)
            ),
            vec![("T".into(), Type::Int)]
        );
    }

    #[test]
    fn tuple_actual_binds_every_element() {
        // a mixed tuple says the element type is one of them, not that the
        // variable cannot be decided
        assert_eq!(
            pairs(
                &array(param("T")),
                &Type::TypeTuple(vec![Type::Int, Type::String], None)
            ),
            vec![("T".into(), Type::Union([Type::Int, Type::String].into()))]
        );
    }

    #[test]
    fn record_binds_field_value() {
        assert_eq!(
            pairs(&record("value", param("T")), &record("value", Type::Int)),
            vec![("T".into(), Type::Int)]
        );
    }

    #[test]
    fn nested_record_binds_inner_param() {
        assert_eq!(
            pairs(
                &record("value", array(param("T"))),
                &record("value", array(Type::Int))
            ),
            vec![("T".into(), Type::Int)]
        );
    }

    #[test]
    fn table_binds_key_and_value_apart() {
        let formal = Type::Table(Some(Box::new(param("T"))), Some(Box::new(param("V"))), None);
        let actual = Type::Table(
            Some(Box::new(Type::String)),
            Some(Box::new(Type::Int)),
            None,
        );
        let mut pairs = pairs(&formal, &actual);
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            pairs,
            vec![("T".into(), Type::String), ("V".into(), Type::Int)]
        );
    }

    #[test]
    fn function_param_binds_returns_too() {
        assert_eq!(
            pairs(
                &fn_type(param("T"), param("T")),
                &fn_type(Type::Int, Type::Int)
            ),
            vec![("T".into(), Type::Int), ("T".into(), Type::Int)]
        );
    }

    #[test]
    fn object_args_pair_on_the_same_id() {
        let formal = Type::Object(1, "Box".into(), None, [param("T")].into(), None, None);
        let actual = Type::Object(1, "Box".into(), None, [Type::Int].into(), None, None);
        assert_eq!(pairs(&formal, &actual), vec![("T".into(), Type::Int)]);
    }

    #[test]
    fn nothing_to_infer_from() {
        for actual in [
            Type::Nil,
            Type::Any,
            Type::Table(None, None, None),
            Type::Array(None),
        ] {
            assert!(pairs(&param("T"), &actual).is_empty(), "{actual:?}");
        }
    }

    #[test]
    fn foreign_param_is_ignored() {
        // recursion markers must never be bound
        assert!(pairs(&param("$__rec_Foo"), &Type::Int).is_empty());
    }

    #[test]
    fn shape_mismatch_binds_nothing() {
        assert!(pairs(&array(param("T")), &Type::Int).is_empty());
        assert!(pairs(&record("value", param("T")), &Type::Int).is_empty());
    }

    #[test]
    fn infers_from_argument() {
        let solution = solve_from(vec![var("T")], "T", Type::Int);
        assert_eq!(solution.bindings.get("T"), Some(&Type::Int));
        assert!(solution.diagnostics.is_empty());
    }

    #[test]
    fn conflicting_candidates_are_ambiguous() {
        let mut solver = Solver::new(vec![var("T")]);
        solver.constrain_call(
            &[param("T"), param("T")],
            &[Type::Int, Type::String],
            span(),
        );
        assert!(matches!(
            solver.solve(vec![], span()).diagnostics.as_slice(),
            [Diagnostic::Ambiguous { .. }]
        ));
    }

    #[test]
    fn compatible_candidates_widen() {
        // an int argument satisfies a float variable, this is not a conflict
        let mut solver = Solver::new(vec![var("T")]);
        solver.constrain_call(&[param("T"), param("T")], &[Type::Int, Type::Float], span());
        let solution = solver.solve(vec![], span());
        assert!(
            solution.diagnostics.is_empty(),
            "{:?}",
            solution.diagnostics
        );
        assert!(solution.bindings["T"].accepts(&Type::Int));
        assert!(solution.bindings["T"].accepts(&Type::Float));
    }

    #[test]
    fn nil_candidate_does_not_conflict() {
        let mut solver = Solver::new(vec![var("T")]);
        solver.constrain_call(&[param("T"), param("T")], &[Type::Int, Type::Nil], span());
        let solution = solver.solve(vec![], span());
        assert_eq!(solution.bindings.get("T"), Some(&Type::Int));
        assert!(solution.diagnostics.is_empty());
    }

    #[test]
    fn falls_back_to_bound() {
        let mut solver = Solver::new(vec![with_bound("T", Type::Int)]);
        assert_eq!(solver.solve(vec![], span()).bindings["T"], Type::Int);
    }

    #[test]
    fn falls_back_to_default_then_any() {
        let mut solver = Solver::new(vec![with_default("T", Type::String)]);
        assert_eq!(solver.solve(vec![], span()).bindings["T"], Type::String);
        let mut solver = Solver::new(vec![var("T")]);
        assert_eq!(solver.solve(vec![], span()).bindings["T"], Type::Any);
    }

    #[test]
    fn bound_is_checked_after_inference() {
        let solution = solve_from(vec![with_bound("T", Type::Int)], "T", Type::String);
        assert!(matches!(
            solution.diagnostics.as_slice(),
            [Diagnostic::BoundViolated { .. }]
        ));
    }

    #[test]
    fn param_bound_uses_the_other_variable() {
        let mut solver = Solver::new(vec![with_bound("T", param("V")), var("V")]);
        solver.constrain_call(&[param("T"), param("V")], &[Type::Int, Type::Int], span());
        assert!(solver.solve(vec![], span()).diagnostics.is_empty());
    }

    #[test]
    fn param_bound_violation_is_reported() {
        let mut solver = Solver::new(vec![with_bound("T", param("V")), var("V")]);
        solver.constrain_call(
            &[param("T"), param("V")],
            &[Type::Int, Type::String],
            span(),
        );
        assert!(matches!(
            solver.solve(vec![], span()).diagnostics.as_slice(),
            [Diagnostic::BoundViolated { .. }]
        ));
    }

    #[test]
    fn bound_template_is_matched_backwards() {
        let mut solver = Solver::new(vec![with_bound("T", array(param("V"))), var("V")]);
        solver.constrain_call(&[param("T")], &[array(Type::Int)], span());
        let solution = solver.solve(vec![], span());
        assert_eq!(solution.bindings.get("V"), Some(&Type::Int));
        assert!(
            solution.diagnostics.is_empty(),
            "{:?}",
            solution.diagnostics
        );
    }

    #[test]
    fn explicit_type_arguments_win() {
        let mut solver = Solver::new(vec![var("T")]);
        solver.constrain_call(&[param("T")], &[Type::Int], span());
        let solution = solver.solve(vec![Type::String], span());
        assert_eq!(solution.bindings.get("T"), Some(&Type::String));
        assert!(solution.diagnostics.is_empty());
    }

    #[test]
    fn explicit_type_arguments_arity_is_checked() {
        let mut solver = Solver::new(vec![var("T")]);
        assert!(matches!(
            solver
                .solve(vec![Type::Int, Type::String], span())
                .diagnostics
                .as_slice(),
            [Diagnostic::ArityMismatch {
                expected: 1,
                given: 2,
                ..
            }]
        ));
    }

    #[test]
    fn substitute_reaches_nested_positions() {
        let mut solver = Solver::new(vec![var("T")]);
        solver.constrain_call(&[param("T")], &[Type::Int], span());
        solver.solve(vec![], span());
        let ty = array(record("value", param("T")));
        assert_eq!(solver.substitute(&ty), array(record("value", Type::Int)));
    }

    #[test]
    fn substitute_keeps_unknown_params() {
        let solver = Solver::new(vec![var("T")]);
        assert_eq!(solver.substitute(&param("Z")), param("Z"));
    }
}
