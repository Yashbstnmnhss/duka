use std::{
    collections::HashMap,
    fmt::Display,
    hash::Hash,
    ops::{BitAnd, BitOr},
    str::Chars,
};

use duka_macros::Info;
use serde::{Deserialize, Serialize};

use crate::{
    constants::{ckind, cpar, ctype},
    effects::EffectSet,
    errors::Span,
    types::{BinOp, Spanned, UnOp},
    utils::{MultiPeekable, MultiPeekableExtension},
    value::{ConstValue, DukaFloat, DukaFloatWrapper, DukaInt},
};

/// The container skeleton both contexts (value-context & type-context) are built from.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default, Info)]
#[shy]
pub enum Ty<L> {
    /* Real Type */
    #[tag(literal)]
    #[tag(pure)]
    Nil,
    #[tag(pure)]
    #[tag(basic)]
    Bool,
    #[tag(pure)]
    #[tag(basic)]
    #[tag(numeric)]
    Int,
    #[tag(pure)]
    #[tag(basic)]
    #[tag(numeric)]
    Float,
    #[tag(pure)]
    #[tag(basic)]
    String,
    #[tag(pure)]
    #[tag(array_like)]
    Array(Option<Box<Ty<L>>>),
    #[tag(pure)]
    #[tag(table_like)]
    /// key/value types, plus the metatable type `set_metatable` attached
    Table(Option<Box<Ty<L>>>, Option<Box<Ty<L>>>, Option<Box<Ty<L>>>),
    #[tag(table_like)]
    Object {
        id: ObjectId,
        name: Box<str>,
        base: Option<ObjectId>,
        args: Box<[Ty<L>]>,
        module: Option<Box<str>>,
        /// metatable attached to the class table itself, not to instances
        mt: Option<Box<Ty<L>>>,
    },
    #[tag(table_like)]
    Enum {
        id: EnumId,
        name: Box<str>,
        args: Box<[Ty<L>]>,
        module: Option<Box<str>>,
        variant: Option<Box<str>>,
    },
    // A pure function with pure types, see TypeDesc::Function for not pure types
    Function(Option<FunctionType>),
    /// A coroutine handle.
    ///
    /// `spawn` hands one back and `go` takes one, so it is a thing of its own
    /// rather than any of the things it carries.
    #[tag(pure)]
    #[tag(basic)]
    Coroutine,
    /// A userdata value: a payload the runtime owns.
    ///
    /// The name is what tells one userdata from another -- a file is not a
    /// regular expression. An empty name means a userdata of any kind.
    UserData {
        name: Box<str>,
        mt: Option<Box<Ty<L>>>,
    },
    /* Epyt Laer */

    /* Type Mode */
    /// 值层泛型占位(泛型函数/对象体内的类型参数)
    #[tag(inter)]
    Param(Box<str>),
    /// A type parameter of the enclosing signature, by index into its
    /// `type_vars`. Bound by that list, so -- unlike `Param` -- it is part of a
    /// final type rather than an evaluation intermediate.
    #[tag(inter)]
    Var(usize),
    #[tag(literal)]
    Literal(ConstValue),
    /// `[type, type, type]`: a known prefix and an optional repeated tail.
    /// `None` is a tuple of exactly its members; `Some(t)` is zero or more `t`
    /// after them, which is what `[...t]` writes.
    #[tag(array_like)]
    TypeTuple(Vec<Ty<L>>, Option<Box<Ty<L>>>),
    /// `{ literal: type }` key can be any ConstValue
    #[tag(table_like)]
    TypeTable(
        Vec<(ConstValue, Box<Ty<L>>)>,
        Option<Box<Ty<L>>>, /* metatable */
    ),
    Rec(Box<Ty<L>>),
    /// A nominal label on any type
    Brand(Box<Brand>),
    Pattern(Box<Pattern>),
    /* Edom Epyt */

    /* Special */
    #[default]
    #[tag(pure)]
    #[tag(top)]
    Any,
    #[tag(pure)]
    #[tag(top)]
    Unknown,
    #[tag(pure)]
    #[tag(bottom)]
    Never,
    Union(Box<[Ty<L>]>),
    /// A structural type plus normalized modifiers.
    ///
    /// Brand, pattern and readonly are represented here instead of as nested
    /// `Ty` variants. Legacy `Brand`/`Pattern` variants remain for migration.
    Modified(Box<ModifiedType<L>>),
    /// What this instantiation adds past the final world: the evaluator's own
    /// intermediates (closures, placeholders). The value context cannot inhabit
    /// it, so a `Type` can never hold one.
    Ext(L),
    /* Laiceps */
}

/// The structural identity of a type.
///
/// Modifiers such as readonly, brands and patterns do not belong in this
/// enum: they constrain or qualify a `TypeKind`, and can be composed in
/// `TypeModifiers`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Info)]
#[shy]
pub enum TypeKind<L> {
    Nil,
    Bool,
    Int,
    Float,
    String,
    Array(Option<Box<Ty<L>>>),
    Table(Option<Box<Ty<L>>>, Option<Box<Ty<L>>>, Option<Box<Ty<L>>>),
    Object {
        id: ObjectId,
        name: Box<str>,
        base: Option<ObjectId>,
        args: Box<[Ty<L>]>,
        module: Option<Box<str>>,
        mt: Option<Box<Ty<L>>>,
    },
    Enum {
        id: EnumId,
        name: Box<str>,
        args: Box<[Ty<L>]>,
        module: Option<Box<str>>,
        variant: Option<Box<str>>,
    },
    Function(Option<FunctionType>),
    Coroutine,
    UserData {
        name: Box<str>,
        mt: Option<Box<Ty<L>>>,
    },
    Param(Box<str>),
    Var(usize),
    Literal(ConstValue),
    Tuple(Vec<Ty<L>>, Option<Box<Ty<L>>>),
    Record(Vec<(ConstValue, Box<Ty<L>>)>, Option<Box<Ty<L>>>),
    Recursive(Box<Ty<L>>),
    Union(Box<[Ty<L>]>),
    Any,
    Unknown,
    Never,
    Ext(L),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Info)]
pub enum ReadonlyKind {
    Shallow,
    Deep,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Info)]
pub enum TypeMark {
    Brand(Label),
    Pattern(Pred),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Info)]
pub enum Nilability {
    Unknown,
    Nilable,
    Nonnilable,
}

/// Modifiers attached to a structural type.
///
/// They are intentionally normalized as a set rather than as nested enum
/// variants. This prevents arbitrary chains such as
/// readonly(brand(pattern(int))) while preserving combinations.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct TypeModifiers {
    pub readonly: Option<ReadonlyKind>,
    pub nilability: Option<Nilability>,
    pub marks: Vec<TypeMark>,
}

impl TypeModifiers {
    pub fn push_mark(&mut self, mark: TypeMark) {
        match &mark {
            TypeMark::Brand(Label::Unit(_)) => {
                self.marks
                    .retain(|existing| !matches!(existing, TypeMark::Brand(Label::Unit(_))));
            }
            _ => {}
        }
        if !self.marks.contains(&mark) {
            self.marks.push(mark);
        }
    }
}

/// Canonical representation for a structural type with modifiers.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModifiedType<L> {
    pub kind: TypeKind<L>,
    pub modifiers: TypeModifiers,
}

impl<L: Clone> TypeKind<L> {
    pub fn to_type(&self) -> Ty<L> {
        match self {
            TypeKind::Nil => Ty::Nil,
            TypeKind::Bool => Ty::Bool,
            TypeKind::Int => Ty::Int,
            TypeKind::Float => Ty::Float,
            TypeKind::String => Ty::String,
            TypeKind::Array(inner) => Ty::Array(inner.clone()),
            TypeKind::Table(k, v, mt) => Ty::Table(k.clone(), v.clone(), mt.clone()),
            TypeKind::Object {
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
                args: args.clone(),
                module: module.clone(),
                mt: mt.clone(),
            },
            TypeKind::Enum {
                id,
                name,
                args,
                module,
                variant,
            } => Ty::Enum {
                id: *id,
                name: name.clone(),
                args: args.clone(),
                module: module.clone(),
                variant: variant.clone(),
            },
            TypeKind::Function(ft) => Ty::Function(ft.clone()),
            TypeKind::Coroutine => Ty::Coroutine,
            TypeKind::UserData { name, mt } => Ty::UserData {
                name: name.clone(),
                mt: mt.clone(),
            },
            TypeKind::Param(name) => Ty::Param(name.clone()),
            TypeKind::Var(index) => Ty::Var(*index),
            TypeKind::Literal(value) => Ty::Literal(value.clone()),
            TypeKind::Tuple(items, rest) => Ty::TypeTuple(items.clone(), rest.clone()),
            TypeKind::Record(fields, mt) => Ty::TypeTable(fields.clone(), mt.clone()),
            TypeKind::Recursive(inner) => Ty::Rec(inner.clone()),
            TypeKind::Union(items) => Ty::Union(items.clone()),
            TypeKind::Any => Ty::Any,
            TypeKind::Unknown => Ty::Unknown,
            TypeKind::Never => Ty::Never,
            TypeKind::Ext(ext) => Ty::Ext(ext.clone()),
        }
    }
}

impl ModifiedType<NoExt> {
    pub fn to_type(&self) -> Type {
        let mut ty = self.kind.to_type();
        for mark in &self.modifiers.marks {
            ty = match mark {
                TypeMark::Brand(label) => Ty::Brand(Box::new(Brand {
                    base: ty,
                    label: label.clone(),
                })),
                TypeMark::Pattern(pred) => Ty::Pattern(Box::new(Pattern {
                    base: ty,
                    pred: pred.clone(),
                })),
            };
        }
        ty
    }

    pub fn from_type(ty: &Type) -> Self {
        match ty {
            Type::Brand(brand) => {
                let mut modified = Self::from_type(&brand.base);
                modified
                    .modifiers
                    .push_mark(TypeMark::Brand(brand.label.clone()));
                modified
            }
            Type::Pattern(pattern) => {
                let mut modified = Self::from_type(&pattern.base);
                modified
                    .modifiers
                    .push_mark(TypeMark::Pattern(pattern.pred.clone()));
                modified
            }
            Type::Rec(inner) => Self {
                kind: TypeKind::Recursive(inner.clone()),
                modifiers: TypeModifiers::default(),
            },
            Type::Nil => Self {
                kind: TypeKind::Nil,
                modifiers: TypeModifiers::default(),
            },
            Type::Bool => Self {
                kind: TypeKind::Bool,
                modifiers: TypeModifiers::default(),
            },
            Type::Int => Self {
                kind: TypeKind::Int,
                modifiers: TypeModifiers::default(),
            },
            Type::Float => Self {
                kind: TypeKind::Float,
                modifiers: TypeModifiers::default(),
            },
            Type::String => Self {
                kind: TypeKind::String,
                modifiers: TypeModifiers::default(),
            },
            Type::Array(inner) => Self {
                kind: TypeKind::Array(inner.clone()),
                modifiers: TypeModifiers::default(),
            },
            Type::Table(k, v, mt) => Self {
                kind: TypeKind::Table(k.clone(), v.clone(), mt.clone()),
                modifiers: TypeModifiers::default(),
            },
            Type::Object {
                id,
                name,
                base,
                args,
                module,
                mt,
            } => Self {
                kind: TypeKind::Object {
                    id: *id,
                    name: name.clone(),
                    base: *base,
                    args: args.clone(),
                    module: module.clone(),
                    mt: mt.clone(),
                },
                modifiers: TypeModifiers::default(),
            },
            Type::Enum {
                id,
                name,
                args,
                module,
                variant,
            } => Self {
                kind: TypeKind::Enum {
                    id: *id,
                    name: name.clone(),
                    args: args.clone(),
                    module: module.clone(),
                    variant: variant.clone(),
                },
                modifiers: TypeModifiers::default(),
            },
            Type::Function(ft) => Self {
                kind: TypeKind::Function(ft.clone()),
                modifiers: TypeModifiers::default(),
            },
            Type::Coroutine => Self {
                kind: TypeKind::Coroutine,
                modifiers: TypeModifiers::default(),
            },
            Type::UserData { name, mt } => Self {
                kind: TypeKind::UserData {
                    name: name.clone(),
                    mt: mt.clone(),
                },
                modifiers: TypeModifiers::default(),
            },
            Type::Param(name) => Self {
                kind: TypeKind::Param(name.clone()),
                modifiers: TypeModifiers::default(),
            },
            Type::Var(index) => Self {
                kind: TypeKind::Var(*index),
                modifiers: TypeModifiers::default(),
            },
            Type::Literal(value) => Self {
                kind: TypeKind::Literal(value.clone()),
                modifiers: TypeModifiers::default(),
            },
            Type::TypeTuple(items, rest) => Self {
                kind: TypeKind::Tuple(items.clone(), rest.clone()),
                modifiers: TypeModifiers::default(),
            },
            Type::TypeTable(fields, mt) => Self {
                kind: TypeKind::Record(fields.clone(), mt.clone()),
                modifiers: TypeModifiers::default(),
            },
            Type::Any => Self {
                kind: TypeKind::Any,
                modifiers: TypeModifiers::default(),
            },
            Type::Unknown => Self {
                kind: TypeKind::Unknown,
                modifiers: TypeModifiers::default(),
            },
            Type::Never => Self {
                kind: TypeKind::Never,
                modifiers: TypeModifiers::default(),
            },
            Type::Union(items) => Self {
                kind: TypeKind::Union(items.clone()),
                modifiers: TypeModifiers::default(),
            },
            Type::Modified(modified) => modified.as_ref().clone(),
            Type::Ext(_) => unreachable!("NoExt cannot contain Ext"),
        }
    }

