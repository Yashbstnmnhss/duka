use std::{collections::HashMap, fmt::Display};

use duka_shared::{
    constants::ctype,
    dtype::{Brand, Constraint, Kind, KindShape, NoExt, Pattern, Ty, Type, Units},
    types::BinOp,
    value::ConstValue,
};

use crate::{
    analyzer::builtin::TypeFunctionBuiltin,
    parser::ast::{FuncBody, ReturnAnnotation, TypeDesc, TypeFnParam},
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
    /// The payload's algebra for `*` `/` `^`.
    fn binary(&self, _op: BinOp, _other: &TypeValue) -> Option<TypeValue> {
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

impl TypeUserDataPayload for Pattern {
    fn type_name(&self) -> &'static str {
        ctype::PATTERN_UD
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
            .downcast_ref::<Pattern>()
            .is_some_and(|p| p == self)
    }
    fn as_type(&self) -> Type {
        Ty::Pattern(Box::new(self.clone()))
    }
}

fn units_from(value: &TypeValue) -> Option<Units> {
    match value.untag() {
        Ty::Ext(TypeLeaf::UserData(d)) if d.payload.type_name() == ctype::UNIT_UD => {
            d.payload.as_any().downcast_ref::<Units>().cloned()
        }
        other => crate::analyzer::builtin::units_of(other).ok(),
    }
}

impl TypeUserDataPayload for Units {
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
            .downcast_ref::<Units>()
            .is_some_and(|u| u == self)
    }
    fn as_type(&self) -> Type {
        crate::analyzer::builtin::unit_table_type(self)
    }
    fn display(&self) -> String {
        format!("<{self}>")
    }
    fn binary(&self, op: BinOp, other: &TypeValue) -> Option<TypeValue> {
        let result = match op {
            BinOp::Multiply => Units::mul(self, &units_from(other)?),
            BinOp::Divide => Units::div(self, &units_from(other)?),
            BinOp::Pow => match other.to_type() {
                Type::Literal(ConstValue::Int(n)) => self.pow(i32::try_from(n).ok()?),
                _ => return None,
            },
            _ => return None,
        };
        Some(unit_value(result))
    }
}

impl TypeUserDataPayload for Brand {
    fn type_name(&self) -> &'static str {
        ctype::BRAND_UD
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
            .downcast_ref::<Brand>()
            .is_some_and(|b| b == self)
    }
    fn as_type(&self) -> Type {
        Ty::Brand(Box::new(self.clone()))
    }
}

#[derive(Debug, Clone)]
pub enum TypeLeaf {
    Final(Type),
    Closure(Box<TypeClosure>),
    Tagged { ty: Box<TypeContext>, id: usize },
    Constraints(Box<[Constraint]>),
    UserData(TypeUserData),
}

impl PartialEq for TypeLeaf {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Final(a), Self::Final(b)) => a == b,
            (Self::Closure(a), Self::Closure(b)) => a == b,
            (Self::Tagged { ty: a, .. }, Self::Tagged { ty: b, .. }) => a == b,
            (Self::Constraints(a), Self::Constraints(b)) => a == b,
            (Self::UserData(a), Self::UserData(b)) => a == b,
            _ => false,
        }
    }
}

/// The context the evaluator works in: every container slot is a
/// `TypeContext`, so a closure survives being put into a record or a tuple.
pub type TypeContext = Ty<TypeLeaf>;

impl TypeLeaf {
    pub fn kind_of(&self) -> Kind<NoExt> {
        match self {
            Self::Final(ty) => Kind::OfType(ty.clone()),
            Self::Closure(_) => Kind::TypeFn(None),
            Self::UserData(d) => Kind::OfType(d.payload.as_type()),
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
        }
    }
}

impl Default for TypeLeaf {
    fn default() -> Self {
        TypeLeaf::Final(Type::Any)
    }
}

