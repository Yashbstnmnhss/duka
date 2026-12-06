use std::{collections::HashMap, fmt::Display};

use duka_shared::{
    constants::ctype,
    dtype::{
        Constraint, DukaType, Kind, KindShape, Label, NoExt, Nominal, Pattern, Pred, Type,
        TypeKind, TypeMark, TypeModifiers, Unit,
    },
    types::{BinOp, UnOp},
    value::ConstValue,
};

use crate::{
    analyzer::builtin::{TypeFunctionBuiltin, arg::units_of},
    parser::ast::{FuncBody, NodeKind, ReturnAnnotation, TypeDesc, TypeFnParam},
};

/// What the type context adds past the value context: the evaluator's
/// intermediates. A container in `TypeContext` may hold any of these in any
/// slot; the value context cannot hold one at all.
/// A cloneable, comparable payload the type evaluator carries, materialized
/// back into a `Type` when it reaches the type system.
pub trait TypeUserDataPayload: std::fmt::Debug + Send + Sync {
    fn type_name(&self) -> &'static str;
    fn as_any(&self) -> &dyn std::any::Any;
    fn clone_box(&self) -> Box<dyn TypeUserDataPayload>;
    fn eq_box(&self, other: &dyn TypeUserDataPayload) -> bool;
    fn as_type(&self) -> Type;
    fn display(&self) -> String {
        self.as_type().to_string()
    }
    /// The payload's algebra for its own operators.
    fn binary(&self, _op: BinOp, _other: &TypeValue) -> Option<TypeValue> {
        None
    }
    /// The payload's unary algebra, for `not`.
    fn unary(&self, _op: UnOp) -> Option<TypeValue> {
        None
    }
}

#[derive(Debug)]
pub struct TypeUserData {
    pub name: Box<str>,
    pub payload: Box<dyn TypeUserDataPayload>,
}

impl Clone for TypeUserData {
    fn clone(&self) -> Self {
        Self {
            name: self.name.clone(),
            payload: self.payload.clone_box(),
        }
    }
}

impl PartialEq for TypeUserData {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.payload.eq_box(&*other.payload)
    }
}

/// A bare predicate as a type-context userdata, materialized into a `Type` only
/// when `&` attaches a base to it. Like `Units`, it carries no base of its own.
impl TypeUserDataPayload for Pred {
    fn type_name(&self) -> &'static str {
        ctype::PRED_UD
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn clone_box(&self) -> Box<dyn TypeUserDataPayload> {
        Box::new(self.clone())
    }
    fn display(&self) -> String {
        self.to_string()
    }
    fn eq_box(&self, other: &dyn TypeUserDataPayload) -> bool {
        other
            .as_any()
            .downcast_ref::<Pred>()
            .is_some_and(|p| p == self)
    }
    fn as_type(&self) -> Type {
        DukaType::Pattern(Box::new(Pattern {
            base: Type::Any,
            pred: self.clone(),
        }))
    }
    fn binary(&self, op: BinOp, other: &TypeValue) -> Option<TypeValue> {
        // Attaching a predicate to a base does not need the other side to be a
        // predicate; only the boolean operators combine two predicates.
        if matches!(op, BinOp::BitAnd) {
            let mut ty = other.clone();
            ty.modifiers.push_mark(TypeMark::Pattern(self.clone()));
            return Some(ty);
        }
        let rhs = as_pred(other)?.clone();
        let pred = match op {
            BinOp::And => self.clone().and(rhs),
            BinOp::Or => self.clone().or(rhs),
            _ => return None,
        };
        Some(pred_value(pred))
    }
    fn unary(&self, op: UnOp) -> Option<TypeValue> {
        matches!(op, UnOp::Not).then(|| pred_value(self.clone().not()))
    }
}

#[inline]
fn units_from(value: &TypeValue) -> Option<Unit> {
    units_of(value)
}

pub(crate) fn unit_table_type(units: &Unit) -> Type {
    Type::TypeTable(
        units
            .0
            .iter()
            .map(|(name, exp)| {
                (
                    ConstValue::String(name.as_bytes().to_vec().into_boxed_slice()),
                    Box::new(Type::Literal(ConstValue::Int(*exp as i64))),
                )
            })
            .collect(),
        None,
    )
}

impl TypeUserDataPayload for Unit {
    fn type_name(&self) -> &'static str {
        ctype::UNIT_UD
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn clone_box(&self) -> Box<dyn TypeUserDataPayload> {
        Box::new(self.clone())
    }
    fn eq_box(&self, other: &dyn TypeUserDataPayload) -> bool {
        other
            .as_any()
            .downcast_ref::<Unit>()
            .is_some_and(|u| u == self)
    }
    fn as_type(&self) -> Type {
        unit_table_type(self)
    }
    fn display(&self) -> String {
        format!("<{self}>")
    }
    fn binary(&self, op: BinOp, other: &TypeValue) -> Option<TypeValue> {
        let result = match &(op) {
            BinOp::BitAnd => {
                let mut ty = other.clone();
                ty.modifiers
                    .push_mark(TypeMark::Label(Label::Unit(self.clone())));
                return Some(ty);
            }
            BinOp::Multiply => self.mul(&units_from(other)?),
            BinOp::Divide => self.div(&units_from(other)?),
            BinOp::Pow => match &(other.to_type()).kind {
                TypeKind::Literal(ConstValue::Int(n)) => self.pow(i32::try_from(*n).ok()?),
                _ => return None,
            },
            _ => return None,
        };
        Some(unit_value(result))
    }
}