    pub fn canonical(ty: &Type) -> Type {
        let modified = Self::from_type(ty);
        match ty {
            Type::Brand(_) | Type::Pattern(_) | Type::Rec(_) => Type::Modified(Box::new(modified)),
            Type::Modified(_) => ty.clone(),
            _ => ty.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum Kind<L> {
    OfType(Ty<L>),
    LiteralType(Ty<L>),
    Shape(KindShape, Box<[Kind<L>]>),
    /// A type family. Its signature is written in kinds, so a family can take
    /// and return other families -- `(kind, ...) -> kind` rather than a plain
    /// `FunctionType` whose slots are concrete types.
    TypeFn(Option<Box<FunctionKind<L>>>),
    Either(Box<[Kind<L>]>),
    #[default]
    AnyType,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct FunctionKind<L> {
    pub params: Box<[Kind<L>]>,
    pub returns: Box<[Kind<L>]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KindShape {
    Enum,
    Object,
    Array,
    Table,
    Record,
    Tuple,
    Union,
    Pattern,
}

impl KindShape {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            ctype::ENUM => KindShape::Enum,
            ctype::OBJ => KindShape::Object,
            ctype::ARR | ctype::LIST => KindShape::Array,
            ctype::TAB => KindShape::Table,
            ckind::RECORD => KindShape::Record,
            ckind::TUPLE => KindShape::Tuple,
            ckind::UNION => KindShape::Union,
            ckind::PATTERN => KindShape::Pattern,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            KindShape::Enum => ctype::ENUM,
            KindShape::Object => ctype::OBJ,
            KindShape::Array => ctype::ARR,
            KindShape::Table => ctype::TAB,
            KindShape::Record => ckind::RECORD,
            KindShape::Tuple => ckind::TUPLE,
            KindShape::Union => ckind::UNION,
            KindShape::Pattern => ckind::PATTERN,
        }
    }
}

impl<L> Kind<L> {
    pub fn simple_name_of(&self) -> String {
        match self {
            Self::AnyType => "anytype".to_owned(),
            Self::Either(items) => items
                .iter()
                .map(Kind::simple_name_of)
                .collect::<Vec<_>>()
                .join(" | "),
            Self::LiteralType(_) => "const".to_owned(),
            Self::Shape(s, a) if a.is_empty() => s.name().to_owned(),
            Self::Shape(s, a) => format!(
                "{}<{}>",
                s.name(),
                a.iter()
                    .map(Kind::simple_name_of)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::OfType(t) => format!("type {}", t.name()),
            Self::TypeFn(_) => format!("type fn"),
        }
    }
}

impl<L: Display + PartialEq> Display for Kind<L> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Kind::AnyType => write!(f, "type"),
            Kind::OfType(ty) => write!(f, "type {ty}"),
            Kind::LiteralType(bound) => {
                if matches!(bound, Ty::Any | Ty::Unknown) {
                    write!(f, "const")
                } else {
                    write!(f, "const {bound}")
                }
            }
            Kind::Shape(shape, args) if args.is_empty() => write!(f, "type {}", shape.name()),
            Kind::Shape(shape, args) => {
                let args = args
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                write!(f, "type {}<{args}>", shape.name())
            }
            Kind::TypeFn(_) => write!(f, "type fn"),
            Kind::Either(members) => {
                let members = members
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(" | ");
                write!(f, "{members}")
            }
        }
    }
}

/// The value context has nothing past the final forms.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NoExt {}

pub type Type = Ty<NoExt>;
/// Rewrites the named parameters of a signature into bound `Var` indices.
pub fn to_vars(t: &Type, names: &[&str]) -> Type {
    map_type(t, &mut |leaf| match leaf {
        Type::Param(name) => names.iter().position(|n| *n == &**name).map(Type::Var),
        _ => None,
    })
}

pub fn map_type(t: &Type, f: &mut impl FnMut(&Type) -> Option<Type>) -> Type {
    if let Some(replaced) = f(t) {
        return replaced;
    }
    match t {
        Type::Modified(modified) => {
            let mapped = map_type(&modified.kind.to_type(), f);
            let mut decomp = ModifiedType::from_type(&mapped);
            decomp.modifiers = modified.modifiers.clone();
            Type::Modified(Box::new(decomp))
        }
        Type::Union(ts) => Type::Union(ts.iter().map(|x| map_type(x, f)).collect()),
        Type::TypeTuple(items, rest) => Type::TypeTuple(
            items.iter().map(|x| map_type(x, f)).collect(),
            rest.as_deref().map(|x| Box::new(map_type(x, f))),
        ),
        Type::Array(inner) => Type::Array(inner.as_deref().map(|x| Box::new(map_type(x, f)))),
        Type::Table(k, v, mt) => Type::Table(
            k.as_deref().map(|x| Box::new(map_type(x, f))),
            v.as_deref().map(|x| Box::new(map_type(x, f))),
            mt.as_deref().map(|x| Box::new(map_type(x, f))),
        ),
        Type::TypeTable(items, mt) => Type::TypeTable(
            items
                .iter()
                .map(|(k, v)| (k.clone(), Box::new(map_type(v, f))))
                .collect(),
            mt.as_deref().map(|x| Box::new(map_type(x, f))),
        ),
        Type::Function(Some(ft)) => Type::Function(Some(FunctionType {
            params: ft.params.iter().map(|x| map_type(x, f)).collect(),
            required_params: ft.required_params,
            var_arg: ft.var_arg,
            var_arg_bind: ft.var_arg_bind.clone(),
            returns: ft.returns.iter().map(|x| map_type(x, f)).collect(),
            return_var_arg: ft
                .return_var_arg
                .as_deref()
                .map(|x| Box::new(map_type(x, f))),
            return_var_arg_bind: ft.return_var_arg_bind.clone(),
            type_vars: ft
                .type_vars
                .iter()
                .map(|v| TypeVar {
                    name: v.name.clone(),
                    bound: v.bound.as_deref().map(|b| Box::new(map_type(b, f))),
                    default: v.default.as_deref().map(|d| Box::new(map_type(d, f))),
                    literal: v.literal,
                    pack: v.pack,
                })
                .collect(),
            decl: ft.decl.clone(),
            effects: ft.effects,
        })),
        Type::Rec(inner) => Type::Rec(Box::new(map_type(inner, f))),
        Type::Brand(b) => Type::Brand(Box::new(Brand {
            base: map_type(&b.base, f),
            label: b.label.clone(),
        })),
        Type::Pattern(p) => Type::Pattern(Box::new(Pattern {
            base: map_type(&p.base, f),
            pred: p.pred.clone(),
        })),
        Type::Object {
            id,
            name,
            base,
            args,
            module,
            mt,
        } => Type::Object {
            id: *id,
            name: name.clone(),
            base: *base,
            args: args.iter().map(|x| map_type(x, f)).collect(),
            module: module.clone(),
            mt: mt.as_deref().map(|x| Box::new(map_type(x, f))),
        },
        Type::Enum {
            id,
            name,
            args,
            module,
            variant,
        } => Type::Enum {
            id: *id,
            name: name.clone(),
            args: args.iter().map(|x| map_type(x, f)).collect(),
            module: module.clone(),
            variant: variant.clone(),
        },
        other => other.clone(),
    }
}
pub type ObjectId = usize;
pub type EnumId = usize;

/// A label a type carries. `base` is what the label sits on, so unwrapping one
/// leaves the type that was written underneath it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Brand {
    pub base: Type,
    pub label: Label,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Label {
    /// A dimension: a free abelian group over symbols, so `m * s` is `m·s`.
    Unit(Units),
    /// A name with no algebra behind it: `UserId * UserId` is an error.
    Nominal(Box<str>),
}

/// The exponent vector of a unit label, normalized: sorted by symbol, one entry
/// per symbol, no zero exponents. The empty vector is dimensionless, which is
/// the same type as carrying no label at all.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct Units(pub Box<[(Box<str>, i32)]>);

impl<L> Ty<L> {
    pub const fn is_enum(&self) -> bool {
        matches!(self, Self::Enum { .. })
    }
}

fn as_float(p: NumPred<DukaInt>) -> NumPred<DukaFloatWrapper> {
    p.map(|i| DukaFloatWrapper(i as DukaFloat))
}

/// A value constraint carried by a type. `base` is what it constrains, so the
/// two are always the same scalar.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Pattern {
    pub base: Type,
    pub pred: Pred,
}

impl Pattern {
    #[inline]
    pub fn accepts(&self, other: &Pattern) -> bool {
        self.base.accepts(&other.base) && self.pred.accepts(&other.pred)
    }
}

/// How a predicate applies to a container's elements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Quant {
    /// Every element satisfies the inner predicate.
    ForAll,
    /// At least one element satisfies the inner predicate.
    Exists,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Pred {
    Num(NumPred<DukaFloatWrapper>),
    Int(NumPred<DukaInt>),
    Text(TextPred),
    /// A predicate over the elements of the base container.
    Quant(Quant, Box<Pred>),
}

impl Pred {
    /// Conjunction of two predicates over the same base.
    pub fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::Num(a), Self::Num(b)) => Self::Num(a.and(b)),
            (Self::Int(a), Self::Int(b)) => Self::Int(a.and(b)),
            (Self::Int(a), Self::Num(b)) => Self::Num(as_float(a).and(b)),
            (Self::Num(a), Self::Int(b)) => Self::Num(a.and(as_float(b))),
            (Self::Text(a), Self::Text(b)) => Self::Text(TextPred::And(vec![a, b].into())),
            (Self::Quant(q, a), Self::Quant(q2, b)) if q == q2 => {
                Self::Quant(q, Box::new((*a).and(*b)))
            }
            (a, _) => a,
        }
    }

    /// Disjunction of two predicates over the same base.
    pub fn or(self, other: Self) -> Self {
        match (self, other) {
            (Self::Num(a), Self::Num(b)) => Self::Num(a.or(b)),
            (Self::Int(a), Self::Int(b)) => Self::Int(a.or(b)),
            (Self::Int(a), Self::Num(b)) => Self::Num(as_float(a).or(b)),
            (Self::Num(a), Self::Int(b)) => Self::Num(a.or(as_float(b))),
            (Self::Text(a), Self::Text(b)) => Self::Text(TextPred::Or(vec![a, b].into())),
            (Self::Quant(q, a), Self::Quant(q2, b)) if q == q2 => {
                Self::Quant(q, Box::new((*a).or(*b)))
            }
            (a, _) => a,
        }
    }

    /// Negation of a predicate.
    pub fn not(self) -> Self {
        match self {
            Self::Num(p) => Self::Num(p.not()),
            Self::Int(p) => Self::Int(p.not()),
            Self::Text(p) => Self::Text(TextPred::Not(Box::new(p))),
            // `not forall P` = `exists not P`, and the other way round.
            Self::Quant(q, p) => Self::Quant(
                match q {
                    Quant::ForAll => Quant::Exists,
                    Quant::Exists => Quant::ForAll,
                },
                Box::new(p.not()),
            ),
        }
    }

    pub fn accepts(&self, other: &Pred) -> bool {
        match (self, other) {
            (Self::Num(p), Self::Num(p2)) => p.accepts(p2),
            (Self::Int(p), Self::Int(p2)) => p.accepts(p2),
            (Self::Num(p), Self::Int(p2)) => {
                p.accepts(&p2.clone().map(|i| DukaFloatWrapper::from(i as DukaFloat)))
            }
            (Self::Int(_), Self::Num(_)) => false,
            (Self::Text(p), Self::Text(p2)) => p.accepts(p2),
            (Self::Quant(q, p), Self::Quant(q2, p2)) => q == q2 && p.accepts(p2),
            _ => false,
        }
    }

    /// Whether a single constant value satisfies this predicate. A quantified
    /// predicate says nothing about one value; it is checked against a
    /// container by `accepts_value` instead.
    pub fn holds(&self, value: &ConstValue) -> bool {
        match (self, value) {
            (Self::Int(pred), ConstValue::Int(i)) => pred.contains(i),
            (Self::Int(pred), ConstValue::Float(f)) => pred.contains(&DukaFloatWrapper::from(*f)),
            (Self::Num(pred), ConstValue::Float(f)) => {
                pred.contains::<DukaFloatWrapper>(&(*f).into())
            }
            (Self::Num(pred), ConstValue::Int(i)) => {
                pred.contains::<DukaFloatWrapper>(&(*i as DukaFloat).into())
            }
            (Self::Text(pred), ConstValue::String(text)) => pred.check(text),
            _ => false,
        }
    }
}

impl Display for Pred {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Pred::Int(int_pred) => write!(f, "{int_pred}"),
            Pred::Num(num_pred) => write!(f, "{num_pred}"),
            Pred::Text(text_pred) => write!(f, "{text_pred}"),
            Pred::Quant(q, p) => match q {
                Quant::ForAll => write!(f, "forall({p})"),
                Quant::Exists => write!(f, "exists({p})"),
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CmpOp {
    Gt,
    Lt,
    Ge,
    Le,
    Eq,
    Ne,
}
impl CmpOp {
    /// The comparison that holds when this one fails.
    pub fn not(self) -> Self {
        match self {
            CmpOp::Gt => CmpOp::Le,
            CmpOp::Ge => CmpOp::Lt,
            CmpOp::Lt => CmpOp::Ge,
            CmpOp::Le => CmpOp::Gt,
            CmpOp::Eq => CmpOp::Ne,
            CmpOp::Ne => CmpOp::Eq,
        }
    }
    /// The comparison with the two operands swapped: `1 < x` is `x > 1`.
    pub fn flip(self) -> Self {
        match self {
            CmpOp::Gt => CmpOp::Lt,
            CmpOp::Ge => CmpOp::Le,
            CmpOp::Lt => CmpOp::Gt,
            CmpOp::Le => CmpOp::Ge,
            CmpOp::Eq | CmpOp::Ne => self,
        }
    }
}

impl Display for CmpOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            match self {
                CmpOp::Gt => ">",
                CmpOp::Lt => "<",
                CmpOp::Ge => ">=",
                CmpOp::Le => "<=",
                CmpOp::Eq => "==",
                CmpOp::Ne => "~=",
            }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NumSet<N: PartialOrd + Copy> {
    ranges: Vec<(Option<N>, Option<N>)>,
    singles: Vec<N>,
}

impl<N: PartialOrd + Copy + Hash> Hash for NumSet<N> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.ranges.hash(state);
        self.singles.hash(state);
    }
}

impl<N: PartialOrd + Copy> Default for NumSet<N> {
    fn default() -> Self {
        Self::empty_set()
    }
}

impl<N: PartialOrd + Copy> NumSet<N> {
    pub fn accepts(&self, other: &Self) -> bool {
        other.singles.iter().all(|s| self.contains(s))
            && other.ranges.iter().all(|(s, e)| {
                self.ranges
                    .iter()
                    .any(|(s2, e2)| Self::le_low(*s2, *s) && Self::ge_high(*e2, *e))
            })
    }

    pub const fn is_empty(&self) -> bool {
        self.ranges.is_empty() && self.singles.is_empty()
    }

    fn le_low(x: Option<N>, y: Option<N>) -> bool {
        match (x, y) {
            (Some(x), Some(y)) => x <= y,
            (None, _) => true,
            (Some(_), None) => false,
        }
    }

    fn ge_high(x: Option<N>, y: Option<N>) -> bool {
        match (x, y) {
            (Some(x), Some(y)) => x >= y,
            (None, _) => true,
            (Some(_), None) => false,
        }
    }

    fn lt_low(x: Option<N>, y: Option<N>) -> bool {
        match (x, y) {
            (Some(x), Some(y)) => x < y,
            (None, Some(_)) => true,
            _ => false,
        }
    }

    fn lt_high(x: Option<N>, y: Option<N>) -> bool {
        match (x, y) {
            (Some(x), Some(y)) => x < y,
            (Some(_), None) => true,
            _ => false,
        }
    }

    fn open_nonempty(a: Option<N>, b: Option<N>) -> bool {
        match (a, b) {
            (Some(a), Some(b)) => a < b,
            _ => true,
        }
    }

    fn max_low(a: Option<N>, b: Option<N>) -> Option<N> {
        match (a, b) {
            (None, y) | (y, None) => y,
            (Some(a), Some(b)) => Some(if a < b { b } else { a }),
        }
    }

    fn min_high(a: Option<N>, b: Option<N>) -> Option<N> {
        match (a, b) {
            (None, y) | (y, None) => y,
            (Some(a), Some(b)) => Some(if a <= b { a } else { b }),
        }
    }
}

impl<N: PartialOrd + Copy + Display> Display for NumSet<N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_empty() {
            return write!(f, "∅");
        }

        let low = |n: Option<N>| match n {
            Some(n) => n.to_string(),
            None => "-∞".to_owned(),
        };
        let high = |n: Option<N>| match n {
            Some(n) => n.to_string(),
            None => "+∞".to_owned(),
        };
        let has_single = |n: Option<N>| n.is_some_and(|n| self.singles.contains(&n));
        let mut parts = Vec::with_capacity(self.ranges.len() + 1);
        let mut used = vec![false; self.singles.len()];

        for &(a, b) in &self.ranges {
            let left = has_single(a);
            let right = has_single(b);
            let s = match (left, right) {
                (true, true) => format!("[{}, {}]", low(a), high(b)),
                (true, false) => format!("[{}, {})", low(a), high(b)),
                (false, true) => format!("({}, {}]", low(a), high(b)),
                (false, false) => format!("({}, {})", low(a), high(b)),
            };
            parts.push(s);
            if let Some(a) = a
                && left
                && let Some(i) = self.singles.iter().position(|&x| x == a)
            {
                used[i] = true;
            }
            if let Some(b) = b
                && right
                && let Some(i) = self.singles.iter().position(|&x| x == b)
            {
                used[i] = true;
            }
        }

        let rest: Vec<N> = self
            .singles
            .iter()
            .enumerate()
            .filter(|(i, _)| !used[*i])
            .map(|(_, &n)| n)
            .collect();
        if !rest.is_empty() {
            parts.push(format!(
                "{{{}}}",
                rest.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }

        write!(f, "{}", parts.join(" ∪ "))
    }
}