pub fn as_pattern(value: &TypeValue) -> Option<&Pattern> {
    match value.untag() {
        Ty::Pattern(p) => Some(p),
        Ty::Ext(TypeLeaf::UserData(d)) if &*d.name == ctype::PATTERN_UD => {
            d.payload.as_any().downcast_ref::<Pattern>()
        }
        _ => None,
    }
}

pub fn pattern_value(pattern: Pattern) -> TypeValue {
    Ty::Ext(TypeLeaf::UserData(TypeUserData {
        name: ctype::PATTERN_UD.into(),
        payload: Box::new(pattern),
    }))
}

pub fn unit_value(units: Units) -> TypeValue {
    Ty::Ext(TypeLeaf::UserData(TypeUserData {
        name: ctype::UNIT_UD.into(),
        payload: Box::new(units),
    }))
}

pub fn brand_value(brand: Brand) -> TypeValue {
    Ty::Ext(TypeLeaf::UserData(TypeUserData {
        name: ctype::BRAND_UD.into(),
        payload: Box::new(brand),
    }))
}

/// The type a value denotes when only comparison or printing matters: a
/// closure is `any` because there is no table to intern it into, and the
/// containers are rebuilt around that.
pub fn to_type_lossy(value: &TypeContext) -> Type {
    match value {
        Ty::Ext(TypeLeaf::Final(ty)) => ty.clone(),
        Ty::Ext(TypeLeaf::Tagged { ty, .. }) => to_type_lossy(ty),
        Ty::Ext(TypeLeaf::Closure(_)) | Ty::Ext(TypeLeaf::Constraints(_)) => Ty::Any,
        Ty::Ext(TypeLeaf::UserData(d)) => d.payload.as_type(),
        Ty::Union(ts) => Ty::Union(ts.iter().map(to_type_lossy).collect()),
        Ty::TypeTuple(items, rest) => Ty::TypeTuple(
            items.iter().map(to_type_lossy).collect(),
            rest.as_deref().map(|t| Box::new(to_type_lossy(t))),
        ),
        Ty::Array(inner) => Ty::Array(inner.as_deref().map(|t| Box::new(to_type_lossy(t)))),
        Ty::Table(k, v, mt) => Ty::Table(
            k.as_deref().map(|t| Box::new(to_type_lossy(t))),
            v.as_deref().map(|t| Box::new(to_type_lossy(t))),
            mt.as_deref().map(|t| Box::new(to_type_lossy(t))),
        ),
        Ty::TypeTable(items, mt) => Ty::TypeTable(
            items
                .iter()
                .map(|(k, v)| (k.clone(), Box::new(to_type_lossy(v))))
                .collect(),
            mt.as_deref().map(|t| Box::new(to_type_lossy(t))),
        ),
        Ty::Rec(inner) => Ty::Rec(Box::new(to_type_lossy(inner))),
        Ty::Object {
            id,
            name,
            base,
            args,
            module,
            mt,
        } => Ty::Object {
            id: *id,
            name: name.clone(),
            base: *base,
            args: args.iter().map(to_type_lossy).collect(),
            module: module.clone(),
            mt: mt.as_deref().map(|t| Box::new(to_type_lossy(t))),
        },
        Ty::Any => Ty::Any,
        Ty::Unknown => Ty::Unknown,
        Ty::Never => Ty::Never,
        Ty::Nil => Ty::Nil,
        Ty::Bool => Ty::Bool,
        Ty::Int => Ty::Int,
        Ty::Float => Ty::Float,
        Ty::String => Ty::String,
        Ty::Coroutine => Ty::Coroutine,
        Ty::UserData { name, mt } => Ty::UserData {
            name: name.clone(),
            mt: mt.as_deref().map(|t| Box::new(to_type_lossy(t))),
        },
        Ty::Param(name) => Ty::Param(name.clone()),
        Ty::Var(index) => Ty::Var(*index),
        Ty::Literal(value) => Ty::Literal(value.clone()),
        Ty::TypeFn { id, name } => Ty::TypeFn {
            id: *id,
            name: name.clone(),
        },
        Ty::Function(ft) => Ty::Function(ft.clone()),
        Ty::Brand(brand) => Ty::Brand(brand.clone()),
        Ty::Pattern(pattern) => Ty::Pattern(pattern.clone()),
    }
}