impl TypeUserDataPayload for Nominal {
    fn type_name(&self) -> &'static str {
        ctype::NOMINAL_UD
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn clone_box(&self) -> Box<dyn TypeUserDataPayload> {
        Box::new(self.clone())
    }
    fn eq_box(&self, other: &dyn TypeUserDataPayload) -> bool {
        other
            .as_any()
            .downcast_ref::<Self>()
            .is_some_and(|u| u == self)
    }
    fn as_type(&self) -> Type {
        Type::Literal(ConstValue::String(
            self.0.as_bytes().to_vec().into_boxed_slice(),
        ))
    }
    fn display(&self) -> String {
        format!("::{self}::")
    }

    fn binary(&self, op: BinOp, other: &TypeValue) -> Option<TypeValue> {
        if matches!(op, BinOp::BitAnd) {
            let mut ty = other.clone();
            ty.modifiers
                .push_mark(TypeMark::Label(Label::Nominal(self.clone())));
            return Some(ty);
        }
        None
    }
}

#[derive(Debug, Clone)]
pub enum TypeLeaf {
    Final(Type),
    Closure(Box<TypeClosure>),
    Tagged {
        ty: Box<TypeContext>,
        id: usize,
    },
    Constraints(Box<[Constraint]>),
    UserData(TypeUserData),
    /// The answer of a concept goal. It is an evaluator intermediate, never a
    /// `Type`: success carries its outputs, failure carries a reason, and a
    /// deferred answer carries symbolic outputs for a declaration still holding
    /// unbound type parameters.
    Answer(Box<ConceptAnswer>),
}

pub fn new_nominal_ud(name: &str) -> Result<TypeLeaf, String> {
    Ok(TypeLeaf::new_user_data(Box::new(Nominal(name.into()))))
}
/// Apply a type-context userdata's own operator to another value. This is what
/// a builtin has to call to get the same algebra the evaluator gives an operator
/// written between two userdata values.
/// The unit a value is, when the value itself is a standalone label userdata.
pub fn userdata_unit(value: &TypeValue) -> Option<Unit> {
    match &untag(value).kind {
        TypeKind::Ext(TypeLeaf::UserData(data)) => {
            data.payload.as_any().downcast_ref::<Unit>().cloned()
        }
        _ => None,
    }
}

/// The nominal a value is, when the value itself is a standalone label userdata.
pub fn userdata_nominal(value: &TypeValue) -> Option<Nominal> {
    match &untag(value).kind {
        TypeKind::Ext(TypeLeaf::UserData(data)) => {
            data.payload.as_any().downcast_ref::<Nominal>().cloned()
        }
        _ => None,
    }
}

pub fn userdata_binary(value: &TypeValue, op: BinOp, other: &TypeValue) -> Option<TypeValue> {
    match &untag(value).kind {
        TypeKind::Ext(TypeLeaf::UserData(data)) => data.payload.binary(op, other),
        _ => None,
    }
}

pub fn new_unit_ud(src: &str) -> Result<TypeLeaf, String> {
    Ok(TypeLeaf::new_user_data(Box::new(Unit::parse(src)?)))
}
pub fn new_pattern_ud(pred: Pred) -> TypeLeaf {
    TypeLeaf::new_user_data(Box::new(pred))
}

impl TypeLeaf {
    pub fn new_user_data(payload: Box<dyn TypeUserDataPayload>) -> Self {
        Self::UserData(TypeUserData {
            name: payload.type_name().into(),
            payload,
        })
    }
}

impl From<TypeLeaf> for DukaType<TypeLeaf> {
    fn from(value: TypeLeaf) -> Self {
        Self::Ext(value)
    }
}
impl From<TypeUserData> for TypeLeaf {
    fn from(value: TypeUserData) -> Self {
        Self::UserData(value)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConceptAnswer {
    Ok(Box<[TypeValue]>),
    Err(TypeValue),
    Deferred(Box<[TypeValue]>),
}

impl PartialEq for TypeLeaf {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Final(a), Self::Final(b)) => a == b,
            (Self::Closure(a), Self::Closure(b)) => a == b,
            (Self::Tagged { ty: a, .. }, Self::Tagged { ty: b, .. }) => a == b,
            (Self::Constraints(a), Self::Constraints(b)) => a == b,
            (Self::UserData(a), Self::UserData(b)) => a == b,
            (Self::Answer(a), Self::Answer(b)) => a == b,
            _ => false,
        }
    }
}

/// The context the evaluator works in: every container slot is a
/// `TypeContext`, so a closure survives being put into a record or a tuple.
pub type TypeContext = DukaType<TypeLeaf>;

impl TypeLeaf {
    pub fn kind_of(&self) -> Kind<NoExt> {
        match self {
            Self::Final(ty) => Kind::OfType(ty.clone().into()),
            Self::Closure(_) => Kind::TypeFn(None),
            Self::UserData(d) => Kind::OfType(d.payload.as_type().into()),
            _ => Kind::AnyType,
        }
    }
}

impl Display for TypeLeaf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TypeLeaf::Final(ty) => write!(f, "{ty}"),
            TypeLeaf::Tagged { ty, .. } => write!(f, "{ty}"),
            TypeLeaf::Closure(tc) => write!(f, "Closure({})", tc.name()),
            TypeLeaf::Constraints(cs) => write!(f, "constraints[{}]", cs.len()),
            TypeLeaf::UserData(d) => write!(f, "{}", d.payload.display()),
            TypeLeaf::Answer(a) => match &**a {
                ConceptAnswer::Ok(_) => write!(f, "concept ok"),
                ConceptAnswer::Err(_) => write!(f, "concept err"),
                ConceptAnswer::Deferred(_) => write!(f, "concept deferred"),
            },
        }
    }
}