impl<N: PartialOrd + Copy> NumSet<N> {
    /// ∅
    pub fn empty_set() -> Self {
        Self {
            singles: vec![],
            ranges: vec![],
        }
    }

    pub fn top() -> Self {
        Self {
            ranges: vec![(None, None)],
            singles: vec![],
        }
    }

    /// `(N, N)`
    pub fn add_open(&mut self, r: (N, N)) {
        if r.0 < r.1 {
            self.ranges.push((Some(r.0), Some(r.1)));
            self.normalize();
        }
    }
    /// `[N, N)`
    pub fn add_half_open(&mut self, r: (N, N)) {
        if r.0 < r.1 {
            self.ranges.push((Some(r.0), Some(r.1)));
            self.singles.push(r.0);
            self.normalize();
        }
    }
    /// `[N, N]`
    pub fn add_closed(&mut self, r: (N, N)) {
        if r.0 <= r.1 {
            self.ranges.push((Some(r.0), Some(r.1)));
            self.singles.push(r.0);
            self.singles.push(r.1);
            self.normalize();
        }
    }
    ///`{N}`
    pub fn add_single(&mut self, n: N) {
        self.singles.push(n);
        self.normalize();
    }

    pub fn contains<O>(&self, n: &O) -> bool
    where
        N: PartialOrd<O>,
    {
        self.singles.iter().any(|s| s == n)
            || self
                .ranges
                .iter()
                .any(|(a, b)| a.as_ref().is_none_or(|a| a < n) && b.as_ref().is_none_or(|b| b > n))
    }

    pub fn remove_single(&mut self, n: N) {
        self.singles.retain(|&x| x != n);
        let mut out = Vec::with_capacity(self.ranges.len());
        for (a, b) in self.ranges.drain(..) {
            if Self::lt_low(a, Some(n)) && Self::lt_high(Some(n), b) {
                out.push((a, Some(n)));
                out.push((Some(n), b));
            } else {
                out.push((a, b));
            }
        }
        self.ranges = out;
    }

    pub fn remove_range(&mut self, (a, b): (N, N)) {
        self.cut((Some(a), Some(b)));
    }

    fn cut(&mut self, (a, b): (Option<N>, Option<N>)) {
        if !Self::open_nonempty(a, b) {
            return;
        }
        self.singles
            .retain(|n| !(a.is_none_or(|a| a < *n) && b.is_none_or(|b| *n < b)));
        let mut out = Vec::with_capacity(self.ranges.len());
        for (s, e) in self.ranges.drain(..) {
            let left = e.zip(a).is_some_and(|(e, a)| e <= a);
            let right = s.zip(b).is_some_and(|(s, b)| s >= b);
            if left || right {
                out.push((s, e));
            } else {
                if Self::lt_low(s, a) {
                    out.push((s, a));
                    self.singles.extend(a);
                }
                if Self::lt_high(b, e) {
                    out.push((b, e));
                    self.singles.extend(b);
                }
            }
        }
        self.ranges = out;
        self.normalize();
    }

    pub fn union(&self, other: &Self) -> Self {
        let mut out = self.clone();
        out.ranges.extend(other.ranges.iter().cloned());
        out.singles.extend(other.singles.iter().cloned());
        out.normalize();
        out
    }

    pub fn intersect(&self, other: &Self) -> Self {
        let mut out = Self::empty_set();
        for &(a1, b1) in &self.ranges {
            for &(a2, b2) in &other.ranges {
                let lo = Self::max_low(a1, a2);
                let hi = Self::min_high(b1, b2);
                if Self::open_nonempty(lo, hi) {
                    out.ranges.push((lo, hi));
                }
            }
        }

        for &n in &self.singles {
            if other.contains(&n) {
                out.singles.push(n);
            }
        }
        for &n in &other.singles {
            if self.contains(&n) {
                out.singles.push(n);
            }
        }
        out.normalize();
        out
    }

    pub fn difference(&self, other: &Self) -> Self {
        let mut out = self.clone();
        for &n in &other.singles {
            out.remove_single(n);
        }
        for &(a, b) in &other.ranges {
            out.cut((a, b));
        }
        out
    }

    pub fn map<M: PartialOrd + Copy>(self, f: impl Fn(N) -> M) -> NumSet<M> {
        let mut out = NumSet {
            ranges: self
                .ranges
                .iter()
                .map(|(a, b)| (a.map(&f), b.map(&f)))
                .collect(),
            singles: self.singles.iter().map(|n| f(*n)).collect(),
        };
        out.normalize();
        out
    }

    pub fn try_map<M: PartialOrd + Copy>(
        &self,
        f: impl Fn(N) -> Option<M> + Copy,
        decreasing: bool,
    ) -> Option<NumSet<M>> {
        let mut out = NumSet {
            ranges: vec![],
            singles: vec![],
        };
        let map_end = |v: Option<N>| match v {
            None => Some(None),
            Some(n) => f(n).map(Some),
        };
        for &(a, b) in &self.ranges {
            let (lo, hi) = if decreasing {
                (map_end(b)?, map_end(a)?)
            } else {
                (map_end(a)?, map_end(b)?)
            };
            out.ranges.push((lo, hi));
        }
        for &n in &self.singles {
            out.singles.push(f(n)?);
        }
        out.normalize();
        Some(out)
    }

    fn normalize(&mut self) {
        self.ranges
            .sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut merged: Vec<(Option<N>, Option<N>)> = Vec::with_capacity(self.ranges.len());
        for (s, e) in self.ranges.drain(..) {
            if let Some((_, pe)) = merged.last_mut() {
                let covered = pe.is_none() || Self::lt_low(s, *pe);
                if covered {
                    if pe.is_some() && Self::lt_high(*pe, e) {
                        *pe = e;
                    }
                    continue;
                }
            }
            merged.push((s, e));
        }
        self.ranges = merged;
        let mut seen = Vec::with_capacity(self.singles.len());
        for n in self.singles.drain(..) {
            let inside = self
                .ranges
                .iter()
                .any(|&(a, b)| Self::lt_low(a, Some(n)) && Self::lt_high(Some(n), b));
            if inside {
                continue;
            }
            if !seen.contains(&n) {
                seen.push(n);
            }
        }
        self.singles = seen;
    }
}

#[derive(Debug, Clone, PartialEq, Hash, Serialize, Deserialize)]
pub struct NumPred<N: PartialOrd + Copy> {
    include: Option<NumSet<N>>,
    exclude: Option<NumSet<N>>,
}

// We ensure
impl<N: PartialOrd + Copy> Eq for NumPred<N> {}

impl<N: PartialOrd + Copy> Default for NumPred<N> {
    fn default() -> Self {
        Self {
            include: None,
            exclude: None,
        }
    }
}

impl<N: PartialOrd + Copy> NumPred<N> {
    pub fn accepts(&self, other: &Self) -> bool {
        self.satisfying_set().accepts(&other.satisfying_set())
    }

    pub fn include_single(&mut self, n: N) {
        self.include
            .get_or_insert(NumSet::empty_set())
            .add_single(n);
    }
    /// `(a, b)`
    pub fn include_open(&mut self, a: N, b: N) {
        self.include
            .get_or_insert(NumSet::empty_set())
            .add_open((a, b));
    }
    /// `[a, b)`
    pub fn include_half_open(&mut self, a: N, b: N) {
        self.include
            .get_or_insert(NumSet::empty_set())
            .add_half_open((a, b));
    }
    /// `[a, b]`
    pub fn include_closed(&mut self, a: N, b: N) {
        self.include
            .get_or_insert(NumSet::empty_set())
            .add_closed((a, b));
    }

    pub fn exclude_single(&mut self, n: N) {
        self.exclude
            .get_or_insert(NumSet::empty_set())
            .add_single(n);
    }
    pub fn exclude_open(&mut self, a: N, b: N) {
        self.exclude
            .get_or_insert(NumSet::empty_set())
            .add_open((a, b));
    }
    pub fn exclude_half_open(&mut self, a: N, b: N) {
        self.exclude
            .get_or_insert(NumSet::empty_set())
            .add_half_open((a, b));
    }
    pub fn exclude_closed(&mut self, a: N, b: N) {
        self.exclude
            .get_or_insert(NumSet::empty_set())
            .add_closed((a, b));
    }

    pub fn contains<O>(&self, o: &O) -> bool
    where
        N: PartialOrd<O>,
    {
        let included = self.include.as_ref().is_none_or(|i| i.contains(o));
        included && !self.exclude.as_ref().is_some_and(|e| e.contains(o))
    }
    pub fn cmp(op: CmpOp, n: N) -> Self {
        let mut pred = Self::default();
        let set = match op {
            CmpOp::Ne => pred.exclude.get_or_insert_with(NumSet::empty_set),
            _ => pred.include.get_or_insert_with(NumSet::empty_set),
        };
        match op {
            CmpOp::Gt => set.ranges.push((Some(n), None)),
            CmpOp::Ge => {
                set.ranges.push((Some(n), None));
                set.singles.push(n);
            }
            CmpOp::Lt => set.ranges.push((None, Some(n))),
            CmpOp::Le => {
                set.ranges.push((None, Some(n)));
                set.singles.push(n);
            }
            CmpOp::Eq => set.singles.push(n),
            CmpOp::Ne => set.singles.push(n),
        }
        set.normalize();
        pred
    }

    /// `[a, b)`
    pub fn half_open(a: N, b: N) -> Self {
        let mut pred = Self::default();
        pred.include
            .get_or_insert_with(NumSet::empty_set)
            .add_half_open((a, b));
        pred
    }

    fn satisfying_set(&self) -> NumSet<N> {
        match (&self.include, &self.exclude) {
            (None, None) => NumSet::top(),
            (None, Some(e)) => NumSet::top().difference(e),
            (Some(i), None) => i.clone(),
            (Some(i), Some(e)) => i.difference(e),
        }
    }

    pub fn map<M: PartialOrd + Copy>(self, f: impl Fn(N) -> M) -> NumPred<M> {
        NumPred {
            include: self.include.map(|s| s.map(&f)),
            exclude: self.exclude.map(|s| s.map(&f)),
        }
    }

    pub fn try_map<M: PartialOrd + Copy>(
        &self,
        f: impl Fn(N) -> Option<M> + Copy,
        decreasing: bool,
    ) -> Option<NumPred<M>> {
        let convert = |s: Option<&NumSet<N>>| match s {
            None => Some(None),
            Some(s) => s.try_map(f, decreasing).map(Some),
        };
        Some(NumPred {
            include: convert(self.include.as_ref())?,
            exclude: convert(self.exclude.as_ref())?,
        })
    }

    /// 合取:`include` 取交,`exclude` 取并
    pub fn and(self, other: Self) -> Self {
        let include = match (self.include, other.include) {
            (None, i) | (i, None) => i,
            (Some(a), Some(b)) => Some(a.intersect(&b)),
        };
        let exclude = match (self.exclude, other.exclude) {
            (None, e) | (e, None) => e,
            (Some(a), Some(b)) => Some(a.union(&b)),
        };
        Self { include, exclude }
    }

    /// 析取:满足集并起来,再从 `include` 的并里挖出真正被排除的部分
    pub fn or(self, other: Self) -> Self {
        let set = self.satisfying_set().union(&other.satisfying_set());
        let include = match (self.include, other.include) {
            (None, _) | (_, None) => None,
            (Some(a), Some(b)) => Some(a.union(&b)),
        };
        let exclude = match &include {
            Some(i) => i.difference(&set),
            None => NumSet::top().difference(&set),
        };
        Self {
            include,
            exclude: if exclude.is_empty() {
                None
            } else {
                Some(exclude)
            },
        }
    }

    /// 取反:`∉E ↔ ∈E`、`∈I ↔ ∉I` 正好互换,一般情形是 `∉(I \ E)`
    pub fn not(self) -> Self {
        match (self.include, self.exclude) {
            (None, Some(e)) => Self {
                include: Some(e),
                exclude: None,
            },
            (Some(i), None) => Self {
                include: None,
                exclude: Some(i),
            },
            (Some(i), Some(e)) => Self {
                include: None,
                exclude: Some(i.difference(&e)),
            },
            (None, None) => Self {
                include: Some(NumSet::empty_set()),
                exclude: None,
            },
        }
    }
}
impl<N: PartialOrd + Copy + Display> Display for NumPred<N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.include, &self.exclude) {
            (None, None) => write!(f, "⊨"),
            (None, Some(e)) => write!(f, "∉{}", e),
            (Some(i), None) => write!(f, "∈{}", i),
            (Some(i), Some(e)) => write!(f, "∈{} ∧ ∉{}", i, e),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TextPred {
    Has(Box<str>),
    Starts(Box<str>),
    Ends(Box<str>),
    Len(NumPred<DukaInt>),
    Regex(Box<str>),
    And(Box<[TextPred]>),
    Or(Box<[TextPred]>),
    Not(Box<TextPred>),
}

impl Display for TextPred {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TextPred::And(ps) => write!(
                f,
                "all({})",
                ps.iter()
                    .map(|i| i.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            TextPred::Or(ps) => write!(
                f,
                "any({})",
                ps.iter()
                    .map(|i| i.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            TextPred::Not(ps) => write!(f, "not({ps})"),
            TextPred::Has(s) => write!(f, "{}(\"{s}\")", cpar::PAT_HAS),
            TextPred::Starts(s) => write!(f, "{}(\"{s}\")", cpar::PAT_STARTS),
            TextPred::Ends(s) => write!(f, "{}(\"{s}\")", cpar::PAT_ENDS),
            TextPred::Len(np) => write!(f, "{}({np})", cpar::PAT_LEN_ID),
            TextPred::Regex(reg) => write!(f, "{}(\"{reg}\")", cpar::PAT_REGEX),
        }
    }
}

impl CmpOp {
    pub fn check(self, left: DukaFloat, right: DukaFloat) -> bool {
        match self {
            CmpOp::Gt => left > right,
            CmpOp::Lt => left < right,
            CmpOp::Ge => left >= right,
            CmpOp::Le => left <= right,
            CmpOp::Eq => left == right,
            CmpOp::Ne => left != right,
        }
    }
}

impl TextPred {
    pub fn check(&self, text: &[u8]) -> bool {
        let s = std::str::from_utf8(text).unwrap_or_default();
        match self {
            TextPred::Has(part) => s.contains(&**part),
            TextPred::Starts(part) => s.starts_with(&**part),
            TextPred::Ends(part) => s.ends_with(&**part),
            TextPred::Len(pred) => pred.contains(&(s.chars().count() as DukaInt)),
            TextPred::Regex(source) => match crate::regex::compile(source) {
                Ok(compiled) => crate::regex::match_str(&compiled, s)
                    .is_some_and(|m| m.start == 0 && m.end == s.len()),
                Err(_) => false,
            },
            TextPred::And(items) => items.iter().all(|i| i.check(text)),
            TextPred::Or(items) => items.iter().any(|i| i.check(text)),
            TextPred::Not(inner) => !inner.check(text),
        }
    }

    pub fn accepts(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::And(xs), _) => xs.iter().any(|x| x.accepts(other)),
            (_, Self::And(xs)) => xs.iter().any(|y| self.accepts(y)),
            (Self::Or(xs), Self::Or(ys)) => ys.iter().all(|y| xs.iter().any(|x| x.accepts(y))),
            (Self::Or(xs), _) => xs.iter().any(|x| x.accepts(other)),
            (_, Self::Or(xs)) => xs.iter().all(|y| self.accepts(y)),
            (Self::Not(x), Self::Not(y)) => y.accepts(x),
            (Self::Not(x), Self::Len(np)) => match &**x {
                Self::Len(mp) => mp
                    .satisfying_set()
                    .intersect(&np.satisfying_set())
                    .is_empty(),
                _ => false,
            },
            (Self::Len(np), Self::Not(y)) => match &**y {
                Self::Len(mp) => np
                    .satisfying_set()
                    .accepts(&mp.clone().not().satisfying_set()),
                _ => false,
            },
            (Self::Has(a), Self::Has(b) | Self::Starts(b) | Self::Ends(b)) => b.contains(&**a),
            (Self::Starts(a), Self::Starts(b)) => b.starts_with(&**a),
            (Self::Ends(a), Self::Ends(b)) => b.ends_with(&**a),
            (Self::Has(a) | Self::Starts(a) | Self::Ends(a), Self::Len(_)) => a.is_empty(),
            (Self::Len(np), Self::Has(p) | Self::Starts(p) | Self::Ends(p)) => {
                np.accepts(&NumPred::cmp(CmpOp::Ge, p.chars().count() as DukaInt))
            }
            (Self::Regex(a), Self::Regex(b)) => a == b,
            _ => false,
        }
    }
}

impl Pattern {
    /// The same pattern with `value` taken out of its predicate. Numeric
    /// predicates can exclude a literal; other shapes are left as they are.
    pub fn excluding(&self, value: &ConstValue) -> Option<Self> {
        let mut pred = self.pred.clone();
        let excluded = match (&mut pred, value) {
            (Pred::Int(p), ConstValue::Int(i)) => {
                p.exclude_single(*i);
                true
            }
            (Pred::Int(p), ConstValue::Float(f)) => {
                p.exclude_single(*f as DukaInt);
                true
            }
            (Pred::Num(p), ConstValue::Float(f)) => {
                p.exclude_single((*f).into());
                true
            }
            (Pred::Num(p), ConstValue::Int(i)) => {
                p.exclude_single((*i as DukaFloat).into());
                true
            }
            _ => false,
        };
        excluded.then(|| Self {
            base: self.base.clone(),
            pred,
        })
    }