pub fn kind_undecided(value: &TypeValue) -> bool {
    let value = untag(value);
    if let Some(ty) = value.as_type() {
        return matches!(
            ty,
            Ty::Any | Ty::Unknown | Ty::Param(_) | Ty::Var(_) | Ty::TypeFn { .. }
        );
    }
    matches!(
        value,
        Ty::Param(_)
            | Ty::Var(_)
            | Ty::TypeFn { .. }
            | Ty::Unknown
            | Ty::Any
            | Ty::Ext(TypeLeaf::Constraints(_))
    )
}

fn explode(ty: &Type) -> TypeValue {
    match ty {
        Ty::Union(ts) => Ty::Union(ts.iter().map(explode).collect()),
        Ty::TypeTuple(items, rest) => Ty::TypeTuple(
            items.iter().map(explode).collect(),
            rest.as_deref().map(|x| Box::new(explode(x))),
        ),
        Ty::Array(inner) => Ty::Array(inner.as_deref().map(|x| Box::new(explode(x)))),
        Ty::Table(k, v, mt) => Ty::Table(
            k.as_deref().map(|x| Box::new(explode(x))),
            v.as_deref().map(|x| Box::new(explode(x))),
            mt.as_deref().map(|x| Box::new(explode(x))),
        ),
        Ty::TypeTable(items, mt) => Ty::TypeTable(
            items
                .iter()
                .map(|(k, v)| (k.clone(), Box::new(explode(v))))
                .collect(),
            mt.as_deref().map(|x| Box::new(explode(x))),
        ),
        Ty::Rec(inner) => Ty::Rec(Box::new(explode(inner))),
        Ty::Object {
            id,
            name,
            base,
            args,
            module,
            mt,
        } => Ty::Object {
            id: *id,
            name: name.clone(),
            base: *base,
            args: args.iter().map(explode).collect(),
            module: module.clone(),
            mt: mt.as_deref().map(|x| Box::new(explode(x))),
        },
        Ty::Brand(b) => Ty::Brand(b.clone()),
        Ty::Pattern(p) => Ty::Pattern(p.clone()),
        other => Ty::Ext(TypeLeaf::Final(other.clone())),
    }
}

/// Whether a value is a type function, in any evaluator shape.
pub fn is_typefn_value(value: &TypeValue) -> bool {
    match untag(value) {
        Ty::Ext(TypeLeaf::Closure(_)) => true,
        Ty::Ext(TypeLeaf::Final(Type::TypeFn { .. })) => true,
        Ty::TypeFn { .. } => true,
        Ty::Union(items) => items.iter().all(is_typefn_value),
        _ => false,
    }
}