impl Default for TypeLeaf {
    fn default() -> Self {
        TypeLeaf::Final(Type::Any)
    }
}

pub fn as_pattern(value: &TypeValue) -> Option<Pattern> {
    let ty = value.to_type();
    let pred = ty.pattern_mark()?;
    let mut base = ty.clone();
    base.modifiers.clear_patterns();
    Some(Pattern { base, pred })
}

pub fn pred_value(pred: Pred) -> TypeValue {
    DukaType::Ext(TypeLeaf::UserData(TypeUserData {
        name: ctype::PRED_UD.into(),
        payload: Box::new(pred),
    }))
}

pub fn as_pred(value: &TypeValue) -> Option<&Pred> {
    if let Some(pred) = value.modifiers.marks().iter().find_map(|mark| match mark {
        TypeMark::Pattern(pred) => Some(pred),
        _ => None,
    }) {
        return Some(pred);
    }
    if let TypeKind::Ext(TypeLeaf::Final(ty)) = &value.kind
        && let Some(pred) = ty.modifiers.marks().iter().find_map(|mark| match mark {
            TypeMark::Pattern(pred) => Some(pred),
            _ => None,
        })
    {
        return Some(pred);
    }
    match &(value.untag()).kind {
        TypeKind::Ext(TypeLeaf::UserData(d)) if &*d.name == ctype::PRED_UD => {
            d.payload.as_any().downcast_ref::<Pred>()
        }
        _ => None,
    }
}

pub fn unit_value(unit: Unit) -> TypeValue {
    DukaType::Ext(TypeLeaf::UserData(TypeUserData {
        name: ctype::UNIT_UD.into(),
        payload: Box::new(unit),
    }))
}

pub fn nominal_value(nominal: Nominal) -> TypeValue {
    DukaType::Ext(TypeLeaf::UserData(TypeUserData {
        name: ctype::NOMINAL_UD.into(),
        payload: Box::new(nominal),
    }))
}

/// The type a value denotes when only comparison or printing matters: a
/// closure is `any` because there is no table to intern it into, and the
/// containers are rebuilt around that.
/// Carries modifiers the type context attached to a value onto the final type
/// it denotes. `int & where(...)` is `Ext(Final(int))` with a pattern mark on
/// the context wrapper, so dropping them would drop the pattern.
fn with_context_modifiers(mut ty: Type, modifiers: &TypeModifiers) -> Type {
    if ty.modifiers.immutability.is_none() {
        ty.modifiers.immutability = modifiers.immutability;
    }
    if ty.modifiers.nilability.is_none() {
        ty.modifiers.nilability = modifiers.nilability;
    }
    for mark in modifiers.marks() {
        ty.modifiers.push_mark(mark.clone());
    }
    ty
}

pub fn to_type_lossy(value: &TypeContext) -> Type {
    let kind = match &value.kind {
        TypeKind::Ext(TypeLeaf::Final(ty)) => {
            return with_context_modifiers(ty.clone(), &value.modifiers);
        }
        TypeKind::Ext(TypeLeaf::Tagged { ty, .. }) => {
            return with_context_modifiers(to_type_lossy(ty), &value.modifiers);
        }
        TypeKind::Ext(TypeLeaf::Closure(_))
        | TypeKind::Ext(TypeLeaf::Constraints(_))
        | TypeKind::Ext(TypeLeaf::Answer(_)) => {
            return Type::Any;
        }
        TypeKind::Ext(TypeLeaf::UserData(d)) => return d.payload.as_type(),
        TypeKind::Union(ts) => TypeKind::Union(ts.iter().map(to_type_lossy).collect()),
        TypeKind::Tuple(items, rest) => TypeKind::Tuple(
            items.iter().map(to_type_lossy).collect(),
            rest.as_deref().map(|t| Box::new(to_type_lossy(t))),
        ),
        TypeKind::Array(inner) => {
            TypeKind::Array(inner.as_deref().map(|t| Box::new(to_type_lossy(t))))
        }
        TypeKind::Table(k, v, mt) => TypeKind::Table(
            k.as_deref().map(|t| Box::new(to_type_lossy(t))),
            v.as_deref().map(|t| Box::new(to_type_lossy(t))),
            mt.as_deref().map(|t| Box::new(to_type_lossy(t))),
        ),
        TypeKind::Record(items, mt) => TypeKind::Record(
            items
                .iter()
                .map(|(k, v)| (k.clone(), Box::new(to_type_lossy(v))))
                .collect(),
            mt.as_deref().map(|t| Box::new(to_type_lossy(t))),
        ),
        TypeKind::Recursive(inner) => TypeKind::Recursive(Box::new(to_type_lossy(inner))),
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
            args: args.iter().map(to_type_lossy).collect(),
            module: module.clone(),
            mt: mt.as_deref().map(|t| Box::new(to_type_lossy(t))),
        },
        TypeKind::Enum {
            id,
            name,
            args,
            module,
            variant,
        } => TypeKind::Enum {
            id: *id,
            name: name.clone(),
            args: args.iter().map(to_type_lossy).collect(),
            module: module.clone(),
            variant: variant.clone(),
        },
        TypeKind::Any => TypeKind::Any,
        TypeKind::Unknown => TypeKind::Unknown,
        TypeKind::Never => TypeKind::Never,
        TypeKind::Nil => TypeKind::Nil,
        TypeKind::Bool => TypeKind::Bool,
        TypeKind::Int => TypeKind::Int,
        TypeKind::Float => TypeKind::Float,
        TypeKind::String => TypeKind::String,
        TypeKind::Coroutine => TypeKind::Coroutine,
        TypeKind::UserData { name, mt } => TypeKind::UserData {
            name: name.clone(),
            mt: mt.as_deref().map(|t| Box::new(to_type_lossy(t))),
        },
        TypeKind::Param(name) => TypeKind::Param(name.clone()),
        TypeKind::Var(index) => TypeKind::Var(*index),
        TypeKind::Literal(value) => TypeKind::Literal(value.clone()),
        TypeKind::Function(ft) => TypeKind::Function(ft.clone()),
    };
    DukaType {
        kind,
        modifiers: value.modifiers.clone(),
    }
}