    pub fn check(&self, value: &ConstValue) -> bool {
        self.pred.holds(value)
    }
}

impl Units {
    /// The label `m/s^2` writes. Symbols keep their spelling; only the
    /// exponents are ordered, so two spellings of one dimension compare equal.
    pub fn parse(source: &str) -> Result<Self, String> {
        struct Parser<'a> {
            chars: MultiPeekable<Chars<'a>>,
        }
        impl<'a> Parser<'a> {
            fn new(source: &'a str) -> Self {
                Self {
                    chars: source.chars().multi_peekable(),
                }
            }

            #[inline]
            fn parse(mut self) -> Result<Units, String> {
                let items = self.expr()?;
                if self.next().is_some() {
                    return Err("Invalid input at the tail of unit".to_owned());
                }
                Ok(Units::normalized(items))
            }
            fn normalized(
                base: &mut Vec<(Box<str>, i32)>,
                other: Vec<(Box<str>, i32)>,
                factor: i32,
            ) {
                for (key, pow) in other {
                    if let Some(idx) = base.iter().position(|i| i.0 == key) {
                        base[idx].1 += pow * factor
                    } else {
                        base.push((key, pow * factor))
                    }
                }
            }

            fn peek(&mut self) -> Option<char> {
                while let Some(ch) = self.chars.peek_nth(0) {
                    if ch.is_ascii_whitespace() {
                        self.chars.next();
                        continue;
                    }
                    return Some(*ch);
                }
                None
            }
            fn next(&mut self) -> Option<char> {
                for ch in self.chars.by_ref() {
                    if ch.is_ascii_whitespace() {
                        continue;
                    }
                    return Some(ch);
                }
                None
            }

            fn expr(&mut self) -> Result<Vec<(Box<str>, i32)>, String> {
                let Some(mut base) = self.item()? else {
                    return Ok(vec![]);
                };

                while let Some(op) = self.peek() {
                    let factor = match op {
                        '/' => -1,
                        '*' | '·' => 1,
                        _ => return Ok(base),
                    };
                    self.next();
                    let Some(next) = self.item()? else {
                        return Err(format!("Expected operands after operator {op}"));
                    };

                    Self::normalized(&mut base, next, factor);
                }

                Ok(base)
            }
            fn item(&mut self) -> Result<Option<Vec<(Box<str>, i32)>>, String> {
                let Some(ch) = self.peek() else {
                    return Ok(None);
                };
                let results = match ch {
                    // `1` is the identity of the group: `m/1` is `m`, and `1`
                    // alone is nothing
                    '1' => {
                        self.next();
                        vec![]
                    }
                    '(' => {
                        self.next();

                        let inner = self.expr()?;

                        let Some(')') = self.next() else {
                            return Err("Unfinished \"(\" in unit".to_owned());
                        };

                        inner
                    }
                    ch if ch.is_alphabetic() => {
                        let mut res = String::new();
                        res.push(ch);
                        self.next();

                        while let Some(ch) = self.peek()
                            && ch.is_alphanumeric()
                        {
                            res.push(ch);
                            self.next();
                        }

                        vec![(res.into_boxed_str(), 1)]
                    }
                    who => return Err(format!("Invalid character in unit: {who}")),
                };

                let power = if let Some('^') = self.peek() {
                    self.next();

                    if let Some(head) = self.next()
                        && (head.is_ascii_digit() || head == '-')
                    {
                        let mut buffer = String::new();
                        buffer.push(head);

                        while let Some(ch) = self.peek()
                            && ch.is_ascii_digit()
                        {
                            buffer.push(ch);
                            self.next();
                        }

                        if buffer == "-" {
                            return Err("Invalid integer with only \"-\"".to_owned());
                        }

                        match buffer.parse::<i32>() {
                            Ok(i) => i,
                            Err(e) => {
                                return Err(format!("Invalid integer \"{buffer}\": {e}"));
                            }
                        }
                    } else {
                        return Err("Expected integer after \"^\"".to_owned());
                    }
                } else {
                    1
                };

                Ok(Some(
                    results.into_iter().map(|i| (i.0, i.1 * power)).collect(),
                ))
            }
        }

        Parser::new(source).parse()
    }

    pub fn normalized(mut items: Vec<(Box<str>, i32)>) -> Self {
        items.sort_by(|a, b| a.0.cmp(&b.0));
        let mut out: Vec<(Box<str>, i32)> = Vec::with_capacity(items.len());
        for (name, exp) in items {
            match out.last_mut() {
                Some(last) if last.0 == name => last.1 += exp,
                _ => out.push((name, exp)),
            }
        }
        out.retain(|(_, exp)| *exp != 0);
        Units(out.into_boxed_slice())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn mul(&self, other: &Self) -> Self {
        let mut items: Vec<(Box<str>, i32)> = self.0.to_vec();
        items.extend(other.0.iter().cloned());
        Self::normalized(items)
    }

    pub fn div(&self, other: &Self) -> Self {
        let mut items: Vec<(Box<str>, i32)> = self.0.to_vec();
        items.extend(other.0.iter().map(|(name, exp)| (name.clone(), -exp)));
        Self::normalized(items)
    }

    pub fn pow(&self, n: i32) -> Self {
        Self::normalized(
            self.0
                .iter()
                .map(|(name, exp)| (name.clone(), exp * n))
                .collect(),
        )
    }
}

impl Display for Label {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Label::Unit(units) => write!(f, "<{units}>"),
            Label::Nominal(name) => write!(f, "::{name}::"),
        }
    }
}

impl Display for Units {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_empty() {
            return write!(f, "1");
        }
        let mut num: Vec<String> = Vec::new();
        let mut den: Vec<String> = Vec::new();
        for (name, exp) in self.0.iter() {
            let exp = *exp;
            let side = if exp > 0 { &mut num } else { &mut den };
            let exp = exp.abs();
            side.push(if exp == 1 {
                name.to_string()
            } else {
                format!("{name}^{exp}")
            });
        }
        if num.is_empty() {
            num.push("1".to_owned());
        }
        write!(f, "{}", num.join("·"))?;
        if !den.is_empty() {
            write!(f, "/{}", den.join("·"))?;
        }
        Ok(())
    }
}

pub const REC_PARAM_PREFIX: &str = ctype::REC_PARAM_PREFIX;
#[inline]
pub fn rec_marker(name: &str) -> Box<str> {
    format!("{REC_PARAM_PREFIX}{name}").into_boxed_str()
}
/// The marker a `Self` written inside a table type becomes.
pub const SELF_MARKER: &str = ctype::SELF_MARKER;
#[inline]
pub fn self_marker() -> Box<str> {
    SELF_MARKER.into()
}
#[inline]
/// Replaces every `$Self` a table body holds with the recursive type itself.
pub fn substitute_self(ty: &Type, self_ty: &Type) -> Type {
    map_type(ty, &mut |node| match node {
        Type::Param(name) if &**name == SELF_MARKER => Some(self_ty.clone()),
        Type::Rec(_) => Some(node.clone()),
        _ => None,
    })
}
/// The name a reader should see: the marker is an implementation detail of the
/// recursion, never part of the type as written.
#[inline]
pub fn rec_name(marker: &str) -> &str {
    if marker == SELF_MARKER {
        return "Self";
    }
    marker.strip_prefix(REC_PARAM_PREFIX).unwrap_or(marker)
}

/// A type-level expression
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeExpr(pub TypeExprKind, pub Span);

pub type TypeName = Spanned<Box<str>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TypePath {
    Base(TypeName),
    Expr(Box<TypeExpr>),
    Chain(Box<TypePath>, TypePathSuffix),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TypePathSuffix {
    NilCheck,
    Dot(TypeName),
    Index(Box<TypeExpr>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TypeExprKind {
    Rec(Box<TypeExpr>),
    SelfRef,
    Nilable(Box<TypeExpr>),
    NonNil(Box<TypeExpr>),
    Ref(Box<str>),
    Type(Box<Type>), // type
    Access(TypePath),
    ConstType(ConstValue), // Literal type
    Call(Box<TypeExpr>, Box<[TypeExpr]>),
    Union(Box<[TypeExpr]>),
    Array(Option<Box<TypeExpr>>),
    Table(Option<Box<TypeExpr>>, Option<Box<TypeExpr>>),
    Tuple(Box<[TypeExpr]>, Option<Box<TypeExpr>>),
    Record(Box<[(Box<str>, TypeExpr)]>),
    Splice(Box<TypeExpr>),
    Unary(Box<TypeExpr>, UnOp),
    Binary(Box<TypeExpr>, Box<TypeExpr>, BinOp),
    VarArg,
}

impl Display for TypePath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TypePath::Expr(e) => write!(f, "({e})"),
            TypePath::Base((name, _)) => write!(f, "{name}"),
            TypePath::Chain(base, suffix) => match suffix {
                TypePathSuffix::NilCheck => write!(f, "{base}?"),
                TypePathSuffix::Dot((name, _)) => write!(f, "{base}.{name}"),
                TypePathSuffix::Index(e) => write!(f, "{base}[{e}]"),
            },
        }
    }
}