pub fn kind_accepts(kind: &Kind<NoExt>, value: &TypeValue) -> Result<(), String> {
    let expanded;
    let value = match untag(value) {
        Ty::Ext(TypeLeaf::Final(ty)) => {
            expanded = explode(ty);
            &expanded
        }
        other => other,
    };
    // TypeFn is a real constraint; the undecided rule would pass everything.
    if !matches!(kind, Kind::TypeFn(_)) && kind_undecided(value) {
        return Ok(());
    }
    let ty = value;
    match kind {
        Kind::AnyType => Ok(()),
        Kind::OfType(bound) => {
            if matches!(ty, Ty::Ext(TypeLeaf::Closure(_))) {
                return Err(format!("expected {bound}, got a type function"));
            }
            let arg = value.to_type();
            if bound.accepts(&arg) {
                Ok(())
            } else {
                Err(format!("expected {bound}, got {arg}"))
            }
        }
        Kind::LiteralType(bound) => match value.to_type() {
            Ty::Literal(lit) => {
                let arg = Ty::Literal(lit);
                if bound.accepts(&arg) {
                    Ok(())
                } else {
                    Err(format!("expected a literal of {bound}, got {arg}"))
                }
            }
            other => Err(format!("expected a literal type, got {other}")),
        },
        Kind::Shape(shape, args) => shape_accepts(*shape, args, value),
        Kind::TypeFn(_) => {
            if is_typefn_value(value) {
                Ok(())
            } else {
                Err(format!("expected a type function, got {}", value.to_type()))
            }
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
    match (shape, ty) {
        (KindShape::Object, Ty::Object { args: slots, .. }) => {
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
        (KindShape::Array, Ty::Array(inner)) => {
            if args.len() > 1 {
                return Err("expected at most one kind argument for type array".to_owned());
            }
            match (args.first(), inner.as_deref()) {
                (Some(kind), Some(inner)) => kind_accepts(kind, inner),
                (Some(_), None) | (None, _) => Ok(()),
            }
        }
        (KindShape::Table, Ty::Table(k, v, _)) => {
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
        (KindShape::Record, Ty::TypeTable(..)) => {
            if args.is_empty() {
                Ok(())
            } else {
                Err("expected no kind arguments for type record".to_owned())
            }
        }
        (KindShape::Tuple, Ty::TypeTuple(items, _)) => {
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
        (KindShape::Union, Ty::Union(_)) => {
            if args.is_empty() {
                Ok(())
            } else {
                Err("expected no kind arguments for type union".to_owned())
            }
        }
        (KindShape::Pattern, other) if as_pattern(other).is_some() => {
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

pub fn collapse(value: &TypeContext, closures: &mut Vec<TypeClosure>) -> Type {
    let mut leaf = |value: &TypeLeaf| match value {
        TypeLeaf::Final(ty) => ty.clone(),
        TypeLeaf::Tagged { ty, .. } => collapse(ty, closures),
        TypeLeaf::Closure(c) => {
            let id = match closures.iter().position(|k| k == c.as_ref()) {
                Some(id) => id,
                None => {
                    closures.push((**c).clone());
                    closures.len() - 1
                }
            };
            Ty::TypeFn {
                id,
                name: c.name().into(),
            }
        }
        TypeLeaf::Constraints(_) => Ty::Any,
        TypeLeaf::UserData(d) => d.payload.as_type(),
    };
    match value {
        Ty::Ext(ext) => leaf(ext),
        Ty::Union(ts) => Ty::Union(ts.iter().map(|x| collapse(x, closures)).collect()),
        Ty::TypeTuple(items, rest) => Ty::TypeTuple(
            items.iter().map(|x| collapse(x, closures)).collect(),
            rest.as_deref().map(|x| Box::new(collapse(x, closures))),
        ),
        Ty::Array(inner) => Ty::Array(inner.as_deref().map(|x| Box::new(collapse(x, closures)))),
        Ty::Table(k, v, mt) => Ty::Table(
            k.as_deref().map(|x| Box::new(collapse(x, closures))),
            v.as_deref().map(|x| Box::new(collapse(x, closures))),
            mt.as_deref().map(|x| Box::new(collapse(x, closures))),
        ),
        Ty::TypeTable(items, mt) => Ty::TypeTable(
            items
                .iter()
                .map(|(k, v)| (k.clone(), Box::new(collapse(v, closures))))
                .collect(),
            mt.as_deref().map(|x| Box::new(collapse(x, closures))),
        ),
        Ty::Rec(inner) => Ty::Rec(Box::new(collapse(inner, closures))),
        Ty::Object {
            id,
            name,
            base,
            args,
            module,
            mt,
        } => Ty::Object {
            id: *id,
            name: name.clone(),
            base: *base,
            args: args.iter().map(|x| collapse(x, closures)).collect(),
            module: module.clone(),
            mt: mt.as_deref().map(|x| Box::new(collapse(x, closures))),
        },
        Ty::Any => Ty::Any,
        Ty::Unknown => Ty::Unknown,
        Ty::Never => Ty::Never,
        Ty::Nil => Ty::Nil,
        Ty::Bool => Ty::Bool,
        Ty::Int => Ty::Int,
        Ty::Float => Ty::Float,
        Ty::String => Ty::String,
        Ty::Coroutine => Ty::Coroutine,
        Ty::UserData { name, mt } => Ty::UserData {
            name: name.clone(),
            mt: mt.as_deref().map(|x| Box::new(collapse(x, closures))),
        },
        Ty::Param(name) => Ty::Param(name.clone()),
        Ty::Var(index) => Ty::Var(*index),
        Ty::Literal(value) => Ty::Literal(value.clone()),
        Ty::TypeFn { id, name } => Ty::TypeFn {
            id: *id,
            name: name.clone(),
        },
        Ty::Function(ft) => Ty::Function(ft.clone()),
        Ty::Brand(brand) => Ty::Brand(brand.clone()),
        Ty::Pattern(pattern) => Ty::Pattern(pattern.clone()),
    }
}

#[inline]
/// Embeds a final type into the type context unchanged.
pub fn lift(value: &Type) -> TypeContext {
    Ty::Ext(TypeLeaf::Final(value.clone()))
}

#[inline]
/// Embeds one evaluator value into the type context.
pub fn lift_value(value: &TypeValue) -> TypeContext {
    value.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use duka_shared::value::ConstValue;

    fn unit_mul(_: Box<[TypeValue]>) -> crate::analyzer::builtin::arg::TypeResult {
        Err("test stub".to_owned())
    }

    #[test]
    fn a_pattern_value_is_userdata_and_materializes_back() {
        use duka_shared::dtype::{CmpOp, NumPred, Pred};

        let p = Pattern {
            base: Type::Int,
            pred: Pred::Int(NumPred::cmp(CmpOp::Gt, 0)),
        };
        let value = pattern_value(p.clone());
        assert!(matches!(value, Ty::Ext(TypeLeaf::UserData(_))));
        assert_eq!(value.to_type(), Ty::Pattern(Box::new(p.clone())));
        assert_eq!(as_pattern(&value), Some(&p));
    }

    #[test]
    fn a_unit_value_is_userdata_and_materializes_back() {
        use duka_shared::dtype::Label;

        let b = Brand {
            base: Type::Int,
            label: Label::Unit(duka_shared::dtype::Units::default()),
        };
        let value = brand_value(b.clone());
        assert!(matches!(value, Ty::Ext(TypeLeaf::UserData(_))));
        assert_eq!(value.to_type(), Ty::Brand(Box::new(b)));
    }

    #[test]
    fn collapse_interns_a_closure_inside_a_record() {
        let record = TypeContext::TypeTable(
            vec![(
                ConstValue::String(b"__mul".to_vec().into_boxed_slice()),
                Box::new(Ty::Ext(TypeLeaf::Closure(Box::new(TypeClosure::rust(
                    "MulUnit",
                    crate::analyzer::builtin::TypeFunctionBuiltin::Plain(unit_mul),
                ))))),
            )],
            None,
        );
        let mut closures = vec![];
        let ty = collapse(&record, &mut closures);
        let Ty::TypeTable(fields, _) = ty else {
            panic!("the record shape is kept");
        };
        assert!(matches!(*fields[0].1, Ty::TypeFn { .. }));
        assert_eq!(closures.len(), 1, "the closure is interned once");
    }

    #[test]
    fn collapse_descends_through_a_container_tree() {
        let inner = TypeContext::TypeTable(
            vec![(
                ConstValue::String(b"a".to_vec().into_boxed_slice()),
                Box::new(Ty::Ext(TypeLeaf::Final(Ty::Int))),
            )],
            None,
        );
        let value = TypeContext::TypeTuple(vec![inner], Some(Box::new(Ty::String)));
        let ty = collapse(&value, &mut vec![]);
        let Ty::TypeTuple(items, rest) = ty else {
            panic!("the tuple shape is kept");
        };
        assert!(matches!(items[0], Ty::TypeTable(..)));
        assert!(matches!(rest.as_deref(), Some(Ty::String)));
    }

    #[test]
    fn lift_then_collapse_is_the_same_type() {
        let ty = Ty::TypeTable(
            vec![(
                ConstValue::String(b"a".to_vec().into_boxed_slice()),
                Box::new(Ty::Int),
            )],
            None,
        );
        assert_eq!(collapse(&lift(&ty), &mut vec![]), ty);
    }
}

/// The evaluator's value: the type context, with the intermediates it carries.
pub type TypeValue = TypeContext;

#[inline(always)]
pub fn tv(value: Type) -> TypeValue {
    Ty::Ext(TypeLeaf::Final(value))
}

#[inline(always)]
pub fn closure(value: Box<TypeClosure>) -> TypeValue {
    Ty::Ext(TypeLeaf::Closure(value))
}

#[inline(always)]
pub fn tagged(ty: TypeContext, id: usize) -> TypeValue {
    Ty::Ext(TypeLeaf::Tagged {
        ty: Box::new(ty),
        id,
    })
}

/// The value under any number of tags: a tag records which call produced a
/// value, not what the value is, so reading one never depends on it.
pub fn untag(value: &TypeValue) -> &TypeValue {
    match value {
        Ty::Ext(TypeLeaf::Tagged { ty, .. }) => untag(ty),
        other => other,
    }
}

#[inline(always)]
pub fn constraints(value: Box<[Constraint]>) -> TypeValue {
    Ty::Ext(TypeLeaf::Constraints(value))
}

pub trait TypeValueExt {
    fn accepts(&self, other: &Self) -> bool;
    fn without_tag(self) -> Self;
    fn untag(&self) -> &Self;
    fn as_type(&self) -> Option<&Type>;
    fn to_type(&self) -> Type;
    fn to_type_in(&self, closures: &mut Vec<TypeClosure>) -> Type;
}

impl TypeValueExt for TypeValue {
    #[inline]
    fn accepts(&self, other: &TypeValue) -> bool {
        match (self.as_type(), other.as_type()) {
            (Some(a), Some(b)) => a.accepts(b),
            _ => true,
        }
    }
    #[inline]
    fn without_tag(self) -> Self {
        match self {
            Ty::Ext(TypeLeaf::Tagged { ty, .. }) => *ty,
            other => other,
        }
    }
    #[inline]
    fn untag(&self) -> &Self {
        untag(self)
    }
    #[inline]
    fn as_type(&self) -> Option<&Type> {
        match self {
            Ty::Ext(TypeLeaf::Final(ty)) => Some(ty),
            Ty::Ext(TypeLeaf::Tagged { ty, .. }) => ty.as_type(),
            _ => None,
        }
    }
    #[inline]
    fn to_type(&self) -> Type {
        to_type_lossy(self)
    }
    #[inline]
    fn to_type_in(&self, closures: &mut Vec<TypeClosure>) -> Type {
        collapse(self, closures)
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
                Inline { name, params, ret },
                Inline {
                    name: name2,
                    params: params2,
                    ret: ret2,
                },
            ) => name == name2 && params == params2 && ret == ret2,
            (Rust { name, .. }, Rust { name: name2, .. }) => {
                name == name2 // Only check name, leave alone function pointer
            }
            _ => false,
        }
    }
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

    pub fn inline(name: &str, params: Box<[TypeFnParam]>, ret: &TypeDesc) -> Self {
        TypeClosure::Inline {
            name: name.into(),
            params,
            ret: Box::new(ret.clone()),
        }
    }

    pub fn rust(name: &str, func: crate::analyzer::builtin::TypeFunctionBuiltin) -> Self {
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