pub fn kind_undecided(value: &TypeValue) -> bool {
    let value = untag(value);
    if let Some(ty) = value.as_type() {
        return matches!(
            &(ty).kind,
            TypeKind::Any | TypeKind::Unknown | TypeKind::Param(_) | TypeKind::Var(_)
        );
    }
    matches!(
        &(value).kind,
        TypeKind::Param(_)
            | TypeKind::Var(_)
            | TypeKind::Unknown
            | TypeKind::Any
            | TypeKind::Ext(TypeLeaf::Constraints(_))
    )
}

fn explode(ty: &Type) -> TypeValue {
    let kind = match &ty.kind {
        TypeKind::Union(ts) => TypeKind::Union(ts.iter().map(explode).collect()),
        TypeKind::Tuple(items, rest) => TypeKind::Tuple(
            items.iter().map(explode).collect(),
            rest.as_deref().map(|x| Box::new(explode(x))),
        ),
        TypeKind::Array(inner) => TypeKind::Array(inner.as_deref().map(|x| Box::new(explode(x)))),
        TypeKind::Table(k, v, mt) => TypeKind::Table(
            k.as_deref().map(|x| Box::new(explode(x))),
            v.as_deref().map(|x| Box::new(explode(x))),
            mt.as_deref().map(|x| Box::new(explode(x))),
        ),
        TypeKind::Record(items, mt) => TypeKind::Record(
            items
                .iter()
                .map(|(k, v)| (k.clone(), Box::new(explode(v))))
                .collect(),
            mt.as_deref().map(|x| Box::new(explode(x))),
        ),
        TypeKind::Recursive(inner) => TypeKind::Recursive(Box::new(explode(inner))),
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
            args: args.iter().map(explode).collect(),
            module: module.clone(),
            mt: mt.as_deref().map(|x| Box::new(explode(x))),
        },
        TypeKind::Enum {
            id,
            name,
            args,
            module,
            variant,
        } => TypeKind::Enum {
            id: *id,
            name: name.clone(),
            args: args.iter().map(explode).collect(),
            module: module.clone(),
            variant: variant.clone(),
        },
        _ => return DukaType::Ext(TypeLeaf::Final(ty.clone())),
    };
    DukaType {
        kind,
        modifiers: ty.modifiers.clone(),
    }
}

/// Whether a value is a type function, in any evaluator shape.
pub fn has_typefn_value(value: &TypeValue) -> bool {
    match &(untag(value)).kind {
        TypeKind::Ext(TypeLeaf::Closure(_)) => true,
        TypeKind::Union(items) => items.iter().all(has_typefn_value),
        _ => false,
    }
}

pub fn closure_return(c: &TypeClosure) -> Vec<Type> {
    if let Some(r) = c.return_annotation() {
        return r.tys.iter().map(|t| t.as_type()).collect();
    }
    let TypeClosure::Duka { body, .. } = c else {
        return vec![Type::Any];
    };
    vec![
        body.4
            .0
            .first()
            .and_then(|stmt| match &stmt.0 {
                NodeKind::Return(vals, _) => vals.first().and_then(|v| match &v.0 {
                    NodeKind::TypeLit(t) => Some(t.as_type()),
                    _ => None,
                }),
                _ => None,
            })
            .unwrap_or(Type::Any),
    ]
}

/// Whether a value of kind `have` can stand where kind `want` is expected.
/// Used to compare the parameter/return kinds of two type families, where both
/// sides are kinds rather than values.
fn kind_compatible(want: &Kind<NoExt>, have: &Kind<NoExt>) -> bool {
    match (want, have) {
        (Kind::AnyType, _) => true,
        (_, Kind::AnyType) => true,
        (Kind::OfType(a), Kind::OfType(b)) => a.accepts(b) || b.is_top(),
        (Kind::LiteralType(a), Kind::LiteralType(b)) => a.accepts(b) || b.is_top(),
        (Kind::Shape(a, x), Kind::Shape(b, y)) => {
            a == b
                && x.len() == y.len()
                && x.iter().zip(y.iter()).all(|(p, q)| kind_compatible(p, q))
        }
        (Kind::TypeFn(a), Kind::TypeFn(b)) => match (a, b) {
            (None, _) => true,
            (_, None) => true,
            (Some(x), Some(y)) => {
                x.params.len() == y.params.len()
                    && x.returns.len() == y.returns.len()
                    && x.params
                        .iter()
                        .zip(y.params.iter())
                        .all(|(p, q)| kind_compatible(p, q))
                    && x.returns
                        .iter()
                        .zip(y.returns.iter())
                        .all(|(p, q)| kind_compatible(p, q))
            }
        },
        (Kind::Either(ws), h) => ws.iter().any(|w| kind_compatible(w, h)),
        (w, Kind::Either(hs)) => hs.iter().any(|h| kind_compatible(w, h)),
        _ => false,
    }
}