impl Display for TypeExpr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            TypeExprKind::Union(tys) => write!(
                f,
                "{}",
                tys.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(" | ")
            ),
            TypeExprKind::Table(None, None) => write!(f, "table"),
            TypeExprKind::Table(None, Some(v)) => write!(f, "table<any, {v}>"),
            TypeExprKind::Table(Some(k), None) => write!(f, "table<{k}, any>"),
            TypeExprKind::Table(Some(k), Some(v)) => write!(f, "table<{k}, {v}>"),
            TypeExprKind::Array(None) => write!(f, "array"),
            TypeExprKind::Array(Some(ty)) => write!(f, "array<{ty}>"),
            TypeExprKind::SelfRef => write!(f, "Self"),
            TypeExprKind::Rec(inner) => write!(f, "(recursive) {inner}"),
            TypeExprKind::Nilable(who) => write!(f, "{who}?"),
            TypeExprKind::NonNil(who) => write!(f, "{who}!"),
            TypeExprKind::Ref(name) => write!(f, "{name}"),
            TypeExprKind::Type(ty) => write!(f, "{ty}"),
            TypeExprKind::Access(path) => write!(f, "{path}"),
            TypeExprKind::ConstType(v) => write!(f, "{v}"),
            TypeExprKind::Call(callee, args) => write!(
                f,
                "{}({})",
                callee,
                args.iter()
                    .map(|a| a.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            TypeExprKind::Tuple(items, rest) => {
                let mut parts: Vec<String> = items.iter().map(|i| i.to_string()).collect();
                if let Some(rest) = rest {
                    parts.push(rest.to_string());
                }
                write!(f, "[{}]", parts.join(", "))
            }
            TypeExprKind::Record(fields) => write!(
                f,
                "{{{}}}",
                fields
                    .iter()
                    .map(|(n, v)| format!("{n} = {v}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            TypeExprKind::Splice(inner) => write!(f, "...{inner}"),
            TypeExprKind::Unary(inner, op) => write!(f, "{op}{inner}"),
            TypeExprKind::Binary(l, r, op) => write!(f, "{l} {op} {r}"),
            TypeExprKind::VarArg => write!(f, "..."),
        }
    }
}

/// A `where` clause stored on a function type, in a form builtins can read and
/// rewrite. `Concept` holds a type-level expression as its data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FnWhere {
    Bound(Box<str>, TypeExpr),
    Bind(TypeDestructuring, TypeExpr),
    Concept(TypeExpr),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TypeDestructuring {
    Name(TypeName),
    Table(Box<[(TypeName, TypeDestructTerm)]>),
    Array(Box<[TypeDestructTerm]>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TypeDestructTerm {
    Bind(TypeName),
    Ignored,
    Rest(Option<TypeName>),
    Term(TypeDestructuring),
}

impl Display for TypeDestructTerm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TypeDestructTerm::Bind((n, _)) => write!(f, "{n}"),
            TypeDestructTerm::Ignored => write!(f, "_"),
            TypeDestructTerm::Rest(Some((n, _))) => write!(f, "...{n}"),
            TypeDestructTerm::Rest(None) => write!(f, "..."),
            TypeDestructTerm::Term(d) => write!(f, "{d}"),
        }
    }
}

impl Display for TypeDestructuring {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TypeDestructuring::Name((n, _)) => write!(f, "{n}"),
            TypeDestructuring::Table(terms) => write!(
                f,
                "{{ {} }}",
                terms
                    .iter()
                    .map(|((n, _), t)| format!("{n} = {t}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            TypeDestructuring::Array(terms) => write!(
                f,
                "[{}]",
                terms
                    .iter()
                    .map(|t| t.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

impl Display for FnWhere {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FnWhere::Bound(name, ty) => write!(f, "{name}: {ty}"),
            FnWhere::Bind(names, ty) => write!(f, "type {names} = {ty}"),
            FnWhere::Concept(e) => write!(f, "{e}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FnTypeParam {
    pub name: TypeName,
    pub bound: Option<TypeExpr>,
    pub default: Option<TypeExpr>,
    pub pack: bool,
    pub literal: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FnReturn {
    pub tys: Box<[TypeExpr]>,
    pub var_arg: bool,
    pub var_arg_bind: Option<Box<str>>,
    pub ensure: Option<TypeExpr>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FnDecl {
    pub params: Box<[FnTypeParam]>,
    pub wheres: Box<[FnWhere]>,
    pub ensure: Option<TypeExpr>,
    pub returns: Option<FnReturn>,
}

/// A type parameter a signature declares, the `T` of `as.<T>(v: any): T`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct TypeVar {
    pub name: Box<str>,
    /// `T: bound`, what the variable has to accept once it is filled in
    pub bound: Option<Box<Type>>,
    /// `T = default`, used when nothing else determines the variable
    pub default: Option<Box<Type>>,
    /// `literal T`: the variable wants what the argument *is*, not the type the
    /// argument widens to
    pub literal: bool,
    /// `...Ts`: the variable takes the rest of the type arguments as a list
    pub pack: bool,
}

impl Display for TypeVar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.pack {
            write!(f, "...")?;
        }
        if self.literal {
            write!(f, "const ")?;
        }
        write!(f, "{}", self.name)?;
        if let Some(b) = &self.bound {
            write!(f, ": {b}")?;
        }
        if let Some(d) = &self.default {
            write!(f, "= {d}")?;
        }
        Ok(())
    }
}

/// A wider member that really does stand for the narrower one: a scalar base
/// stands for its literals, and anything stands for `never`. Tables, objects
/// and type parameters are left alone: `accepts` says a value *fits*, not that
/// the two describe the same thing, and a metatable or a class id is part of
/// what the narrower one says.
fn folds_into(wider: &Type, narrower: &Type) -> bool {
    if matches!(narrower, Type::Brand(_) | Type::Pattern(_)) {
        return false;
    }
    matches!(
        wider,
        Type::Any
            | Type::Unknown
            | Type::Never
            | Type::Int
            | Type::Float
            | Type::String
            | Type::Bool
            | Type::Nil
    ) || matches!(narrower, Type::Literal(_))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FunctionType {
    pub params: Box<[Type]>,
    /// leading params that must be supplied; the rest have defaults. None means all required.
    #[serde(default)]
    pub required_params: Option<usize>,
    pub var_arg: bool,
    /// The name a rest parameter collects its types into, `...: Ts`
    pub var_arg_bind: Option<Box<str>>,
    pub returns: Box<[Type]>,
    /// The type the returned values go on with after `returns`, `Some(t)` for
    /// zero or more `t`; `None` means the list is exactly as long as it says.
    pub return_var_arg: Option<Box<Type>>,
    /// The name the open tail collects into, `fn() -> ...Rs`; the tail is what
    /// sits past the declared slots, so `-> (bool, ...Rs)` names after `bool`
    pub return_var_arg_bind: Option<Box<str>>,
    /// The type parameters this signature declares, empty for a plain one
    pub type_vars: Box<[TypeVar]>,
    /// The declaration behind this signature, held by value: type parameters,
    /// where clauses, postcondition and returns as written. Self-contained, so
    /// a builtin can read and rewrite it without an external table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decl: Option<Box<FnDecl>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effects: Option<EffectSet>,
}

impl std::hash::Hash for FunctionType {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.params.hash(state);
        self.required_params.hash(state);
        self.var_arg.hash(state);
        self.var_arg_bind.hash(state);
        self.returns.hash(state);
        self.return_var_arg.hash(state);
        self.return_var_arg_bind.hash(state);
        self.type_vars.hash(state);
        self.effects.hash(state);
    }
}

impl FunctionType {
    /// This signature with its bound variables written as names.
    ///
    /// `Var` is the stored, closed form; the solver and the rest of the checker
    /// pair parameters against arguments by name, so they read this view.
    pub fn param_view(&self) -> FunctionType {
        let to_param = |t: &Type| {
            map_type(t, &mut |leaf| match leaf {
                Type::Var(i) => self.type_vars.get(*i).map(|v| Type::Param(v.name.clone())),
                _ => None,
            })
        };
        FunctionType {
            params: self.params.iter().map(to_param).collect(),
            required_params: self.required_params,
            returns: self.returns.iter().map(to_param).collect(),
            return_var_arg: self
                .return_var_arg
                .as_deref()
                .map(|t| Box::new(to_param(t))),
            type_vars: self
                .type_vars
                .iter()
                .map(|v| TypeVar {
                    name: v.name.clone(),
                    bound: v.bound.as_deref().map(|b| Box::new(to_param(b))),
                    default: v.default.as_deref().map(|d| Box::new(to_param(d))),
                    literal: v.literal,
                    pack: v.pack,
                })
                .collect(),
            ..self.clone()
        }
    }

    pub fn accepts(&self, other: &FunctionType) -> bool {
        // the pre-strict direction on parameters: the wanted signature's
        // parameter types take the given one's, which reads the pair the wrong
        // way round but is what `strict: false` asks for
        self.params
            .iter()
            .zip(other.params.iter())
            .all(|(a, b)| a.accepts(b))
            && self.returns_match(other)
            && self.effects_match(other)
    }

    /// The direction a call runs in: a signature can stand where another is
    /// wanted when it takes every argument the wanted one could be given, so
    /// the *given* signature's parameters have to accept the *wanted* one's.
    /// Returns keep their ordinary direction -- what comes back flows out.
    pub fn accepts_strict(&self, other: &FunctionType) -> bool {
        other
            .params
            .iter()
            .zip(self.params.iter())
            .all(|(given, wanted)| given.accepts(wanted))
            && self.returns_match(other)
            && self.effects_match(other)
    }

    pub fn effects_match(&self, other: &FunctionType) -> bool {
        match (&self.effects, &other.effects) {
            (None, _) | (_, None) => true,
            (Some(target), Some(value)) => target.accepts(value),
        }
    }

    /// Parameters use a loose arity (zip); returns are validated item-by-item.
    /// - declaring fn is var-arg returns => accepts
    /// - actual fn has no return annotation => accepts (unknown / no void)
    /// - missing actual returns are filled with `nil`
    /// - an actual var-arg return covers the remainder with `any`
    fn returns_match(&self, other: &FunctionType) -> bool {
        if self.return_var_arg.is_some() {
            return true;
        }
        if other.returns.is_empty() && other.return_var_arg.is_none() {
            return true;
        }
        for (idx, declared) in self.returns.iter().enumerate() {
            let actual = match other.returns.get(idx) {
                Some(t) => t.clone(),
                // a tail may stop before this slot, so the value is absent then
                None => match &other.return_var_arg {
                    Some(t) => (**t).clone() | Type::Nil,
                    None => Type::Nil,
                },
            };
            if !declared.accepts(&actual) {
                return false;
            }
        }
        true
    }
}

impl Display for FunctionType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ft = self.param_view();
        let generics = ft
            .type_vars
            .iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>();
        let mut params: Vec<String> = ft.params.iter().map(|i| i.to_string()).collect();
        if ft.var_arg {
            params.push(match &ft.var_arg_bind {
                Some(name) => format!("...: {name}"),
                None => "...".to_owned(),
            });
        }
        let mut returns: Vec<String> = ft.returns.iter().map(|i| i.to_string()).collect();
        if let Some(tail) = &ft.return_var_arg {
            returns.push(match &ft.return_var_arg_bind {
                Some(name) => format!("...{name}"),
                None if **tail == Type::Any => "...".to_owned(),
                None => format!("...{tail}"),
            });
        }
        write!(
            f,
            "{}{}({}){}{}{}",
            ctype::FUN,
            if generics.is_empty() {
                "".to_owned()
            } else {
                format!("<{}>", generics.join(", "))
            },
            params.join(", "),
            if returns.is_empty() { "" } else { " -> " },
            if returns.len() == 1 {
                returns.pop().unwrap() // Ensured
            } else if !returns.is_empty() {
                format!("({})", returns.join(", "))
            } else {
                "".to_owned()
            },
            if let Some(e) = self.effects {
                format!(" {e}")
            } else {
                "".to_owned()
            }
        )
    }
}

/// A record is a table with literal keys, and it nests. The flat one-tab-per
/// field rendering turned `{ a: { b: int } }` into a staircase, so the indent
/// follows the depth.
fn render_table<L: Display + PartialEq>(
    items: &[(ConstValue, Box<Ty<L>>)],
    depth: usize,
) -> String {
    let pad = "    ".repeat(depth + 1);
    let close = "    ".repeat(depth);
    let body = items
        .iter()
        .map(|(key, value)| {
            let key = match key {
                ConstValue::String(s) => String::from_utf8_lossy(s).into_owned(),
                other => other.to_string(),
            };
            format!("{pad}{key}: {}", render_at(value, depth + 1))
        })
        .collect::<Vec<_>>()
        .join(",\n");
    format!("{{\n{body}\n{close}}}")
}

fn render_at<L: Display + PartialEq>(ty: &Ty<L>, depth: usize) -> String {
    match ty {
        Ty::TypeTable(items, _) => render_table(items, depth),
        other => other.to_string(),
    }
}

/// The rendered type, plus its metatable when it carries one. A type with no
/// metatable renders exactly as it did before the slot existed.
fn with_mt<L: Display + PartialEq>(rendered: String, mt: &Option<Box<Ty<L>>>) -> String {
    match mt {
        Some(m) => format!("{rendered} + metatable {m}"),
        None => rendered,
    }
}

impl Display for NoExt {
    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {}
    }
}

fn render_type_kind<L: Display + PartialEq>(kind: &TypeKind<L>) -> String {
    match kind {
        TypeKind::Nil => ctype::NIL.to_owned(),
        TypeKind::Bool => ctype::BOO.to_owned(),
        TypeKind::Int => ctype::INT.to_owned(),
        TypeKind::Float => ctype::FLO.to_owned(),
        TypeKind::String => ctype::STR.to_owned(),
        TypeKind::Array(inner) => match inner {
            Some(inner) => format!("{}<{}>", ctype::ARR, inner),
            None => ctype::ARR.to_owned(),
        },
        TypeKind::Table(k, v, _) => format!(
            "{}<{}, {}>",
            ctype::TAB,
            k.as_deref().unwrap_or(&Ty::Any),
            v.as_deref().unwrap_or(&Ty::Any)
        ),
        TypeKind::Object { name, args, .. } => {
            if args.is_empty() {
                name.to_string()
            } else {
                format!(
                    "object {}<{}>",
                    name,
                    args.iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
        }
        TypeKind::Enum {
            name,
            args,
            variant,
            ..
        } => {
            let base = if args.is_empty() {
                name.to_string()
            } else {
                format!(
                    "enum {}<{}>",
                    name,
                    args.iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            match variant {
                Some(v) => format!("{base}.{v}"),
                None => base,
            }
        }
        TypeKind::Function(ft) => ft
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| ctype::FUN.to_owned()),
        TypeKind::Coroutine => ctype::COR.to_owned(),
        TypeKind::UserData { name, .. } => {
            if name.is_empty() {
                ctype::USERDATA.to_owned()
            } else {
                format!("{} {name}", ctype::USERDATA)
            }
        }
        TypeKind::Param(name) => rec_name(name).to_string(),
        TypeKind::Var(index) => format!("?{index}"),
        TypeKind::Literal(value) => value.to_string(),
        TypeKind::Tuple(items, rest) => {
            let mut parts = items.iter().map(ToString::to_string).collect::<Vec<_>>();
            if let Some(rest) = rest {
                parts.push(format!("...{rest}"));
            }
            format!("[{}]", parts.join(", "))
        }
        TypeKind::Record(fields, _) => render_table(fields, 0),
        TypeKind::Recursive(inner) => format!("(recursive) {inner}"),
        TypeKind::Union(items) => items
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" | "),
        TypeKind::Any => ctype::ANY.to_owned(),
        TypeKind::Unknown => ctype::UNK.to_owned(),
        TypeKind::Never => ctype::NEV.to_owned(),
        TypeKind::Ext(ext) => ext.to_string(),
    }
}

impl<L: Display + PartialEq> Display for Ty<L> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            match self {
                Ty::TypeTable(t, mt) => with_mt(render_table(t, 0), mt),
                Ty::Rec(inner) if matches!(**inner, Ty::TypeTable(..)) => format!("{inner}"),
                Ty::Rec(inner) => format!("(recursive) {inner}"),
                Ty::TypeTuple(t, rest) => {
                    let head = t
                        .iter()
                        .map(|o| o.to_string())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let suffix = if rest.is_some() && !t.is_empty() {
                        ", "
                    } else {
                        ""
                    };
                    let tail = match rest {
                        None => String::new(),
                        Some(t) if **t == Ty::Any => "...".to_owned(),
                        Some(t) => format!("...{t}"),
                    };
                    format!("[{head}{suffix}{tail}]")
                }
                Ty::Array(inner) =>
                    if let Some(inner) = inner {
                        format!("{}<{}>", ctype::ARR, inner)
                    } else {
                        ctype::ARR.to_owned()
                    },
                Ty::Nil => ctype::NIL.to_owned(),
                Ty::Bool => ctype::BOO.to_owned(),
                Ty::Int => ctype::INT.to_owned(),
                Ty::Float => ctype::FLO.to_owned(),
                Ty::String => ctype::STR.to_owned(),
                Ty::Table(k, v, mt) => with_mt(
                    if k.is_some() || v.is_some() {
                        format!(
                            "{}<{}, {}>",
                            ctype::TAB,
                            k.as_deref().unwrap_or(&Ty::Any),
                            v.as_deref().unwrap_or(&Ty::Any)
                        )
                    } else {
                        ctype::TAB.to_owned()
                    },
                    mt,
                ),
                Ty::Object { name, args, mt, .. } => with_mt(
                    if args.is_empty() {
                        name.to_string()
                    } else {
                        format!(
                            "object {}<{}>",
                            name,
                            args.iter()
                                .map(|a| a.to_string())
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    },
                    mt,
                ),
                Ty::Enum {
                    name,
                    args,
                    variant,
                    ..
                } => {
                    let base = if args.is_empty() {
                        name.to_string()
                    } else {
                        format!(
                            "enum {}<{}>",
                            name,
                            args.iter()
                                .map(|a| a.to_string())
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    };
                    match variant {
                        Some(v) => format!("{base}.{v}"),
                        None => base,
                    }
                }
                Ty::Param(name) => rec_name(name).to_string(),
                Ty::Var(index) => format!("?{index}"),
                Ty::Literal(v) => match v {
                    ConstValue::String(s) => {
                        let c = str::from_utf8(s).unwrap_or("?");
                        format!("\"{c}\"")
                    }
                    other => other.to_string(),
                },
                Ty::Function(ft) =>
                    if let Some(ft) = ft {
                        ft.to_string()
                    } else {
                        ctype::FUN.to_owned()
                    },
                Ty::Any => ctype::ANY.to_owned(),
                Ty::Unknown => ctype::UNK.to_owned(),
                Ty::Coroutine => ctype::COR.to_owned(),
                Ty::UserData { name, .. } => {
                    if name.is_empty() {
                        ctype::USERDATA.to_owned()
                    } else {
                        format!("{} {name}", ctype::USERDATA)
                    }
                }
                Ty::Union(items) => {
                    let render = |i: &Ty<L>| {
                        if matches!(i, Ty::Function(..) | Ty::Union(..) | Ty::Brand(..)) {
                            format!("({i})")
                        } else {
                            i.to_string()
                        }
                    };
                    // `T | nil` is what a default-nilable annotation means, and
                    // the language already spells that `T?`, so show that
                    let rest: Vec<&Ty<L>> =
                        items.iter().filter(|i| !matches!(i, Ty::Nil)).collect();
                    if rest.len() == 1 && rest.len() < items.len() {
                        format!("{}?", render(rest[0]))
                    } else {
                        items.iter().map(render).collect::<Vec<_>>().join(" | ")
                    }
                }
                Ty::Never => ctype::NEV.to_owned(),
                Ty::Brand(b) => format!("{} {}", b.base, b.label),
                Ty::Pattern(p) => format!("{} {}", p.base, p.pred),
                Ty::Modified(modified) => {
                    let mut rendered = render_type_kind(&modified.kind);
                    for mark in &modified.modifiers.marks {
                        rendered = match mark {
                            TypeMark::Brand(label) => format!("{rendered} {label}"),
                            TypeMark::Pattern(pred) => format!("{rendered} & {pred}"),
                        };
                    }
                    if let Some(readonly) = modified.modifiers.readonly {
                        rendered = match readonly {
                            ReadonlyKind::Shallow => format!("readonly(shallow) {rendered}"),
                            ReadonlyKind::Deep => format!("readonly {rendered}"),
                        };
                    }
                    rendered
                }
                Ty::Ext(ext) => format!("{ext}"),
            }
        )
    }
}

/// Check a quantified predicate against a container written as a literal. A
/// non-literal container carries no element values to inspect, so it is
/// trusted the way a scalar pattern trusts a non-literal value.
fn quant_holds(q: Quant, inner: &Pred, actual: &Type) -> bool {
    let Type::TypeTuple(items, _) = actual else {
        return true;
    };
    let mut unknown = false;
    let mut any_satisfies = false;
    for item in items {
        match item {
            Type::Literal(cv) if inner.holds(cv) => any_satisfies = true,
            Type::Literal(_) if q == Quant::ForAll => return false,
            Type::Literal(_) => {}
            _ => unknown = true,
        }
    }
    match q {
        Quant::ForAll => true,
        Quant::Exists => any_satisfies || unknown,
    }
}

impl Type {
    pub fn readonly(self, kind: ReadonlyKind) -> Self {
        let mut modified = ModifiedType::from_type(&self);
        modified.modifiers.readonly = Some(kind);
        Type::Modified(Box::new(modified))
    }

    pub fn modifiers(&self) -> Option<&TypeModifiers> {
        match self {
            Type::Modified(modified) => Some(&modified.modifiers),
            _ => None,
        }
    }

    pub fn is_readonly(&self) -> Option<ReadonlyKind> {
        match self {
            Type::Modified(modified) => modified.modifiers.readonly,
            _ => None,
        }
    }

    #[inline]
    pub fn base(&self) -> &Type {
        let mut ty = self;
        loop {
            match ty {
                Type::Brand(b) => ty = &b.base,
                Type::Pattern(p) => ty = &p.base,
                Type::Modified(_) => return ty,
                _ => return ty,
            }
        }
    }

    #[inline(always)]
    pub fn is_branded(&self) -> bool {
        matches!(self, Type::Brand(_))
    }

    /// The type a `rec` alias wraps, if this is one.
    ///
    /// A recursive type is read through this rather than by matching the
    /// variant where all the caller wants is what it stands for.
    #[inline]
    pub fn rec_inner(&self) -> Option<&Type> {
        match self {
            Type::Rec(inner) => Some(inner),
            _ => None,
        }
    }
    #[inline]
    pub fn brand(&self) -> Option<&Brand> {
        match self {
            Type::Brand(b) => Some(b),
            _ => None,
        }
    }
    #[inline]
    pub fn pattern(&self) -> Option<&Pattern> {
        match self {
            Type::Pattern(p) => Some(p),
            _ => None,
        }
    }

    /// The type of a named field, if this is a record that has one.
    ///
    /// Read here rather than off the rendered text: a record renders one field
    /// per line, and taking that back apart is how a member lookup ends up wrong
    /// about a field whose type happens to contain a brace.
    pub fn field(&self, name: &str) -> Option<Type> {
        // A `Self`-recursive table is a `Rec`; a field read off it is read from
        // the table inside, with `Self` standing for the recursive type itself.
        let (base, whole) = match self.base() {
            Type::Rec(inner) => (inner.base(), self),
            base => (base, self),
        };
        let fields = match base {
            Type::TypeTable(fields, _) => fields,
            // A userdata with a metatable carries its capabilities as fields of
            // that table; reading a member off it reads the same table.
            Type::UserData { mt, .. } => match mt.as_deref().map(Type::base) {
                Some(Type::TypeTable(fields, _)) => fields,
                _ => return None,
            },
            _ => return None,
        };
        fields.iter().find_map(|(key, value)| match key {
            ConstValue::String(s) if s.as_ref() == name.as_bytes() => {
                Some(substitute_self(value, whole))
            }
            _ => None,
        })
    }

    pub fn from_keyword(keyword: &str) -> Option<Type> {
        Some(match keyword {
            ctype::INT | "integer" => Type::Int,
            ctype::FLO | "num" | "number" => Type::Float,
            "str" | ctype::STR => Type::String,
            ctype::BOO | "boolean" => Type::Bool,
            ctype::TAB => Type::Table(None, None, None),
            ctype::ARR | "list" => Type::Array(None),
            "func" | ctype::FUN | "fn" => Type::Function(None),
            ctype::NIL => Type::Nil,
            ctype::ANY => Type::Any,
            ctype::UNK => Type::Unknown,
            ctype::NEV => Type::Never,
            ctype::COR => Type::Coroutine,
            ctype::USERDATA => Type::UserData {
                name: "".into(),
                mt: None,
            },
            _ => return None,
        })
    }
    /// Optional types are a union with `nil`, `nonnilable` strips every `nil`
    /// member while `nilable` puts it back, `|` on two types builds a union
    ///
    /// ```
    /// use duka_shared::dtype::Type;
    ///
    /// let maybe = Type::Int | Type::Nil;
    /// assert_eq!(maybe.clone().nonnilable(), Type::Int);
    /// assert_eq!(Type::Int.nilable(), maybe);
    /// assert_eq!(maybe.clone().nilable(), maybe); // already optional
    ///
    /// // nil was all there was, so the type collapses to `Any`
    /// assert_eq!(Type::Nil.nonnilable(), Type::Any);
    /// ```
    pub fn nonnilable(self) -> Self {
        self.into_vec_non_nil()
            .into_iter()
            .reduce(Type::bitor)
            .unwrap_or(Type::Any)
    }
    /// 展开为成员列表并去掉所有 nil(递归把嵌套 union 展平)
    fn into_vec_non_nil(self) -> Vec<Type> {
        match self {
            Type::Nil => vec![],
            Type::Union(ts) => ts
                .into_vec()
                .into_iter()
                .flat_map(Type::into_vec_non_nil)
                .collect(),
            other => vec![other],
        }
    }
    pub fn nilable(self) -> Self {
        self | Type::Nil
    }
    pub fn is_var_arg(&self) -> bool {
        match self {
            Type::Function(Some(ft)) => ft.return_var_arg.is_some(),
            _ => false,
        }
    }
    /// Assignability, `self` is the declared type and `actual` what goes into it
    ///
    /// - `Int` takes an int literal, a string literal is rejected
    /// - `Float` widens from `Int`, so an int literal passes there too
    /// - `Any` takes everything, `Never` takes nothing
    ///
    /// ```
    /// use duka_shared::dtype::Type;
    /// use duka_shared::value::ConstValue;
    ///
    /// let int_lit = Type::Literal(ConstValue::Int(1));
    /// let str_lit = Type::Literal(ConstValue::String(b"s".to_vec().into()));
    ///
    /// assert!(Type::Int.accepts(&int_lit));
    /// assert!(!Type::Int.accepts(&str_lit));
    /// assert!(Type::Float.accepts(&int_lit));
    /// assert!(!Type::Int.accepts(&Type::Float));
    /// assert!(Type::Any.accepts(&str_lit));
    /// assert!(!Type::Never.accepts(&int_lit));
    /// ```
    pub fn accepts(&self, actual: &Type) -> bool {
        match self {
            a if matches!(actual, Type::Union(_)) => match actual {
                Type::Union(us) => us.iter().all(|m| a.accepts(m)),
                _ => true,
            },
            Type::Pattern(pat) => match actual {
                Type::Pattern(pat2) => pat.accepts(pat2),
                Type::Literal(cv) => pat.check(cv),
                _ => pat.base.accepts(actual.base()),
            },
            Type::Brand(b) => match actual {
                Type::Any => true,
                Type::Never => false,
                Type::Brand(a) => b.label == a.label && b.base.accepts(&a.base),
                _ => false,
            },
            a if matches!(actual, Type::Brand(_) | Type::Pattern(_)) => a.accepts(actual.base()),
            a if matches!(actual, Type::Unknown) => matches!(a, Type::Any),
            Type::Unknown => true,
            Type::Never => false,
            Type::Any => true,
            Type::Function(None) => matches!(actual, Type::Function(..) | Type::Any),
            Type::Function(Some(ft)) => match actual {
                Type::Any => true,
                Type::Function(Some(ft2)) => ft.accepts(ft2),
                // an untyped function signature says nothing about what it
                // takes or returns, so it cannot stand in for a typed one
                Type::Function(None) => false,
                _ => false,
            },
            Type::Int if matches!(actual, Type::Literal(ConstValue::Int(..))) => true,
            Type::String if matches!(actual, Type::Literal(ConstValue::String(..))) => true,
            Type::Bool if matches!(actual, Type::Literal(ConstValue::Bool(..))) => true,
            Type::Nil if matches!(actual, Type::Literal(ConstValue::Nil)) => true,
            Type::Float => matches!(
                actual,
                Type::Int
                    | Type::Float
                    | Type::Any
                    | Type::Literal(ConstValue::Float(..))
                    | Type::Literal(ConstValue::Int(..))
            ),
            Type::Array(inner) => match actual {
                Type::Array(a) => match (inner, a) {
                    (None, _) => true,
                    // a typed element slot cannot take an untyped array: that
                    // array may hold a value of any element type
                    (Some(_), None) => false,
                    (Some(ai), Some(aa)) => ai.accepts(aa),
                },
                Type::TypeTuple(tys, rest) => {
                    let fits = |t: &Type| inner.as_ref().is_none_or(|ty| ty.accepts(t));
                    tys.iter().all(fits) && rest.as_ref().is_none_or(|t| fits(t))
                }
                _ => *actual == Type::Any,
            },
            Type::Table(k, v, mt) => match actual {
                Type::Table(ak, av, amt) => {
                    let k_ok = match (k, ak) {
                        (None, _) => true,
                        (Some(_), None) => false,
                        (Some(ki), Some(ak)) => ki.accepts(ak),
                    };
                    let v_ok = match (v, av) {
                        (None, _) => true,
                        (Some(_), None) => false,
                        (Some(vi), Some(av)) => vi.accepts(av),
                    };
                    let mt_ok = match (mt.as_deref(), amt.as_deref()) {
                        (None, _) => true,
                        (Some(expected), Some(actual)) => expected == actual,
                        (Some(_), None) => false,
                    };
                    k_ok && v_ok && mt_ok
                }
                Type::Object { .. } => {
                    k.as_deref().is_none_or(|v| matches!(v, Type::Any))
                        && v.as_deref().is_none_or(|v| matches!(v, Type::Any))
                }
                Type::TypeTable(..) => {
                    k.as_deref().is_none_or(|k| k.accepts(&Type::String))
                        && v.as_deref().is_none_or(|v| matches!(v, Type::Any))
                }
                _ => *actual == Type::Any,
            },
            Type::Param(name) => {
                matches!(actual, Type::Param(n) if n == name) || *actual == Type::Any
            }
            Type::Var(index) => {
                matches!(actual, Type::Var(i) if i == index) || *actual == Type::Any
            }
            Type::Literal(lv) => {
                matches!(actual, Type::Literal(av) if lv == av) || *actual == Type::Any
            }
            Type::Object {
                id,
                base,
                args,
                module,
                ..
            } => match actual {
                Type::Any => true,
                Type::Object {
                    id: aid,
                    base: abase,
                    args: aargs,
                    module: amodule,
                    ..
                } => {
                    if module == amodule && id == aid {
                        args.iter()
                            .zip(aargs.iter())
                            .all(|(a, b)| a.is_top() || b.is_top() || a.accepts(b))
                    } else if module == amodule {
                        // A base is acceptable where a derived class is wanted,
                        // but only within one table: the chain is a walk through
                        // that table's own `base` links and there is no table here
                        // to walk, so a class declared in another module is only
                        // ever the same class as itself.
                        matches!(abase, Some(b) if b == id) || matches!(base, Some(b) if b == aid)
                    } else {
                        false
                    }
                }
                _ => false,
            },
            Type::Enum {
                id,
                args,
                module,
                variant,
                ..
            } => match actual {
                Type::Any => true,
                Type::Enum {
                    id: aid,
                    args: aargs,
                    module: amodule,
                    variant: avariant,
                    ..
                } => {
                    module == amodule
                        && id == aid
                        && variant
                            .as_ref()
                            .is_none_or(|v| avariant.as_ref() == Some(v))
                        && args
                            .iter()
                            .zip(aargs.iter())
                            .all(|(a, b)| a.is_top() || b.is_top() || a.accepts(b))
                }
                _ => false,
            },
            Type::TypeTable(fields, _) => match actual {
                Type::TypeTable(af, _) => fields.iter().all(|(k, dv)| {
                    af.iter()
                        .find(|(ak, _)| ak == k)
                        .is_some_and(|(_, av)| dv.accepts(av))
                        || dv.accepts(&Type::Nil)
                }),
                // `{}` is a record with nothing to check: every table is one
                Type::Table(..) if fields.is_empty() => true,
                _ => *actual == Type::Any,
            },
            Type::TypeTuple(items, rest) => match actual {
                Type::Array(Some(inner)) => {
                    let members: &[Type] = match &**inner {
                        Type::Union(us) => us,
                        other => std::slice::from_ref(other),
                    };
                    members.iter().all(|m| items.iter().any(|i| i.accepts(m)))
                }
                Type::Array(None) => true,
                Type::TypeTuple(items2, rest2) => {
                    // The expected prefix has to be there: a tail means the
                    // sequence may stop early, so it cannot fill a fixed slot.
                    let prefix = items.len() <= items2.len()
                        && items.iter().zip(items2).all(|(a, b)| a.accepts(b));
                    let tail = match rest {
                        // A closed tuple is exactly as long as it says.
                        None => items2.len() == items.len() && rest2.is_none(),
                        // Every slot past the prefix and the actual tail, if
                        // any, are elements of the expected tail.
                        Some(e) => {
                            items2.iter().skip(items.len()).all(|t| e.accepts(t))
                                && rest2.as_deref().is_none_or(|t| e.accepts(t))
                        }
                    };
                    prefix && tail
                }
                _ => *actual == Type::Any,
            },
            // A coroutine is a coroutine: nothing else stands in for one, and
            // one stands in for nothing else.
            Type::Coroutine => matches!(actual, Type::Coroutine | Type::Any),
            // A userdata is the userdata it names. An unnamed one is a userdata
            // of any kind, and takes any of them.
            Type::UserData { name, .. } => match actual {
                Type::Any => true,
                Type::UserData { name: other, .. } => name.is_empty() || *name == *other,
                _ => false,
            },
            Type::Union(u) => match actual {
                Type::Any => true,
                Type::Union(u2) => u2
                    .iter()
                    .all(|i| u.contains(i) || u.iter().any(|v| v.accepts(i))),
                c => u.contains(c) || u.iter().any(|v| v.accepts(c)),
            },
            Type::Rec(inner) => rec_accepts(inner, actual),
            _ => actual == self || matches!(actual, Type::Any | Type::Never),
        }
    }

    /// Like `accepts`, but Literal members additionally compare against a
    /// compile-time constant (so `local f: Flag = "read"` works while a
    /// runtime string value is rejected).
    pub fn accepts_value(&self, actual: &Type, cv: Option<&ConstValue>) -> bool {
        match self {
            Type::Pattern(p) => {
                if let Pred::Quant(q, inner) = &p.pred {
                    return quant_holds(*q, inner, actual);
                }
                return match cv {
                    Some(value) => p.check(value),
                    None => match actual {
                        Type::Pattern(other) => p.accepts(other),
                        _ => p.base.accepts_value(actual.base(), None),
                    },
                };
            }
            Type::Brand(b) => {
                return match actual {
                    Type::Brand(a) => b.label == a.label && b.base.accepts_value(&a.base, cv),
                    Type::Any => true,
                    _ => cv.is_some_and(|value| match b.label {
                        Label::Unit(_) => b.base.accepts(&Type::Literal(value.clone())),
                        Label::Nominal(_) => false,
                    }),
                };
            }
            _ => {}
        }

        if matches!(actual, Type::Unknown) {
            return matches!(self, Type::Any);
        }

        match self {
            Type::Literal(lv) => match cv {
                Some(cv) => lv == cv,
                // A value whose type is this literal says as much as the value
                // itself would, and a value can carry that type without being
                // written as a literal: `as_const(1)` is a call, not a literal,
                // and it is still `1`.
                None => self.accepts(actual),
            },
            Type::Union(u) => match actual {
                Type::Any => true,
                Type::Union(u2) => u2
                    .iter()
                    .all(|i| u.contains(i) || u.iter().any(|m| m.accepts_value(i, cv))),
                c => u.contains(c) || u.iter().any(|m| m.accepts_value(c, cv)),
            },
            Type::Rec(inner) => {
                let mut visited = std::collections::HashSet::new();
                rec_bisim(inner, actual, &mut visited)
            }
            ty if ty.is_top() => true,
            Type::Never => false,
            Type::Nil => matches!(actual, Type::Nil | Type::Any),
            other => other.accepts(actual),
        }
    }
}

// 交集
impl BitAnd for Type {
    type Output = Type;
    fn bitand(self, rhs: Self) -> Self::Output {
        if self == rhs {
            return self;
        }
        match (self, rhs) {
            (Type::Literal(ConstValue::Bool(b)), Type::Literal(ConstValue::Bool(b2)))
                if b != b2 =>
            {
                Type::Bool
            }
            (Type::Never, _) | (_, Type::Never) => Type::Never,
            (Type::Any, _) | (_, Type::Any) => Type::Any,
            (Type::TypeTable(a, _), Type::TypeTable(b, _)) => {
                let mut items = HashMap::new();
                for (k, v) in a.into_iter().chain(b) {
                    if items.insert(k, v).is_some() {
                        return Type::Never;
                    }
                }
                Type::TypeTable(items.into_iter().collect(), None)
            }
            (Type::Float, Type::Int) | (Type::Int, Type::Float) => Type::Int,
            (Type::Array(i1), Type::Array(i2)) => match (i1, i2) {
                (None, _) | (_, None) => Type::Array(None),
                (Some(i1), Some(i2)) => Type::Array(Some(Box::new(*i1 | *i2))),
            },
            (Type::Table(i1, j1, m1), Type::Table(i2, j2, m2)) => Type::Table(
                match (i1, i2) {
                    (None, _) | (_, None) => None,
                    (Some(i1), Some(i2)) => Some(Box::new(*i1 | *i2)),
                },
                match (j1, j2) {
                    (None, _) | (_, None) => None,
                    (Some(j1), Some(j2)) => Some(Box::new(*j1 | *j2)),
                },
                if m1 == m2 { m1 } else { None },
            ),
            _ => Type::Never,
        }
    }
}
impl Type {
    /// A union of the members that survived removing one.
    ///
    /// Removing the last member leaves nothing inhabited behind, which is what
    /// `Never` already means everywhere else in `accepts`: `Never => false`.
    /// Building `Type::Union([])` instead would be a union with no way to
    /// satisfy it that is not spelled `Never`.
    pub fn from_union_kept(kept: Vec<Type>) -> Type {
        // the members were picked one at a time and a pick may itself be a union:
        // a `T | nil` that solved to `X | nil` has to read as one nil, not two
        let mut flat: Vec<Type> = vec![];
        for ty in kept {
            match ty {
                Type::Union(us) => {
                    for member in us {
                        if !flat.contains(&member) {
                            flat.push(member);
                        }
                    }
                }
                other => {
                    if !flat.contains(&other) {
                        flat.push(other);
                    }
                }
            }
        }
        let mut kept = flat.into_iter();
        match (kept.next(), kept.next()) {
            (None, _) => Type::Never,
            // one member left is not a union of one, it is that member
            (Some(only), None) => only,
            (Some(first), Some(second)) => {
                Type::Union([first, second].into_iter().chain(kept).collect())
            }
        }
    }

    /// A tuple of the members that survived removing one.
    ///
    /// Unlike a union, an empty tuple is still inhabited -- it is the type of
    /// the empty array -- so this does not collapse to `Never`.
    pub fn from_tuple_kept(kept: Vec<Type>) -> Type {
        Type::TypeTuple(kept, None)
    }
}

//并集
impl BitOr for Type {
    type Output = Type;
    fn bitor(self, rhs: Self) -> Self::Output {
        match (self, rhs) {
            (Type::Never, a) | (a, Type::Never) => a,
            (Type::TypeTable(..), Type::Table(None, None, m))
            | (Type::Table(None, None, m), Type::TypeTable(..)) => Type::Table(None, None, m),
            (Type::TypeTable(..), Type::Table(k, None, m))
            | (Type::Table(k, None, m), Type::TypeTable(..))
                if matches!(k.as_deref(), Some(Type::String)) =>
            {
                Type::Table(Some(Box::new(Type::String)), None, m)
            }
            (Type::Any, _) | (_, Type::Any) => Type::Any,
            (Type::Union(a), Type::Union(b)) => {
                let mut vec = a.into_vec();
                for bi in b {
                    if !vec.contains(&bi) {
                        vec.push(bi);
                    }
                }
                Type::Union(vec.into_boxed_slice())
            }
            (Type::Union(a), b) => {
                let mut vec = a.into_vec();
                if !vec.contains(&b) {
                    vec.push(b);
                }
                Type::Union(vec.into_boxed_slice())
            }
            (Type::Float, Type::Int) | (Type::Int, Type::Float) => Type::Float,
            (a, b) if a == b => a,
            (Type::Literal(ConstValue::Bool(a)), Type::Literal(ConstValue::Bool(b))) if a != b => {
                Type::Bool
            }
            (a, b) if a.accepts(&b) && folds_into(&a, &b) => a,
            (a, b) if b.accepts(&a) && folds_into(&b, &a) => b,
            (a, b) => Type::Union([a, b].into()),
        }
    }
}

fn rec_accepts(expected: &Type, actual: &Type) -> bool {
    let mut visited = std::collections::HashSet::new();
    rec_bisim_ctx(expected, actual, &mut visited, &mut vec![])
}

pub(crate) fn rec_bisim(
    expected: &Type,
    actual: &Type,
    visited: &mut std::collections::HashSet<(usize, usize)>,
) -> bool {
    rec_bisim_ctx(expected, actual, visited, &mut vec![])
}

type Binders<'a> = Vec<(Box<str>, &'a Type)>;

fn rec_bisim_ctx<'a>(
    expected: &'a Type,
    actual: &Type,
    visited: &mut std::collections::HashSet<(usize, usize)>,
    binders: &mut Binders<'a>,
) -> bool {
    let ek = expected as *const Type as usize;
    let ak = actual as *const Type as usize;
    if !visited.insert((ek, ak)) {
        return true;
    }

    match (expected, actual) {
        (Type::Rec(inner), _) => {
            binders.push((String::new().into_boxed_str(), inner));
            let r = rec_bisim_ctx(inner, actual, visited, binders);
            binders.pop();
            r
        }
        (_, Type::Rec(ainner)) => rec_bisim_ctx(expected, ainner, visited, binders),
        (Type::Param(name), _) => {
            // Only the markers a recursion introduced stand for its back edge.
            // A generic `T` that happens to sit inside the same `Rec` is still a
            // free variable, and the solver is what compares it.
            let is_binder = &**name == SELF_MARKER || name.starts_with(REC_PARAM_PREFIX);
            match binders.last() {
                Some((_, bound)) if is_binder => {
                    let b = *bound;
                    rec_bisim_ctx(b, actual, visited, binders)
                }
                _ => true,
            }
        }
        (_, Type::Param(_)) => true,
        (Type::Union(us), _) => {
            us.iter()
                .any(|u| rec_bisim_ctx(u, actual, visited, binders))
                || *actual == Type::Any
        }
        (_, Type::Union(aus)) => {
            aus.iter()
                .all(|au| rec_bisim_ctx(expected, au, visited, binders))
                || *expected == Type::Any
        }
        (Type::Array(Some(inner)), Type::Array(a)) => a
            .as_deref()
            .is_none_or(|aa| rec_bisim_ctx(inner, aa, visited, binders)),
        (Type::Array(None), Type::Array(_)) => true,
        (Type::TypeTuple(items, rest), Type::Array(Some(inner))) => {
            let members: Vec<&Type> = match &**inner {
                Type::Union(us) => us.iter().collect(),
                other => vec![other],
            };
            let slots: Vec<&Type> = items.iter().chain(rest.as_deref()).collect();
            members
                .iter()
                .all(|m| slots.iter().any(|i| rec_bisim_ctx(i, m, visited, binders)))
        }
        (Type::TypeTuple(_, _), Type::Array(None)) => true,
        (Type::Function(None), Type::Function(_)) | (Type::Function(_), Type::Function(None)) => {
            true
        }
        (Type::Function(Some(ef)), Type::Function(Some(af))) => {
            ef.var_arg == af.var_arg
                && ef.return_var_arg.is_some() == af.return_var_arg.is_some()
                && ef.params.len() == af.params.len()
                && ef
                    .params
                    .iter()
                    .zip(af.params.iter())
                    .all(|(e, a)| rec_bisim_ctx(e, a, visited, binders))
                && ef.returns.len() == af.returns.len()
                && ef
                    .returns
                    .iter()
                    .zip(af.returns.iter())
                    .all(|(e, a)| rec_bisim_ctx(e, a, visited, binders))
        }
        (Type::TypeTable(fields, _), Type::TypeTable(af, _)) => fields.iter().all(|(k, dv)| {
            af.iter()
                .find(|(ak, _)| ak == k)
                .is_some_and(|(_, av)| rec_bisim_ctx(dv, av, visited, binders))
                || dv.accepts(&Type::Nil)
        }),
        _ => expected.accepts(actual),
    }
}

/// What a constraint is about.
///
/// Positional on purpose: the caller knows which argument it passed and which
/// name that argument was bound to, so nothing has to be recovered by reading
/// the expression back.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Subject {
    Arg(usize),
    TypeParam(Box<str>),
    /// A variable in the flow the guarantee is about, by the name it is written.
    Local(Box<str>),
}

/// The atomic constraints a type function contributes.
///
/// Atomic because the flow applies them one at a time -- a fact is one of these
/// about one subject -- and composing is what `And`, `Or` and `Not` are for. A
/// type function that only returned a type would leave the flow to work out what
/// it had been told, and that part fails quietly.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Constraint {
    Is(Subject, Type),
    IsNot(Subject, Type),
    Sub(Subject, Type),
    /// has field in
    Has(Subject, Box<str>),
    Instance(Subject, Type),
    And(Vec<Constraint>),
    Or(Vec<Constraint>),
    Not(Box<Constraint>),
    Never(Subject),
}