pub fn kind_accepts(kind: &Kind<NoExt>, value: &TypeValue) -> Result<(), String> {
    let expanded;
    let value: &TypeValue = match &untag(value).kind {
        TypeKind::Ext(TypeLeaf::Final(ty)) => {
            expanded = explode(ty);
            &expanded
        }
        _ => value,
    };
    // TypeFn is a real constraint; the undecided rule would pass everything.
    if !matches!(kind, Kind::TypeFn(_)) && kind_undecided(value) {
        return Ok(());
    }
    let ty = value;
    match &(kind) {
        Kind::AnyType => Ok(()),
        Kind::OfType(bound) => {
            if bound.is_top() {
                return Ok(());
            }
            if matches!(&(ty).kind, TypeKind::Ext(TypeLeaf::Closure(_))) {
                return Err(format!("expected {bound}, got a type function"));
            }
            let arg = value.to_type();
            if bound.accepts(&arg) {
                Ok(())
            } else {
                Err(format!("expected {bound}, got {arg}"))
            }
        }
        Kind::LiteralType(bound) => match &(value.to_type()).kind {
            TypeKind::Literal(lit) => {
                let arg = DukaType::Literal(lit.clone());
                if bound.accepts(&arg) {
                    Ok(())
                } else {
                    Err(format!("expected a literal of {bound}, got {arg}"))
                }
            }
            other => Err(format!("expected a literal type, got {other}")),
        },
        Kind::Shape(shape, args) => shape_accepts(*shape, &args, value),
        Kind::TypeFn(signature) => {
            let TypeKind::Ext(TypeLeaf::Closure(c)) = &value.untag().kind else {
                return Err(format!("expected a type function, got {}", value.to_type()));
            };
            let Some(sig) = signature.as_deref() else {
                return Ok(());
            };
            if c.params().len() != sig.params.len() {
                return Err(format!(
                    "expected a type function of {} argument(s), got {}",
                    sig.params.len(),
                    c.params().len()
                ));
            }
            for (want, param) in sig.params.iter().zip(c.params().iter()) {
                let have = param
                    .source()
                    .and_then(|s| s.kind_of())
                    .unwrap_or(Kind::AnyType);
                if !kind_compatible(want, &have) {
                    return Err(format!(
                        "type function parameter kind mismatch, expected {want}, got {have}"
                    ));
                }
            }
            let have: Vec<Type> = closure_return(&c);
            if have.len() != sig.returns.len() {
                return Err(format!(
                    "expected a type function returning {} value(s), got {}",
                    sig.returns.len(),
                    have.len()
                ));
            }
            for (want, have) in sig.returns.iter().zip(have.iter()) {
                let have_kind = Kind::OfType(have.clone().into());
                if !kind_compatible(want, &have_kind) {
                    return Err(format!(
                        "expected a type function returning {want}, got {have}"
                    ));
                }
            }
            Ok(())
        }
        Kind::Either(members) => {
            for member in members.iter() {
                if kind_accepts(member, value).is_ok() {
                    return Ok(());
                }
            }
            Err(format!("expected {kind}, got {}", value.to_type()))
        }
    }
}

fn shape_accepts(shape: KindShape, args: &[Kind<NoExt>], value: &TypeValue) -> Result<(), String> {
    let ty = untag(value);
    match (shape, &ty.kind) {
        (KindShape::Enum, TypeKind::Enum { .. }) => Ok(()),
        (KindShape::Object, TypeKind::Object { args: slots, .. }) => {
            if args.is_empty() {
                return Ok(());
            }
            if args.len() != slots.len() {
                return Err(format!(
                    "expected type object with {} type arguments, got {}",
                    args.len(),
                    slots.len()
                ));
            }
            for (kind, inner) in args.iter().zip(slots.iter()) {
                kind_accepts(kind, inner)?;
            }
            Ok(())
        }
        (KindShape::Array, _) => {
            if args.len() > 1 {
                return Err("expected at most one kind argument for type array".to_owned());
            }
            let element = match &(ty).kind {
                TypeKind::Array(inner) => inner.as_deref(),
                // `[int]` is a tuple literal but is the array the same way
                // `array<int>` is: check every element against the kind.
                TypeKind::Tuple(items, rest) => {
                    for item in items.iter().chain(rest.iter().map(|r| r.as_ref())) {
                        if let Some(kind) = args.first() {
                            kind_accepts(kind, item)?;
                        }
                    }
                    None
                }
                _ => {
                    return Err(format!("expected type array, got {}", ty.to_type()));
                }
            };
            match (args.first(), element) {
                (Some(kind), Some(inner)) => kind_accepts(kind, inner),
                (Some(_), None) | (None, _) => Ok(()),
            }
        }
        (KindShape::Table, TypeKind::Table(k, v, _)) => {
            if args.len() > 2 {
                return Err("expected at most two kind arguments for type table".to_owned());
            }
            if let Some(kind) = args.first()
                && let Some(k) = k.as_deref()
            {
                kind_accepts(kind, k)?;
            }
            if let Some(kind) = args.get(1)
                && let Some(v) = v.as_deref()
            {
                kind_accepts(kind, v)?;
            }
            Ok(())
        }
        (KindShape::Record, TypeKind::Record(..))
        | (KindShape::Record, TypeKind::Object { .. })
        | (KindShape::Record, TypeKind::Table(..)) => {
            if args.is_empty() {
                Ok(())
            } else {
                Err("expected no kind arguments for type record".to_owned())
            }
        }
        (KindShape::Tuple, TypeKind::Tuple(items, _)) => {
            if args.len() > items.len() {
                return Err(format!(
                    "expected type tuple with at most {} members, got {} kinds",
                    items.len(),
                    args.len()
                ));
            }
            for (kind, inner) in args.iter().zip(items.iter()) {
                kind_accepts(kind, inner)?;
            }
            Ok(())
        }
        (KindShape::Union, TypeKind::Union(_)) => {
            if args.is_empty() {
                Ok(())
            } else {
                Err("expected no kind arguments for type union".to_owned())
            }
        }
        (KindShape::Pattern, _) if ty.pattern_mark().is_some() => {
            if args.is_empty() {
                Ok(())
            } else {
                Err("expected no kind arguments for type pattern".to_owned())
            }
        }
        (_, other) => Err(format!(
            "expected {}, got {}",
            Kind::<NoExt>::Shape(shape, [].into()),
            &other.to_type()
        )),
    }
}

pub fn collapse(value: &TypeContext) -> Type {
    let leaf = |value: &TypeLeaf| match value {
        TypeLeaf::Final(ty) => ty.clone(),
        TypeLeaf::Tagged { ty, .. } => collapse(ty),
        TypeLeaf::Closure(_) => DukaType::Function(None), // FIXME
        TypeLeaf::Constraints(_) => DukaType::Any,
        TypeLeaf::UserData(d) => d.payload.as_type(),
        TypeLeaf::Answer(_) => DukaType::Any,
    };
    if let TypeKind::Ext(ext) = &value.kind {
        return with_context_modifiers(leaf(ext), &value.modifiers);
    }
    let kind = match &value.kind {
        TypeKind::Union(ts) => TypeKind::Union(ts.iter().map(collapse).collect()),
        TypeKind::Tuple(items, rest) => TypeKind::Tuple(
            items.iter().map(collapse).collect(),
            rest.as_deref().map(|x| Box::new(collapse(x))),
        ),
        TypeKind::Array(inner) => TypeKind::Array(inner.as_deref().map(|x| Box::new(collapse(x)))),
        TypeKind::Table(k, v, mt) => TypeKind::Table(
            k.as_deref().map(|x| Box::new(collapse(x))),
            v.as_deref().map(|x| Box::new(collapse(x))),
            mt.as_deref().map(|x| Box::new(collapse(x))),
        ),
        TypeKind::Record(items, mt) => TypeKind::Record(
            items
                .iter()
                .map(|(k, v)| (k.clone(), Box::new(collapse(v))))
                .collect(),
            mt.as_deref().map(|x| Box::new(collapse(x))),
        ),
        TypeKind::Recursive(inner) => TypeKind::Recursive(Box::new(collapse(inner))),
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
            args: args.iter().map(collapse).collect(),
            module: module.clone(),
            mt: mt.as_deref().map(|x| Box::new(collapse(x))),
        },
        TypeKind::Enum {
            id,
            name,
            args,
            module,
            variant,
        } => TypeKind::Enum {
            id: *id,
            name: name.clone(),
            args: args.iter().map(collapse).collect(),
            module: module.clone(),
            variant: variant.clone(),
        },
        TypeKind::Any => TypeKind::Any,
        TypeKind::Unknown => TypeKind::Unknown,
        TypeKind::Never => TypeKind::Never,
        TypeKind::Nil => TypeKind::Nil,
        TypeKind::Bool => TypeKind::Bool,
        TypeKind::Int => TypeKind::Int,
        TypeKind::Float => TypeKind::Float,
        TypeKind::String => TypeKind::String,
        TypeKind::Coroutine => TypeKind::Coroutine,
        TypeKind::UserData { name, mt } => TypeKind::UserData {
            name: name.clone(),
            mt: mt.as_deref().map(|x| Box::new(collapse(x))),
        },
        TypeKind::Param(name) => TypeKind::Param(name.clone()),
        TypeKind::Var(index) => TypeKind::Var(*index),
        TypeKind::Literal(value) => TypeKind::Literal(value.clone()),
        TypeKind::Function(ft) => TypeKind::Function(ft.clone()),
        TypeKind::Ext(_) => unreachable!(),
    };
    DukaType {
        kind,
        modifiers: value.modifiers.clone(),
    }
}

#[inline]
/// Embeds a final type into the type context unchanged.
pub fn lift(value: &Type) -> TypeContext {
    DukaType::Ext(TypeLeaf::Final(value.clone()))
}

#[inline]
/// Embeds one evaluator value into the type context.
pub fn lift_value(value: &TypeValue) -> TypeContext {
    value.clone()
}

#[cfg(test)]
mod tests {
    use crate::analyzer::builtin::arg::TypeResult;

    use super::*;
    use duka_shared::value::ConstValue;

    fn unit_mul(_: Box<[TypeValue]>) -> TypeResult {
        Err("test stub".to_owned())
    }

    #[test]
    fn anonymous_closure_names_include_captured_environment() {
        use crate::parser::ast::{Block, TypeFnParam};
        use duka_shared::value::ConstValue;

        let body = FuncBody(
            [].into(),
            [].into(),
            None,
            [].into(),
            Box::new(Block([].into())),
        );
        let params: Box<[TypeFnParam]> = [].into();
        let mut cap1 = HashMap::new();
        cap1.insert("n".into(), (tv!(Type::Literal(ConstValue::Int(1))), false));
        let mut cap2 = HashMap::new();
        cap2.insert("n".into(), (tv!(Type::Literal(ConstValue::Int(2))), false));
        let a = anon_closure_name(&params, &body, &[cap1]);
        let b = anon_closure_name(&params, &body, &[cap2]);
        assert_ne!(a, b, "different captures must name different closures");
    }