impl Constraint {
    /// The argument position this is about, when it is written as one.
    pub fn subject_index(&self) -> Option<usize> {
        match self.subject()? {
            Subject::Arg(i) => Some(*i),
            _ => None,
        }
    }

    pub fn subject(&self) -> Option<&Subject> {
        match self {
            Constraint::Is(s, _)
            | Constraint::IsNot(s, _)
            | Constraint::Sub(s, _)
            | Constraint::Has(s, _)
            | Constraint::Instance(s, _)
            | Constraint::Never(s) => Some(s),
            Constraint::And(_) | Constraint::Or(_) | Constraint::Not(_) => None,
        }
    }

    /// Every atomic constraint behind this one, in order.
    pub fn flatten(&self) -> Vec<&Constraint> {
        match self {
            Constraint::And(cs) => cs.iter().flat_map(Constraint::flatten).collect(),
            _ => vec![self],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Brand, CmpOp, FunctionType, Label, ModifiedType, NumPred, NumSet, Pattern, Pred,
        ReadonlyKind, TextPred, Type, TypeMark, Units,
    };
    use crate::value::{ConstValue, DukaInt};

    #[test]
    fn accepts_subtyping() {
        assert!(Type::Float.accepts(&Type::Int));
        assert!(Type::Float.accepts(&Type::Float));
        assert!(Type::Int.accepts(&Type::Int));
        assert!(!Type::Int.accepts(&Type::Float));
        assert!(!Type::Float.accepts(&Type::Bool));
        assert!(Type::Any.accepts(&Type::Int));
        assert!(Type::Int.accepts(&Type::Any));
        assert!(Type::String.accepts(&Type::String));
        assert!(!Type::String.accepts(&Type::Table(None, None, None)));
        assert!((Type::Bool | Type::String).accepts(&Type::String));
    }

    #[test]
    fn keyword_parsing() {
        assert_eq!(Type::from_keyword("int"), Some(Type::Int));
        assert_eq!(Type::from_keyword("number"), Some(Type::Float));
        assert_eq!(Type::from_keyword("fn"), Some(Type::Function(None)));
        assert_eq!(Type::from_keyword("frog"), None);
    }

    #[test]
    fn readonly_modifier_is_canonical() {
        let readonly = Type::Int.readonly(ReadonlyKind::Deep);
        let modified = readonly.modifiers().expect("readonly modifier");
        assert_eq!(modified.readonly, Some(ReadonlyKind::Deep));
    }

    #[test]
    fn modifiers_support_multiple_marks_and_one_unit() {
        let mut modified = ModifiedType::from_type(&Type::Int);
        modified.modifiers.push_mark(TypeMark::Brand(Label::Nominal("user".into())));
        modified.modifiers.push_mark(TypeMark::Brand(Label::Nominal("key".into())));
        modified.modifiers.push_mark(TypeMark::Brand(Label::Unit(
            Units::parse("m").expect("unit"),
        )));
        modified.modifiers.push_mark(TypeMark::Brand(Label::Unit(
            Units::parse("s").expect("unit"),
        )));

        assert_eq!(
            modified
                .modifiers
                .marks
                .iter()
                .filter(|mark| matches!(mark, TypeMark::Brand(Label::Unit(_))))
                .count(),
            1
        );
        assert_eq!(
            modified
                .modifiers
                .marks
                .iter()
                .filter(|mark| matches!(mark, TypeMark::Brand(Label::Nominal(_))))
                .count(),
            2
        );
    }

    #[test]
    fn union_accepts_member() {
        let union = Type::Union([Type::Int, Type::Nil].into());
        assert!(union.accepts(&Type::Int));
        assert!(union.accepts(&Type::Nil));
        assert!(!union.accepts(&Type::String));
    }

    #[test]
    fn union_accepts_subtype_member() {
        let union = Type::Float | Type::Nil;
        assert!(union.accepts(&Type::Int));
    }

    #[test]
    fn union_accepts_union() {
        let lhs = Type::Int | Type::Nil;
        let rhs = Type::Float | Type::Nil;
        assert!(rhs.accepts(&lhs));
        let wider = Type::Union([Type::Int, Type::Nil, Type::String].into());
        assert!(!lhs.accepts(&wider));
    }

    #[test]
    fn table_accepts_object() {
        let table = Type::Table(None, None, None);
        let obj = Type::Object {
            id: 0,
            name: "A".into(),
            base: None,
            args: [].into(),
            module: None,
            mt: None,
        };
        assert!(table.accepts(&obj));
        assert!(!obj.accepts(&table));
        assert!(obj.accepts(&obj.clone()));
    }

    #[test]
    fn a_class_in_another_module_is_only_itself() {
        let here = Type::Object {
            id: 0,
            name: "Point".into(),
            base: None,
            args: [].into(),
            module: None,
            mt: None,
        };
        // the same id and the same name, declared elsewhere: two analyses number
        // their classes from zero, so this is a different class
        let there = Type::Object {
            id: 0,
            name: "Point".into(),
            base: None,
            args: [].into(),
            module: Some("m.duka".into()),
            mt: None,
        };
        assert!(!here.accepts(&there), "a name is not a class");
        assert!(!there.accepts(&here));
        assert!(there.accepts(&Type::Any), "and `any` still stands in");
        assert!(there.accepts(&there.clone()));
    }

    #[test]
    fn map_type_rewrites_leaves_inside_every_container() {
        let table = Type::TypeTable(
            vec![(
                ConstValue::String(b"a".to_vec().into_boxed_slice()),
                Box::new(Type::Param("T".into())),
            )],
            Some(Box::new(Type::Array(Some(Box::new(Type::Param(
                "U".into(),
            )))))),
        );
        let t = Type::TypeTuple(
            vec![
                table,
                Type::Function(Some(ft(&[Type::Param("T".into())], false, &[], false))),
            ],
            Some(Box::new(Type::Param("V".into()))),
        );
        let mapped = super::map_type(&t, &mut |leaf| match leaf {
            Type::Param(_) => Some(Type::Int),
            _ => None,
        });
        let Type::TypeTuple(items, rest) = &mapped else {
            panic!("the shape is kept");
        };
        assert!(matches!(rest.as_deref(), Some(Type::Int)));
        let Type::TypeTable(fields, mt) = &items[0] else {
            panic!("a record stays a record");
        };
        assert!(matches!(*fields[0].1, Type::Int));
        let Some(Type::Array(Some(inner))) = mt.as_deref() else {
            panic!("the metatable is walked too");
        };
        assert!(matches!(**inner, Type::Int));
        let Type::Function(Some(sig)) = &items[1] else {
            panic!("a function stays a function");
        };
        assert!(matches!(sig.params[0], Type::Int));
    }

    fn ft(params: &[Type], var_arg: bool, returns: &[Type], return_var_arg: bool) -> FunctionType {
        FunctionType {
            params: params.into(),
            var_arg,
            returns: returns.into(),
            return_var_arg: if return_var_arg {
                Some(Box::new(Type::Any))
            } else {
                None
            },
            ..Default::default()
        }
    }

    #[test]
    fn returns_match_same() {
        let decl = ft(&[], false, &[Type::Int], false);
        let actual = ft(&[], false, &[Type::Int], false);
        assert!(decl.accepts(&actual));
    }

    #[test]
    fn returns_match_mismatch() {
        let decl = ft(&[], false, &[Type::Int], false);
        let actual = ft(&[], false, &[Type::String], false);
        assert!(!decl.accepts(&actual));
    }

    #[test]
    fn returns_match_vararg_decl() {
        let decl = ft(&[], false, &[], true);
        let actual = ft(&[], false, &[Type::String], false);
        assert!(decl.accepts(&actual));
    }

    #[test]
    fn returns_match_unknown_actual() {
        let decl = ft(&[], false, &[Type::Int], false);
        let actual = ft(&[], false, &[], false);
        assert!(decl.accepts(&actual));
    }

    #[test]
    fn returns_match_vararg_actual_covers_rest() {
        let decl = ft(&[], false, &[Type::Int], false);
        let actual = ft(&[], false, &[Type::Int, Type::String], true);
        assert!(decl.accepts(&actual));
    }

    #[test]
    fn returns_match_missing_filled_nil() {
        let decl = ft(&[], false, &[Type::Int, Type::String], false);
        let actual = ft(&[], false, &[Type::Int], false);
        assert!(!decl.accepts(&actual));
    }

    fn meta() -> Type {
        Type::TypeTable(
            vec![(
                ConstValue::String(b"__index".to_vec().into()),
                Box::new(Type::Int),
            )],
            None,
        )
    }

    #[test]
    fn metatable_is_part_of_identity() {
        let plain = Type::Table(None, None, None);
        let with = Type::Table(None, None, Some(Box::new(meta())));
        assert_eq!(with, Type::Table(None, None, Some(Box::new(meta()))));
        assert_ne!(plain, with);
        assert_ne!(
            Type::Object {
                id: 0,
                name: "A".into(),
                base: None,
                args: [].into(),
                module: None,
                mt: None,
            },
            Type::Object {
                id: 0,
                name: "A".into(),
                base: None,
                args: [].into(),
                module: None,
                mt: Some(Box::new(meta())),
            }
        );
    }

    #[test]
    fn a_union_keeps_tables_that_differ_only_by_metatable() {
        let union = Type::Table(None, None, None) | Type::Table(None, None, Some(Box::new(meta())));
        assert!(
            matches!(&union, Type::Union(ms) if ms.len() == 2),
            "{union:?}"
        );
        assert_eq!(
            Type::Table(None, None, Some(Box::new(meta())))
                | Type::Table(None, None, Some(Box::new(meta()))),
            Type::Table(None, None, Some(Box::new(meta())))
        );
    }

    #[test]
    fn metatable_takes_no_part_in_matching() {
        let declared = Type::Table(
            Some(Box::new(Type::String)),
            Some(Box::new(Type::Int)),
            None,
        );
        let actual = Type::Table(
            Some(Box::new(Type::String)),
            Some(Box::new(Type::Int)),
            Some(Box::new(meta())),
        );
        assert!(declared.accepts(&actual));
        assert!(Type::Table(None, None, None).accepts(&actual));
        assert!(Type::Any.accepts(&actual));
    }

    #[test]
    fn display_only_changes_when_a_metatable_is_present() {
        assert_eq!(Type::Table(None, None, None).to_string(), "table");
        assert_eq!(
            Type::Table(
                Some(Box::new(Type::String)),
                Some(Box::new(Type::Int)),
                None
            )
            .to_string(),
            "table<string, int>"
        );
        assert_eq!(
            Type::Table(None, None, Some(Box::new(Type::Int))).to_string(),
            "table + metatable int"
        );
        assert_eq!(
            Type::Object {
                id: 0,
                name: "A".into(),
                base: None,
                args: [].into(),
                module: None,
                mt: Some(Box::new(Type::Int)),
            }
            .to_string(),
            "A + metatable int"
        );
    }

    fn brand(base: Type, label: &str) -> Type {
        Type::Brand(Box::new(Brand {
            base,
            label: Label::Nominal(label.into()),
        }))
    }

    fn unit(base: Type, units: &str) -> Type {
        Type::Brand(Box::new(Brand {
            base,
            label: Label::Unit(Units::parse(units).unwrap()),
        }))
    }

    fn pat(base: Type, pred: Pred) -> Type {
        Type::Pattern(Box::new(Pattern { base, pred }))
    }

    #[test]
    fn a_label_is_a_subtype_of_what_it_labels() {
        assert!(Type::Int.accepts(&brand(Type::Int, "len")));
        assert!(!brand(Type::Int, "len").accepts(&Type::Int));
    }

    #[test]
    fn two_labels_do_not_stand_in_for_each_other() {
        assert!(!brand(Type::Int, "len").accepts(&brand(Type::Int, "usd")));
        assert!(brand(Type::Int, "len").accepts(&brand(Type::Int, "len")));
    }

    #[test]
    fn a_regex_predicate_reads_the_value_whole() {
        let pred = TextPred::Regex("[a-z]+".into());
        assert!(pred.check(b"abc"));
        assert!(!pred.check(b"ab1"));
        assert!(!pred.check(b" ABC"));
    }

    #[test]
    fn units_are_a_group_so_order_does_not_matter() {
        assert_eq!(Units::parse("m*s").unwrap(), Units::parse("s*m").unwrap());
        assert_eq!(Units::parse("m/m").unwrap(), Units::parse("").unwrap());
        assert_eq!(Units::parse("m/1").unwrap(), Units::parse("m").unwrap());
        assert_eq!(
            Units::parse("m")
                .unwrap()
                .div(&Units::parse("s^2").unwrap()),
            Units::parse("m/s^2").unwrap()
        );
    }

    #[test]
    fn a_unit_survives_being_widened_but_a_brand_does_not_vanish() {
        assert!(unit(Type::Float, "m").accepts(&unit(Type::Int, "m")));
        assert!(!unit(Type::Float, "m").accepts(&unit(Type::Float, "s")));
    }

    #[test]
    fn a_text_pattern_reads_the_literal() {
        let mail = pat(Type::String, Pred::Text(TextPred::Has("@".into())));
        assert!(mail.accepts_value(
            &Type::String,
            Some(&ConstValue::String(b"a@b".to_vec().into()))
        ));
        assert!(!mail.accepts_value(
            &Type::String,
            Some(&ConstValue::String(b"nope".to_vec().into()))
        ));
    }

    #[test]
    fn a_pattern_checks_the_value_when_it_is_known() {
        let port = pat(
            Type::Int,
            Pred::Int(NumPred::cmp(CmpOp::Gt, 0).and(NumPred::cmp(CmpOp::Le, 65535))),
        );
        assert!(port.accepts_value(&Type::Int, Some(&ConstValue::Int(80))));
        assert!(!port.accepts_value(&Type::Int, Some(&ConstValue::Int(70000))));
        // 下界是开区间,边界值本身不满足
        assert!(!port.accepts_value(&Type::Int, Some(&ConstValue::Int(0))));
    }

    #[test]
    fn a_pattern_lets_an_unknown_value_through() {
        let port = pat(Type::Int, Pred::Int(NumPred::cmp(CmpOp::Gt, 0)));
        assert!(port.accepts_value(&Type::Int, None));
        assert!(Type::Int.accepts(&port));
    }

    #[test]
    fn a_label_and_a_pattern_render_the_way_the_editor_shows_them() {
        assert_eq!(brand(Type::Int, "len").to_string(), "int ::len::");
        assert_eq!(unit(Type::Float, "m/s^2").to_string(), "float <m/s^2>");
        assert_eq!(
            pat(Type::Int, Pred::Int(NumPred::half_open(0, 65535))).to_string(),
            "int ∈[0, 65535)"
        );
        assert_eq!(
            brand(
                pat(Type::Int, Pred::Int(NumPred::half_open(0, 65535))),
                "len"
            )
            .to_string(),
            "int ∈[0, 65535) ::len::"
        );
        assert_eq!(
            (brand(Type::Int, "len") | Type::Nil).to_string(),
            "(int ::len::)?"
        );
    }

    #[test]
    fn numeric_predicates_close_over_and_or_not() {
        let port = NumPred::cmp(CmpOp::Gt, 0).and(NumPred::cmp(CmpOp::Le, 65535));
        assert!(port.contains(&80));
        assert!(!port.contains(&0));
        assert!(!port.contains(&65536));

        // De Morgan:not(A ∧ B) = ¬A ∨ ¬B,集合代数应当精确成立
        let a = NumPred::<DukaInt>::cmp(CmpOp::Gt, 0);
        let b = NumPred::<DukaInt>::cmp(CmpOp::Le, 10);
        for n in [-1, 0, 5, 11] {
            assert_eq!(
                a.clone().and(b.clone()).not().contains(&n),
                a.clone().not().or(b.clone().not()).contains(&n),
                "De Morgan at {n}"
            );
        }

        // 漂亮情形:取反在 include 与 exclude 之间互换
        assert_eq!(
            NumPred::<DukaInt>::cmp(CmpOp::Eq, 5).not().to_string(),
            "∉{5}"
        );
        assert_eq!(
            NumPred::<DukaInt>::cmp(CmpOp::Ne, 5).not().to_string(),
            "∈{5}"
        );
    }

    #[test]
    fn unbounded_ends_stay_exact_over_integers() {
        // 无界端点不是哨兵:i64::MIN / i64::MAX 本身也不丢
        assert!(NumPred::<DukaInt>::cmp(CmpOp::Lt, 5).contains(&i64::MIN));
        assert!(NumPred::<DukaInt>::cmp(CmpOp::Le, 5).contains(&i64::MIN));
        let high = NumPred::<DukaInt>::cmp(CmpOp::Gt, i64::MAX - 2);
        assert!(high.contains(&(i64::MAX - 1)));
        assert!(high.contains(&i64::MAX));
        assert!(NumPred::<DukaInt>::cmp(CmpOp::Ge, i64::MAX).contains(&i64::MAX));

        // 全域与补集
        let all = NumPred::<DukaInt>::default();
        assert!(all.contains(&0));
        let nothing = all.not();
        assert!(!nothing.contains(&0));
        assert_eq!(nothing.to_string(), "∈∅");
    }

    #[test]
    fn a_len_predicate_counts_characters() {
        let len = TextPred::Len(NumPred::cmp(CmpOp::Ge, 3).and(NumPred::cmp(CmpOp::Le, 4)));
        assert!(len.check("abc".as_bytes()));
        assert!(len.check("一二三".as_bytes()));
        assert!(!len.check("ab".as_bytes()));
        assert!(!len.check("abcde".as_bytes()));
    }

    #[test]
    fn difference_keeps_the_open_ends_of_the_subtracted_ranges() {
        let mut gt = NumSet::<DukaInt>::empty_set();
        gt.ranges.push((Some(0), None));
        let rest = NumSet::top().difference(&gt);
        assert!(rest.contains(&0));
        assert!(!rest.contains(&1));
        assert!(!rest.contains(&i64::MAX));

        let pred = NumPred::cmp(CmpOp::Gt, 0)
            .not()
            .or(NumPred::default().not());
        assert!(pred.contains(&0));
        assert!(!pred.contains(&1));
    }

    #[test]
    fn a_text_predicate_reads_the_substring_relations() {
        let has_at = TextPred::Has("@".into());
        assert!(has_at.accepts(&TextPred::Starts("user@".into())));
        assert!(!TextPred::Starts("user@".into()).accepts(&has_at));

        let long = TextPred::Len(NumPred::cmp(CmpOp::Ge, 5));
        assert!(long.accepts(&TextPred::Starts("12345".into())));
        assert!(!long.accepts(&TextPred::Starts("12".into())));

        assert!(
            TextPred::Not(Box::new(TextPred::Starts("user@".into())))
                .accepts(&TextPred::Not(Box::new(has_at)))
        );

        let either =
            TextPred::Or(vec![TextPred::Has("a".into()), TextPred::Has("b".into())].into());
        assert!(either.accepts(&TextPred::Has("a".into())));
        assert!(!TextPred::Has("a".into()).accepts(&either));

        let both =
            TextPred::And(vec![TextPred::Has("ab".into()), TextPred::Has("cd".into())].into());
        assert!(both.accepts(&TextPred::Has("ab".into())));
        assert!(TextPred::Has("ab".into()).accepts(&both));

        let at_least_3 = TextPred::Len(NumPred::cmp(CmpOp::Ge, 3));
        let shorter = TextPred::Len(NumPred::cmp(CmpOp::Lt, 3));
        assert!(TextPred::Not(Box::new(shorter)).accepts(&at_least_3));
        assert!(
            at_least_3.accepts(&TextPred::Not(Box::new(TextPred::Len(NumPred::cmp(
                CmpOp::Lt,
                3
            )))))
        );

        assert!(TextPred::Regex("a+".into()).accepts(&TextPred::Regex("a+".into())));
        assert!(!TextPred::Regex("a+".into()).accepts(&TextPred::Regex("[ab]+".into())));
    }
}