    #[test]
    fn a_pattern_is_a_materialized_type_not_userdata() {
        use duka_shared::dtype::{CmpOp, NumPred, Pred};

        let p = Pattern {
            base: Type::Int,
            pred: Pred::Int(NumPred::cmp(CmpOp::Gt, 0)),
        };
        let value = tv(DukaType::Pattern(Box::new(p.clone())));
        assert_eq!(value.to_type(), DukaType::Pattern(Box::new(p.clone())));
        assert_eq!(as_pattern(&value), Some(p));
    }

    #[test]
    fn collapse_degrades_a_closure_to_a_function_type() {
        let record = TypeContext::TypeTable(
            vec![(
                ConstValue::String(b"__mul".to_vec().into_boxed_slice()),
                Box::new(DukaType::Ext(TypeLeaf::Closure(Box::new(
                    TypeClosure::rust("Units.Mul", TypeFunctionBuiltin::Plain(unit_mul)),
                )))),
            )],
            None,
        );
        let ty = collapse(&record);
        let TypeKind::Record(fields, _) = ty.kind else {
            panic!("the record shape is kept");
        };
        assert_eq!(*fields[0].1, DukaType::Function(None));
    }

    #[test]
    fn collapse_descends_through_a_container_tree() {
        let inner = TypeContext::TypeTable(
            vec![(
                ConstValue::String(b"a".to_vec().into_boxed_slice()),
                Box::new(DukaType::Ext(TypeLeaf::Final(DukaType::Int))),
            )],
            None,
        );
        let value = TypeContext::TypeTuple(vec![inner], Some(Box::new(DukaType::String)));
        let ty = collapse(&value);
        let TypeKind::Tuple(items, rest) = ty.kind else {
            panic!("the tuple shape is kept");
        };
        assert!(matches!(items[0].kind, TypeKind::Record(..)));
        assert!(rest.as_deref().is_some_and(|t| t.kind == TypeKind::String));
    }

    #[test]
    fn lift_then_collapse_is_the_same_type() {
        let ty = DukaType::TypeTable(
            vec![(
                ConstValue::String(b"a".to_vec().into_boxed_slice()),
                Box::new(DukaType::Int),
            )],
            None,
        );
        assert_eq!(collapse(&lift(&ty)), ty);
    }
}

/// The evaluator's value: the type context, with the intermediates it carries.
pub type TypeValue = TypeContext;

#[inline(always)]
pub fn tv(value: Type) -> TypeValue {
    DukaType::Ext(TypeLeaf::Final(value))
}

#[inline(always)]
pub fn closure(value: Box<TypeClosure>) -> TypeValue {
    DukaType::Ext(TypeLeaf::Closure(value))
}

#[inline(always)]
pub fn concept_ok(payloads: Box<[TypeValue]>) -> TypeValue {
    DukaType::Ext(TypeLeaf::Answer(Box::new(ConceptAnswer::Ok(payloads))))
}

#[inline(always)]
pub fn concept_err(reason: TypeValue) -> TypeValue {
    DukaType::Ext(TypeLeaf::Answer(Box::new(ConceptAnswer::Err(reason))))
}

#[inline(always)]
pub fn concept_deferred(payloads: Box<[TypeValue]>) -> TypeValue {
    DukaType::Ext(TypeLeaf::Answer(Box::new(ConceptAnswer::Deferred(
        payloads,
    ))))
}

#[inline(always)]
pub fn tagged(ty: TypeContext, id: usize) -> TypeValue {
    DukaType::Ext(TypeLeaf::Tagged {
        ty: Box::new(ty),
        id,
    })
}

/// The value under any number of tags: a tag records which call produced a
/// value, not what the value is, so reading one never depends on it.
pub fn untag(value: &TypeValue) -> &TypeValue {
    match value {
        DukaType {
            kind: TypeKind::Ext(TypeLeaf::Tagged { ty, .. }),
            ..
        } => untag(ty),
        other => other,
    }
}

#[inline(always)]
pub fn constraints(value: Box<[Constraint]>) -> TypeValue {
    DukaType::Ext(TypeLeaf::Constraints(value))
}

pub trait TypeValueExt {
    fn accepts(&self, other: &Self) -> bool;
    fn without_tag(self) -> Self;
    fn untag(&self) -> &Self;
    fn as_type(&self) -> Option<&Type>;
    fn as_literal(&self) -> Option<&duka_shared::value::ConstValue>;
    fn to_type(&self) -> Type;
    fn to_type_in(&self) -> Type;
}

impl TypeValueExt for TypeValue {
    #[inline]
    fn accepts(&self, other: &TypeValue) -> bool {
        // A TypeValue is the same skeleton as Type with evaluator-only leaves in
        // `Ext`. The final forms (Pattern, Int, Array, ...) live directly in DukaType,
        // so `as_type` misses them; `to_type_lossy` maps every form to a pure Type
        // (closures become `any`), which is what `accepts` has to compare.
        to_type_lossy(self).accepts(&to_type_lossy(other))
    }
    #[inline]
    fn without_tag(self) -> Self {
        match self {
            DukaType {
                kind: TypeKind::Ext(TypeLeaf::Tagged { ty, .. }),
                ..
            } => TypeValue::clone(&*ty),
            other => other.clone(),
        }
    }
    #[inline]
    fn untag(&self) -> &Self {
        untag(self)
    }
    #[inline]
    fn as_literal(&self) -> Option<&duka_shared::value::ConstValue> {
        self.untag().literal_value()
    }
    #[inline]
    fn as_type(&self) -> Option<&Type> {
        match &(self).kind {
            TypeKind::Ext(TypeLeaf::Final(ty)) => Some(ty),
            TypeKind::Ext(TypeLeaf::Tagged { ty, .. }) => ty.as_type(),
            _ => None,
        }
    }
    #[inline]
    fn to_type(&self) -> Type {
        to_type_lossy(self)
    }
    #[inline]
    fn to_type_in(&self) -> Type {
        collapse(self)
    }
}

/// What a `TypeValue::Closure` holds: the three ways a type function can be
/// defined. The body of a DUKA one lives here; a Rust one is carried as its
/// pointer, so calling it needs no registry.
#[derive(Debug, Clone)]
pub enum TypeClosure {
    Duka {
        name: Box<str>,
        params: Box<[TypeFnParam]>,
        body: Box<FuncBody>,
        captured: Vec<HashMap<Box<str>, (TypeValue, bool)>>,
    },
    Inline {
        name: Box<str>,
        params: Box<[TypeFnParam]>,
        ret: Box<TypeDesc>,
        captured: Vec<HashMap<Box<str>, (TypeValue, bool)>>,
    },
    Rust {
        name: Box<str>,
        func: TypeFunctionBuiltin,
    },
}
impl PartialEq for TypeClosure {
    fn eq(&self, other: &Self) -> bool {
        use TypeClosure::*;
        match (self, other) {
            (
                Duka {
                    name,
                    params,
                    body,
                    captured,
                },
                Duka {
                    name: name2,
                    params: params2,
                    body: body2,
                    captured: captured2,
                },
            ) => name == name2 && params == params2 && body == body2 && captured == captured2,
            (
                Inline {
                    name,
                    params,
                    ret,
                    captured,
                },
                Inline {
                    name: name2,
                    params: params2,
                    ret: ret2,
                    captured: captured2,
                },
            ) => name == name2 && params == params2 && ret == ret2 && captured == captured2,
            (Rust { name, .. }, Rust { name: name2, .. }) => {
                name == name2 // Only check name, leave alone function pointer
            }
            _ => false,
        }
    }
}

/// A stable, distinct name for an anonymous closure literal, derived from its
/// body and captured environment so two different literals never share one.
pub fn anon_closure_name(
    params: &[TypeFnParam],
    body: &FuncBody,
    captured: &[HashMap<Box<str>, (TypeValue, bool)>],
) -> Box<str> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{params:?}").hash(&mut h);
    format!("{body:?}").hash(&mut h);
    for frame in captured {
        let mut entries: Vec<_> = frame.iter().collect();
        entries.sort_by(|a, b| a.0.cmp(b.0));
        for (key, (value, mutable)) in entries {
            key.hash(&mut h);
            format!("{value:?}").hash(&mut h);
            mutable.hash(&mut h);
        }
    }
    format!("__anon_{:016x}", h.finish()).into_boxed_str()
}

impl TypeClosure {
    pub fn duka(
        name: &str,
        params: Box<[TypeFnParam]>,
        body: Box<FuncBody>,
        captured: Vec<HashMap<Box<str>, (TypeValue, bool)>>,
    ) -> Self {
        TypeClosure::Duka {
            name: name.into(),
            params,
            body,
            captured,
        }
    }

    pub fn inline(
        name: &str,
        params: Box<[TypeFnParam]>,
        ret: &TypeDesc,
        captured: Vec<HashMap<Box<str>, (TypeValue, bool)>>,
    ) -> Self {
        TypeClosure::Inline {
            name: name.into(),
            params,
            ret: Box::new(ret.clone()),
            captured,
        }
    }

    pub fn rust(name: &str, func: TypeFunctionBuiltin) -> Self {
        TypeClosure::Rust {
            name: name.into(),
            func,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            TypeClosure::Duka { name, .. }
            | TypeClosure::Inline { name, .. }
            | TypeClosure::Rust { name, .. } => name,
        }
    }

    /// Hashes what makes a closure distinct: its body and the values it
    /// captured. Captured frames are maps, so their entries are sorted before
    /// hashing to keep the answer stable between calls.
    pub fn hash_identity<H: std::hash::Hasher>(&self, h: &mut H) {
        use std::hash::Hash;
        match self {
            TypeClosure::Duka {
                name,
                params,
                body,
                captured,
            } => {
                name.hash(h);
                format!("{params:?}").hash(h);
                format!("{body:?}").hash(h);
                for frame in captured {
                    let mut entries: Vec<_> = frame.iter().collect();
                    entries.sort_by(|a, b| a.0.cmp(b.0));
                    for (key, (value, mutable)) in entries {
                        key.hash(h);
                        format!("{value:?}").hash(h);
                        mutable.hash(h);
                    }
                }
            }
            TypeClosure::Inline {
                name,
                params,
                ret,
                captured,
            } => {
                name.hash(h);
                format!("{params:?}").hash(h);
                format!("{ret:?}").hash(h);
                for frame in captured {
                    let mut entries: Vec<_> = frame.iter().collect();
                    entries.sort_by(|a, b| a.0.cmp(b.0));
                    for (key, (value, mutable)) in entries {
                        key.hash(h);
                        format!("{value:?}").hash(h);
                        mutable.hash(h);
                    }
                }
            }
            TypeClosure::Rust { name, .. } => name.hash(h),
        }
    }

    pub fn params(&self) -> &[TypeFnParam] {
        match self {
            TypeClosure::Duka { params, .. } | TypeClosure::Inline { params, .. } => params,
            TypeClosure::Rust { .. } => &[],
        }
    }

    pub fn return_annotation(&self) -> Option<&ReturnAnnotation> {
        match self {
            TypeClosure::Duka { body, .. } => body.2.as_ref(),
            _ => None,
        }
    }
}
