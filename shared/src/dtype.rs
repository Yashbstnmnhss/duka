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
    regex,
    types::{BinOp, Spanned, UnOp},
    utils::{MultiPeekable, MultiPeekableExtension},
    value::{ConstValue, DukaFloat, DukaFloatWrapper, DukaInt},
};

impl<L: Display + PartialEq> Display for DukaType<L> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut rendered = render_type_kind(&self.kind);
        for mark in &self.modifiers.marks {
            rendered = match mark {
                TypeMark::Label(label) => format!("{rendered} {label}"),
                // `any & P` is just `P`: the base adds no restriction, so the
                // conjunction is noise in a hover or an error.
                TypeMark::Pattern(pred) if rendered == ctype::ANY => format!("{rendered} {pred}"),
                TypeMark::Pattern(pred) => format!("{rendered} & {pred}"),
            };
        }

        if let Some(readonly) = self.modifiers.immutability {
            rendered = match readonly {
                Immutability::Shallow => format!("readonly(shallow) {rendered}"),
                Immutability::Deep => format!("readonly {rendered}"),
                Immutability::Mutable => format!("mutable {rendered}"),
            };
        }

        if let Some(n) = self.modifiers.nilability {
            if matches!(self.kind, TypeKind::Function(_) | TypeKind::Union(_)) {
                rendered = format!("({rendered})")
            }
            rendered.push(match n {
                Nilability::Nilable => '?',
                Nilability::Nonnilable => '!',
            });
        }

        f.write_str(&rendered)
    }
}

impl<L: Display + PartialEq> Display for TypeKind<L> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&render_type_kind(self))
    }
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
    Array(Option<Box<DukaType<L>>>),
    Table(
        Option<Box<DukaType<L>>>,
        Option<Box<DukaType<L>>>,
        Option<Box<DukaType<L>>>,
    ),
    Object {
        id: ObjectId,
        name: Box<str>,
        base: Option<ObjectId>,
        args: Box<[DukaType<L>]>,
        module: Option<Box<str>>,
        mt: Option<Box<DukaType<L>>>,
    },
    Enum {
        id: EnumId,
        name: Box<str>,
        args: Box<[DukaType<L>]>,
        module: Option<Box<str>>,
        variant: Option<Box<str>>,
    },
    Function(Option<FunctionType>),
    Coroutine,
    UserData {
        name: Box<str>,
        mt: Option<Box<DukaType<L>>>,
    },
    Param(Box<str>),
    Var(usize),
    Literal(ConstValue),
    Tuple(Vec<DukaType<L>>, Option<Box<DukaType<L>>>),
    Record(
        Vec<(ConstValue, Box<DukaType<L>>)>,
        Option<Box<DukaType<L>>>,
    ),
    Recursive(Box<DukaType<L>>),
    Union(Box<[DukaType<L>]>),
    Any,
    Unknown,
    Never,
    Ext(L),
}

/// 类型的不可变性
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Info)]
pub enum Immutability {
    Shallow,
    Deep,
    Mutable,
}

/// 类型的标注
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Info)]
pub enum TypeMark {
    /// 类型标签: 包括普通标签和量纲标签
    Label(Label),
    /// 精炼类型: where规定的具体谓词
    Pattern(Pred),
}

/// 类型的可空性, 即对nil的接纳程度
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Info)]
pub enum Nilability {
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
    pub immutability: Option<Immutability>,
    pub nilability: Option<Nilability>,
    marks: Vec<TypeMark>,
}

impl TypeModifiers {
    pub fn marks(&self) -> &[TypeMark] {
        &self.marks
    }
    pub fn clear_labels(&mut self) {
        self.marks.retain(|i| !matches!(i, TypeMark::Label(_)));
    }
    pub fn clear_patterns(&mut self) {
        self.marks.retain(|i| !matches!(i, TypeMark::Pattern(_)));
    }
    pub fn remove_unit(&mut self) {
        self.marks
            .retain(|i| !matches!(i, TypeMark::Label(Label::Unit(_))))
    }
    pub fn clear_nominal_marks(&mut self) {
        self.marks
            .retain(|i| matches!(i, TypeMark::Pattern(_) | TypeMark::Label(Label::Unit(_))));
    }
    pub fn set_nominal_mark(&mut self, mark: impl Into<Box<str>>) {
        self.clear_nominal_marks();
        self.marks
            .push(TypeMark::Label(Label::Nominal(Nominal(mark.into()))))
    }
    pub fn remove_nominal_mark(&mut self, who: &str) {
        self.marks
            .retain(|i| !matches!(i, TypeMark::Label(Label::Nominal(l)) if &*l.0 == who));
    }
    pub fn get_unit(&self) -> Option<Unit> {
        self.marks
            .iter()
            .find_map(|i| {
                if let TypeMark::Label(Label::Unit(u)) = i {
                    Some(u)
                } else {
                    None
                }
            })
            .cloned()
    }
    pub fn push_mark(&mut self, mark: TypeMark) {
        match &mark {
            TypeMark::Label(Label::Unit(_)) => {
                self.marks
                    .retain(|existing| !matches!(existing, TypeMark::Label(Label::Unit(_))));
            }
            _ => {}
        }
        if !self.marks.contains(&mark) {
            self.marks.push(mark);
        }
    }
}

/// A type consists of a structural kind and orthogonal modifiers.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DukaType<L> {
    pub kind: TypeKind<L>,
    pub modifiers: TypeModifiers,
}

impl<L> Default for DukaType<L> {
    fn default() -> Self {
        Self {
            kind: TypeKind::Any,
            modifiers: TypeModifiers::default(),
        }
    }
}

#[allow(non_upper_case_globals)]
impl<L: Clone> DukaType<L> {
    pub const Nil: Self = Self::bare(TypeKind::Nil);
    pub const Bool: Self = Self::bare(TypeKind::Bool);
    pub const Int: Self = Self::bare(TypeKind::Int);
    pub const Float: Self = Self::bare(TypeKind::Float);
    pub const String: Self = Self::bare(TypeKind::String);
    pub const Coroutine: Self = Self::bare(TypeKind::Coroutine);
    pub const Any: Self = Self::bare(TypeKind::Any);
    pub const Unknown: Self = Self::bare(TypeKind::Unknown);
    pub const Never: Self = Self::bare(TypeKind::Never);

    const fn bare(kind: TypeKind<L>) -> Self {
        Self {
            kind,
            modifiers: TypeModifiers {
                immutability: None,
                nilability: None,
                marks: Vec::new(),
            },
        }
    }

    #[inline(always)]
    pub const fn new(kind: TypeKind<L>) -> Self {
        Self::bare(kind)
    }

    #[inline(always)]
    #[allow(non_snake_case)]
    pub const fn Array(inner: Option<Box<Self>>) -> Self {
        Self::new(TypeKind::Array(inner))
    }

    #[inline(always)]
    #[allow(non_snake_case)]
    pub const fn Table(
        key: Option<Box<Self>>,
        value: Option<Box<Self>>,
        metatable: Option<Box<Self>>,
    ) -> Self {
        Self::new(TypeKind::Table(key, value, metatable))
    }

    #[allow(non_snake_case)]
    #[inline(always)]
    pub const fn Object(
        id: ObjectId,
        name: Box<str>,
        base: Option<ObjectId>,
        args: Box<[Self]>,
        module: Option<Box<str>>,
        mt: Option<Box<Self>>,
    ) -> Self {
        Self::new(TypeKind::Object {
            id,
            name,
            base,
            args,
            module,
            mt,
        })
    }

    #[inline(always)]
    #[allow(non_snake_case)]
    pub const fn Enum(
        id: EnumId,
        name: Box<str>,
        args: Box<[Self]>,
        module: Option<Box<str>>,
        variant: Option<Box<str>>,
    ) -> Self {
        Self::new(TypeKind::Enum {
            id,
            name,
            args,
            module,
            variant,
        })
    }

    #[inline(always)]
    #[allow(non_snake_case)]
    pub const fn Function(function: Option<FunctionType>) -> Self {
        Self::new(TypeKind::Function(function))
    }

    #[inline(always)]
    #[allow(non_snake_case)]
    pub const fn UserData(name: Box<str>, mt: Option<Box<Self>>) -> Self {
        Self::new(TypeKind::UserData { name, mt })
    }

    #[inline(always)]
    #[allow(non_snake_case)]
    pub const fn Param(name: Box<str>) -> Self {
        Self::new(TypeKind::Param(name))
    }

    #[inline(always)]
    #[allow(non_snake_case)]
    pub const fn Var(index: usize) -> Self {
        Self::new(TypeKind::Var(index))
    }

    #[inline(always)]
    #[allow(non_snake_case)]
    pub const fn Literal(value: ConstValue) -> Self {
        Self::new(TypeKind::Literal(value))
    }

    #[inline(always)]
    #[allow(non_snake_case)]
    pub const fn TypeTuple(items: Vec<Self>, rest: Option<Box<Self>>) -> Self {
        Self::new(TypeKind::Tuple(items, rest))
    }

    #[inline(always)]
    #[allow(non_snake_case)]
    pub const fn TypeTable(
        fields: Vec<(ConstValue, Box<Self>)>,
        metatable: Option<Box<Self>>,
    ) -> Self {
        Self::new(TypeKind::Record(fields, metatable))
    }

    #[inline(always)]
    #[allow(non_snake_case)]
    pub fn Rec(inner: Self) -> Self {
        Self::new(TypeKind::Recursive(Box::new(inner)))
    }

    #[inline(always)]
    #[allow(non_snake_case)]
    pub const fn Union(items: Box<[Self]>) -> Self {
        Self::new(TypeKind::Union(items))
    }

    #[inline(always)]
    #[allow(non_snake_case)]
    pub fn Modified(modified: Self) -> Self {
        modified
    }

    #[inline(always)]
    #[allow(non_snake_case)]
    pub const fn Ext(ext: L) -> Self {
        Self::new(TypeKind::Ext(ext))
    }

    pub fn readonly(mut self, kind: Immutability) -> Self {
        self.modifiers.immutability = Some(kind);
        self
    }
}

impl DukaType<NoExt> {
    #[allow(non_snake_case)]
    pub fn WithLabel(with_label: TypeWithLabel) -> Self {
        let mut ty = with_label.base.unwrap_or_default();
        ty.modifiers
            .push_mark(TypeMark::Label(with_label.label.clone()));
        ty
    }

    #[allow(non_snake_case)]
    pub fn Pattern(pattern: Box<Pattern>) -> Self {
        let mut ty = pattern.base.clone();
        ty.modifiers
            .push_mark(TypeMark::Pattern(pattern.pred.clone()));
        ty
    }

    pub fn deep_readonly(mut self) -> Self {
        self.modifiers.immutability = Some(Immutability::Deep);
        self
    }

    pub fn shallow_readonly(mut self) -> Self {
        self.modifiers.immutability = Some(Immutability::Shallow);
        self
    }

    pub fn from_type(ty: &Type) -> Self {
        ty.clone()
    }

    pub fn canonical(ty: &Type) -> Type {
        ty.clone()
    }
}

impl<L> std::ops::Deref for DukaType<L> {
    type Target = TypeKind<L>;
    fn deref(&self) -> &Self::Target {
        &self.kind
    }
}

impl<L: Clone> TypeKind<L> {
    pub fn to_type(&self) -> DukaType<L> {
        DukaType::new(self.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum Kind<L> {
    OfType(DukaType<L>),
    LiteralType(DukaType<L>),
    Shape(KindShape, Box<[Kind<L>]>),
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
            Self::OfType(t) => format!("type {}", t.kind.name()),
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
                if matches!(bound.kind, TypeKind::Any | TypeKind::Unknown) {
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

pub type Type = DukaType<NoExt>;

impl Type {
    pub fn accepts(&self, actual: &Self) -> bool {
        let expected_kind = DukaType {
            kind: self.kind.clone(),
            modifiers: TypeModifiers::default(),
        };

        if actual.kind == TypeKind::Unknown {
            return self.kind == TypeKind::Any && self.modifiers == TypeModifiers::default();
        }

        // Nilability is a modifier, so it is read off the type before the kind
        // comparison: `T?` is `T` plus the promise that nil is also allowed. The
        // core types carry neither the nil member nor the modifier, and the two
        // flags say whether nil was one of the values each side could be.
        let (expected_core, expected_nil) = self.strip_nilability();
        let (actual_core, actual_nil) = actual.strip_nilability();

        // A value that may be nil does not fit where nil is refused. `any` and
        // `unknown` remain the escape hatches and are handled by the match below.
        if actual_nil && !expected_nil && !matches!(self.kind, TypeKind::Any | TypeKind::Unknown) {
            return false;
        }

        // The actual type was only nil: it fits exactly when nil is allowed.
        if actual_core.kind == TypeKind::Never {
            return expected_nil || matches!(self.kind, TypeKind::Any | TypeKind::Unknown);
        }

        for mark in &self.modifiers.marks {
            match mark {
                TypeMark::Pattern(expected) => {
                    let actual_predicate = actual.modifiers.marks.iter().find_map(|mark| {
                        if let TypeMark::Pattern(predicate) = mark {
                            Some(predicate)
                        } else {
                            None
                        }
                    });
                    match actual_predicate {
                        Some(predicate) if Pred::accepts(expected, predicate) => {}
                        Some(_) => return false,
                        None => match &actual.kind {
                            TypeKind::Literal(value) => {
                                if !(Pattern {
                                    base: expected_kind.clone(),
                                    pred: expected.clone(),
                                })
                                .check(value)
                                {
                                    return false;
                                }
                            }
                            _ => return false,
                        },
                    }
                }
                TypeMark::Label(expected) => {
                    if !actual
                        .modifiers
                        .marks
                        .iter()
                        .any(|mark| matches!(mark, TypeMark::Label(actual) if actual == expected))
                    {
                        return false;
                    }
                }
            }
        }

        if let Some(required) = self.modifiers.immutability {
            match (required, actual.modifiers.immutability) {
                (Immutability::Mutable, Some(Immutability::Shallow | Immutability::Deep))
                | (Immutability::Deep, Some(Immutability::Shallow)) => return false,
                _ => {}
            }
        }

        match (&expected_core.kind, &actual_core.kind) {
            (TypeKind::Any, _) => true,
            (TypeKind::Unknown, _) => true,
            (TypeKind::Never, _) => false,
            (_, TypeKind::Any | TypeKind::Never) => true,

            (_, TypeKind::Union(actual_members)) => actual_members
                .iter()
                .all(|member| expected_core.accepts(member)),
            (TypeKind::Function(None), TypeKind::Function(_)) => true,
            (TypeKind::Function(Some(_)), TypeKind::Function(None)) => false,
            (TypeKind::Function(Some(expected)), TypeKind::Function(Some(actual))) => {
                expected.accepts(actual)
            }
            (TypeKind::Int, TypeKind::Literal(ConstValue::Int(_)))
            | (TypeKind::String, TypeKind::Literal(ConstValue::String(_)))
            | (TypeKind::Bool, TypeKind::Literal(ConstValue::Bool(_)))
            | (TypeKind::Nil, TypeKind::Literal(ConstValue::Nil)) => true,
            (TypeKind::Float, TypeKind::Int | TypeKind::Float)
            | (TypeKind::Float, TypeKind::Literal(ConstValue::Float(_) | ConstValue::Int(_))) => {
                true
            }
            (TypeKind::Array(expected), TypeKind::Array(actual)) => match (expected, actual) {
                (None, _) => true,
                (Some(_), None) => false,
                (Some(expected), Some(actual)) => expected.accepts(actual),
            },
            (TypeKind::Array(expected), TypeKind::Tuple(items, rest)) => {
                let accepts = |item: &DukaType<NoExt>| {
                    expected.as_deref().is_none_or(|inner| inner.accepts(item))
                };
                items.iter().all(accepts) && rest.as_deref().is_none_or(accepts)
            }
            (TypeKind::Table(k, v, mt), TypeKind::Table(ak, av, amt)) => {
                let keys_fit = match (k.as_deref(), ak.as_deref()) {
                    (None, _) => true,
                    (Some(_), None) => false,
                    (Some(expected), Some(actual)) => expected.accepts(actual),
                };
                let values_fit = match (v.as_deref(), av.as_deref()) {
                    (None, _) => true,
                    (Some(_), None) => false,
                    (Some(expected), Some(actual)) => expected.accepts(actual),
                };
                let metatable_fits = match (mt.as_deref(), amt.as_deref()) {
                    (None, _) => true,
                    (Some(expected), Some(actual)) => expected == actual,
                    (Some(_), None) => false,
                };
                keys_fit && values_fit && metatable_fits
            }
            (TypeKind::Table(k, v, _), TypeKind::Object { .. }) => {
                k.as_deref().is_none_or(|ty| ty.kind == TypeKind::Any)
                    && v.as_deref().is_none_or(|ty| ty.kind == TypeKind::Any)
            }
            (TypeKind::Table(k, v, _), TypeKind::Record(..)) => {
                k.as_deref()
                    .is_none_or(|ty| ty.accepts(&DukaType::new(TypeKind::String)))
                    && v.as_deref().is_none_or(|ty| ty.kind == TypeKind::Any)
            }
            (TypeKind::Param(expected), TypeKind::Param(actual)) => expected == actual,
            (TypeKind::Var(expected), TypeKind::Var(actual)) => expected == actual,
            (TypeKind::Literal(expected), TypeKind::Literal(actual)) => expected == actual,
            // A constant aggregate is one value, so it fits a structural type
            // when each of its parts does. The other direction is not true:
            // a shape does not pin down a particular table.
            (TypeKind::Record(fields, _), TypeKind::Literal(ConstValue::Table(entries))) => {
                fields.iter().all(|(key, ty)| {
                    entries
                        .iter()
                        .find(|(k, _)| k == key)
                        .is_some_and(|(_, v)| ty.accepts(&v.type_of()))
                })
            }
            (TypeKind::Table(k, v, _), TypeKind::Literal(ConstValue::Table(entries))) => {
                entries.iter().all(|(key, value)| {
                    k.as_deref().is_none_or(|ty| ty.accepts(&key.type_of()))
                        && v.as_deref().is_none_or(|ty| ty.accepts(&value.type_of()))
                })
            }
            (TypeKind::Array(inner), TypeKind::Literal(ConstValue::Array(items))) => inner
                .as_deref()
                .is_none_or(|ty| items.iter().all(|item| ty.accepts(&item.type_of()))),
            (TypeKind::Tuple(items, rest), TypeKind::Literal(ConstValue::Array(values))) => {
                items
                    .iter()
                    .zip(values.iter())
                    .all(|(ty, value)| ty.accepts(&value.type_of()))
                    && rest.as_deref().is_none_or(|ty| {
                        values
                            .get(items.len()..)
                            .is_none_or(|tail| tail.iter().all(|v| ty.accepts(&v.type_of())))
                    })
            }
            (
                TypeKind::Object {
                    id,
                    base,
                    args,
                    module,
                    ..
                },
                TypeKind::Object {
                    id: actual_id,
                    base: actual_base,
                    args: actual_args,
                    module: actual_module,
                    ..
                },
            ) => {
                if module == actual_module && id == actual_id {
                    args.iter()
                        .zip(actual_args.iter())
                        .all(|(expected, actual)| {
                            expected.is_top() || actual.is_top() || expected.accepts(actual)
                        })
                } else if module == actual_module {
                    matches!(actual_base, Some(base_id) if base_id == id)
                        || matches!(base, Some(base_id) if base_id == actual_id)
                } else {
                    false
                }
            }
            (
                TypeKind::Enum {
                    id,
                    args,
                    module,
                    variant,
                    ..
                },
                TypeKind::Enum {
                    id: actual_id,
                    args: actual_args,
                    module: actual_module,
                    variant: actual_variant,
                    ..
                },
            ) => {
                module == actual_module
                    && id == actual_id
                    && variant
                        .as_ref()
                        .is_none_or(|variant| actual_variant.as_ref() == Some(variant))
                    && args
                        .iter()
                        .zip(actual_args.iter())
                        .all(|(expected, actual)| {
                            expected.is_top() || actual.is_top() || expected.accepts(actual)
                        })
            }
            (TypeKind::Record(fields, _), TypeKind::Record(actual_fields, _)) => {
                fields.iter().all(|(key, expected)| {
                    actual_fields
                        .iter()
                        .find(|(actual_key, _)| actual_key == key)
                        .is_some_and(|(_, actual)| expected.accepts(actual))
                        || expected.accepts(&DukaType::new(TypeKind::Nil))
                })
            }
            (TypeKind::Record(fields, _), TypeKind::Table(..)) if fields.is_empty() => true,
            (TypeKind::Tuple(expected_items, _), TypeKind::Array(Some(inner))) => {
                let members = match &inner.kind {
                    TypeKind::Union(members) => members.as_ref(),
                    _ => std::slice::from_ref(inner.as_ref()),
                };
                members
                    .iter()
                    .all(|member| expected_items.iter().any(|item| item.accepts(member)))
            }
            (TypeKind::Tuple(..), TypeKind::Array(None)) => true,
            (
                TypeKind::Tuple(expected_items, expected_rest),
                TypeKind::Tuple(actual_items, actual_rest),
            ) => {
                let prefix = expected_items.len() <= actual_items.len()
                    && expected_items
                        .iter()
                        .zip(actual_items)
                        .all(|(expected, actual)| expected.accepts(actual));
                let tail = match expected_rest {
                    None => actual_items.len() == expected_items.len() && actual_rest.is_none(),
                    Some(expected) => {
                        actual_items
                            .iter()
                            .skip(expected_items.len())
                            .all(|actual| expected.accepts(actual))
                            && actual_rest
                                .as_deref()
                                .is_none_or(|actual| expected.accepts(actual))
                    }
                };
                prefix && tail
            }
            (TypeKind::Coroutine, TypeKind::Coroutine) => true,
            (
                TypeKind::UserData { name, .. },
                TypeKind::UserData {
                    name: actual_name, ..
                },
            ) => name.is_empty() || name == actual_name,
            (TypeKind::Union(expected), _) => expected
                .iter()
                .any(|candidate| candidate.accepts(&actual_core)),
            (TypeKind::Recursive(expected), _) => rec_bisim(
                expected,
                &actual_core,
                &mut std::collections::HashSet::new(),
            ),
            _ => expected_core.kind == actual_core.kind,
        }
    }

    pub fn is_top(&self) -> bool {
        self.modifiers == TypeModifiers::default()
            && matches!(self.kind, TypeKind::Any | TypeKind::Unknown)
    }
}

/// Rewrites the named parameters of a signature into bound `Var` indices.
pub fn to_vars(t: &Type, names: &[&str]) -> Type {
    map_type(t, &mut |leaf| match &leaf.kind {
        TypeKind::Param(name) => names
            .iter()
            .position(|n| *n == &**name)
            .map(|index| Type::Var(index).into()),
        _ => None,
    })
}

pub fn map_type(t: &Type, f: &mut impl FnMut(&Type) -> Option<Type>) -> Type {
    if let Some(mut replaced) = f(t) {
        // A replacement names the new core, not a new set of modifiers: `C?`
        // becoming a variable is still nilable, and its marks stay attached.
        if let Some(n) = t.modifiers.nilability {
            replaced.modifiers.nilability = Some(n);
        }
        if let Some(i) = t.modifiers.immutability {
            replaced.modifiers.immutability = Some(i);
        }
        for mark in &t.modifiers.marks {
            replaced.modifiers.push_mark(mark.clone());
        }
        return replaced;
    }
    let kind = match &t.kind {
        TypeKind::Union(items) => TypeKind::Union(items.iter().map(|x| map_type(x, f)).collect()),
        TypeKind::Tuple(items, rest) => TypeKind::Tuple(
            items.iter().map(|x| map_type(x, f)).collect(),
            rest.as_deref().map(|x| Box::new(map_type(x, f))),
        ),
        TypeKind::Array(inner) => {
            TypeKind::Array(inner.as_deref().map(|x| Box::new(map_type(x, f))))
        }
        TypeKind::Table(k, v, mt) => TypeKind::Table(
            k.as_deref().map(|x| Box::new(map_type(x, f))),
            v.as_deref().map(|x| Box::new(map_type(x, f))),
            mt.as_deref().map(|x| Box::new(map_type(x, f))),
        ),
        TypeKind::Record(fields, mt) => TypeKind::Record(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), Box::new(map_type(v, f))))
                .collect(),
            mt.as_deref().map(|x| Box::new(map_type(x, f))),
        ),
        TypeKind::Function(Some(ft)) => TypeKind::Function(Some(FunctionType {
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
                    behavior: v.behavior,
                    mode: v.mode,
                })
                .collect(),
            decl: ft.decl.clone(),
            effects: ft.effects,
        })),
        TypeKind::Recursive(inner) => TypeKind::Recursive(Box::new(map_type(inner, f))),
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
            args: args.iter().map(|x| map_type(x, f)).collect(),
            module: module.clone(),
            mt: mt.as_deref().map(|x| Box::new(map_type(x, f))),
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
            args: args.iter().map(|x| map_type(x, f)).collect(),
            module: module.clone(),
            variant: variant.clone(),
        },
        TypeKind::UserData { name, mt } => TypeKind::UserData {
            name: name.clone(),
            mt: mt.as_deref().map(|x| Box::new(map_type(x, f))),
        },
        other => other.clone(),
    };
    DukaType {
        kind,
        modifiers: t.modifiers.clone(),
    }
}
pub type ObjectId = usize;
pub type EnumId = usize;

/// A label a type carries.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TypeWithLabel {
    pub base: Option<Type>,
    pub label: Label,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Label {
    /// A dimension: a free abelian group over symbols, so `m * s` is `m·s`.
    Unit(Unit),
    /// A name with no algebra behind it: `UserId * UserId` is an error.
    Nominal(Nominal),
}

/// The exponent vector of a unit label, normalized: sorted by symbol, one entry
/// per symbol, no zero exponents. The empty vector is dimensionless, which is
/// the same type as carrying no label at all.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct Unit(pub Box<[(Box<str>, i32)]>);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct Nominal(pub Box<str>);

impl Display for Nominal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl<L: Clone> DukaType<L> {
    pub fn is_enum(&self) -> bool {
        matches!(self.kind, TypeKind::Enum { .. })
    }

    pub fn literal_value(&self) -> Option<&ConstValue> {
        match &self.kind {
            TypeKind::Literal(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_tuple(&self) -> Option<(&[Self], Option<&Self>)> {
        match &self.kind {
            TypeKind::Tuple(items, rest) => Some((items, rest.as_deref())),
            _ => None,
        }
    }

    pub fn as_record(&self) -> Option<(&[(ConstValue, Box<Self>)], Option<&Self>)> {
        match &self.kind {
            TypeKind::Record(fields, mt) => Some((fields, mt.as_deref())),
            _ => None,
        }
    }

    pub fn as_union(&self) -> Option<&[Self]> {
        match &self.kind {
            TypeKind::Union(members) => Some(members),
            _ => None,
        }
    }

    /// The one unit label a type may carry. Nominal labels do not count, and
    /// several of them can coexist with the unit.
    pub fn unit_mark(&self) -> Option<Unit> {
        self.modifiers.marks.iter().find_map(|mark| match mark {
            TypeMark::Label(Label::Unit(unit)) => Some(unit.clone()),
            _ => None,
        })
    }

    /// Every nominal label, in declaration order. A type may carry several.
    pub fn nominal_marks(&self) -> impl Iterator<Item = &Nominal> {
        self.modifiers.marks.iter().filter_map(|mark| match mark {
            TypeMark::Label(Label::Nominal(name)) => Some(name),
            _ => None,
        })
    }

    /// Every label a type carries, unit and nominal alike, in declaration
    /// order. Reading or rebuilding the whole set is what keeps several
    /// nominal labels from being dropped one at a time.
    pub fn labels(&self) -> Vec<Label> {
        self.modifiers
            .marks
            .iter()
            .filter_map(|mark| match mark {
                TypeMark::Label(label) => Some(label.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn pattern_mark(&self) -> Option<Pred> {
        self.modifiers.marks.iter().find_map(|mark| match mark {
            TypeMark::Pattern(pred) => Some(pred.clone()),
            _ => None,
        })
    }

    pub fn is_numeric(&self) -> bool {
        match &self.kind {
            TypeKind::Int
            | TypeKind::Float
            | TypeKind::Literal(ConstValue::Int(_))
            | TypeKind::Literal(ConstValue::Float(_)) => true,
            TypeKind::Union(items) => items.iter().all(Self::is_numeric),
            _ => false,
        }
    }

    pub fn structural_base(&self) -> Self {
        match &self.kind {
            TypeKind::Union(items) => {
                let members = items.iter().map(Self::structural_base).collect::<Vec<_>>();
                Self::new(TypeKind::Union(members.into_boxed_slice()))
            }
            _ => {
                let mut ty = self.clone();
                ty.modifiers = TypeModifiers::default();
                ty
            }
        }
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

    /// tuple-like
    Quant(Quant, Box<Pred>),
    // record-like
    Member(Box<str>),
    NotMember(Box<str>),
    Field(Box<str>, Box<Pred>),

    // 连接
    All(Box<[Pred]>),
    Any(Box<[Pred]>),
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
            (a, b) => Self::combine(vec![a, b], true),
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
            (a, b) => Self::combine(vec![a, b], false),
        }
    }

    /// A conjunction or disjunction of parts of different families.
    ///
    /// The same combinator is flattened and duplicates are dropped, and the
    /// parts are ordered so that the two ways of writing one set compare equal
    /// -- `a & b` and `b & a` are the same constraint.
    fn combine(parts: Vec<Pred>, all: bool) -> Self {
        let mut flat: Vec<Pred> = vec![];
        for part in parts {
            match (all, part) {
                (true, Self::All(inner)) | (false, Self::Any(inner)) => {
                    flat.extend(inner.into_vec())
                }
                (_, part) => flat.push(part),
            }
        }
        flat.sort_by_key(|p| p.to_string());
        flat.dedup();
        match flat.len() {
            0 => Self::All([].into()),
            1 => flat.pop().unwrap(),
            _ => {
                if all {
                    Self::All(flat.into())
                } else {
                    Self::Any(flat.into())
                }
            }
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
            // De Morgan, so a negation stays a predicate rather than a wrapper.
            Self::All(parts) => Self::Any(parts.into_vec().into_iter().map(Self::not).collect()),
            Self::Any(parts) => Self::All(parts.into_vec().into_iter().map(Self::not).collect()),
            Self::Member(m) => Self::NotMember(m),
            Self::NotMember(m) => Self::Member(m),
            // `not (has a and a > 5)` is `not has a or not a > 5`.
            Self::Field(m, p) => Self::Any(
                [
                    Self::NotMember(m.clone()),
                    Self::Field(m, Box::new(p.not())),
                ]
                .into(),
            ),
        }
    }

    pub fn accepts(&self, other: &Pred) -> bool {
        match (self, other) {
            // `self` is the wider set. A conjunction is accepted by every part
            // accepting the other; a disjunction by one part accepting it.
            (Self::All(parts), _) => parts.iter().all(|p| p.accepts(other)),
            (Self::Any(parts), _) => parts.iter().any(|p| p.accepts(other)),
            (_, Self::All(parts)) => parts.iter().all(|p| self.accepts(p)),
            (_, Self::Any(parts)) => parts.iter().all(|p| self.accepts(p)),
            // A member claim is accepted by the same claim, or by a field
            // claim about it (a field that must be there and satisfy something
            // does say the member is there). A field claim needs both sides.
            (Self::Member(m), Self::Member(n)) => m == n,
            (Self::Member(m), Self::Field(n, _)) => m == n,
            (Self::NotMember(m), Self::NotMember(n)) => m == n,
            (Self::Field(m, p), Self::Field(n, q)) => m == n && p.accepts(q),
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
            (Self::All(parts), _) => parts.iter().all(|p| p.holds(value)),
            (Self::Any(parts), _) => parts.iter().any(|p| p.holds(value)),
            // A constant table has members, so a structural claim can be
            // answered here as well as against a type by `accepts_value`.
            (Self::Member(name), ConstValue::Table(entries)) => entries.iter().any(|(k, _)| {
                k == &ConstValue::String(name.as_bytes().to_vec().into_boxed_slice())
            }),
            (Self::NotMember(name), ConstValue::Table(entries)) => !entries.iter().any(|(k, _)| {
                k == &ConstValue::String(name.as_bytes().to_vec().into_boxed_slice())
            }),
            (Self::Field(name, pred), ConstValue::Table(entries)) => entries
                .iter()
                .find(|(k, _)| {
                    k == &ConstValue::String(name.as_bytes().to_vec().into_boxed_slice())
                })
                .is_some_and(|(_, v)| pred.holds(v)),
            (Self::Member(_) | Self::NotMember(_) | Self::Field(..), _) => false,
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
                Quant::ForAll => write!(f, "∀({p})"),
                Quant::Exists => write!(f, "∃({p})"),
            },
            Pred::All(parts) => write!(f, "{}", join_pred(parts, " ∧ ")),
            Pred::Any(parts) => write!(f, "{}", join_pred(parts, " ∨ ")),
            Pred::Member(name) => write!(f, "member(\"{name}\")"),
            Pred::NotMember(name) => write!(f, "not member(\"{name}\")"),
            Pred::Field(name, inner) => write!(f, "field(\"{name}\", {inner})"),
        }
    }
}

fn join_pred(parts: &[Pred], sep: &str) -> String {
    parts
        .iter()
        .map(|p| match p {
            Pred::All(_) | Pred::Any(_) => format!("({p})"),
            _ => p.to_string(),
        })
        .collect::<Vec<_>>()
        .join(sep)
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

    /// The set this predicate accepts, as [`NumSet`] keeps it: ranges are open
    /// at both written ends, and single values are exact points. A reader that
    /// wants to test a value elsewhere -- the language server, a generated
    /// runtime check -- reads the set from here rather than re-deriving it.
    pub fn members(&self) -> (Vec<(Option<N>, Option<N>)>, Vec<N>) {
        let set = self.satisfying_set();
        (set.ranges, set.singles)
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
            TextPred::Regex(source) => match regex::compile(source) {
                Ok(compiled) => {
                    regex::match_str(&compiled, s).is_some_and(|m| m.start == 0 && m.end == s.len())
                }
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

impl Unit {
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
            fn parse(mut self) -> Result<Unit, String> {
                let items = self.expr()?;
                if self.next().is_some() {
                    return Err("Invalid input at the tail of unit".to_owned());
                }
                Ok(Unit::from_vec(items))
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

    pub fn from_vec(mut items: Vec<(Box<str>, i32)>) -> Self {
        items.sort_by(|a, b| a.0.cmp(&b.0));
        let mut out: Vec<(Box<str>, i32)> = Vec::with_capacity(items.len());
        for (name, exp) in items {
            match out.last_mut() {
                Some(last) if last.0 == name => last.1 += exp,
                _ => out.push((name, exp)),
            }
        }
        out.retain(|(_, exp)| *exp != 0);
        Unit(out.into_boxed_slice())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn mul(&self, other: &Self) -> Self {
        let mut items: Vec<(Box<str>, i32)> = self.0.to_vec();
        items.extend(other.0.iter().cloned());
        Self::from_vec(items)
    }

    pub fn div(&self, other: &Self) -> Self {
        let mut items: Vec<(Box<str>, i32)> = self.0.to_vec();
        items.extend(other.0.iter().map(|(name, exp)| (name.clone(), -exp)));
        Self::from_vec(items)
    }

    pub fn pow(&self, n: i32) -> Self {
        Self::from_vec(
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

impl Display for Unit {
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
    map_type(ty, &mut |node| match &node.kind {
        TypeKind::Param(name) if &**name == SELF_MARKER => Some(self_ty.clone()),
        TypeKind::Recursive(_) => Some(node.clone()),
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
/// rewrite. A `Require` is a concept that has to hold; a `Match` also binds the
/// concept's successful outputs to a pattern.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FnWhere {
    Bound(Box<str>, TypeExpr),
    Bind(TypeDestructuring, TypeExpr),
    Require(TypeExpr),
    Match(TypeDestructuring, TypeExpr),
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
            FnWhere::Require(e) => write!(f, "require {e}"),
            FnWhere::Match(names, e) => write!(f, "match {names} = {e}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FnTypeParam {
    pub name: TypeName,
    pub bound: Option<TypeExpr>,
    pub default: Option<TypeExpr>,
    pub mode: TypeVarMode,
    pub behavior: TypeVarBehavior,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FnReturn {
    pub tys: Box<[TypeExpr]>,
    pub var_arg: bool,
    pub var_arg_bind: Option<Box<str>>,
    pub ensure: Option<TypeExpr>,
    pub concept: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FnDecl {
    pub params: Box<[FnTypeParam]>,
    pub wheres: Box<[FnWhere]>,
    pub ensure: Option<TypeExpr>,
    pub returns: Option<FnReturn>,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy, Default, Serialize, Deserialize, Hash)]
pub enum TypeVarBehavior {
    #[default]
    Default,
    /// <const T>
    Const,
    /// <in T>
    In,
    /// <out T>
    Out,
    /// <reified T>: the type is available at runtime, carried beside the
    /// arguments as a compile-time dictionary.
    Reified,
}

impl Display for TypeVarBehavior {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TypeVarBehavior::Default => write!(f, ""),
            TypeVarBehavior::Const => write!(f, "const "),
            TypeVarBehavior::In => write!(f, "in "),
            TypeVarBehavior::Out => write!(f, "out "),
            TypeVarBehavior::Reified => write!(f, "reified "),
        }
    }
}

/// This type parameter can be a fixed one, var_arg (many)
#[derive(Debug, PartialEq, Eq, Clone, Copy, Default, Serialize, Deserialize, Hash)]
pub enum TypeVarMode {
    /// One type, `T`.
    #[default]
    Fixed,
    /// A list of types, `...Ts`.
    Pack,
}

impl Display for TypeVarMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Fixed => write!(f, ""),
            Self::Pack => write!(f, "..."),
        }
    }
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
    pub behavior: TypeVarBehavior,
    /// `...Ts`: the variable takes the rest of the type arguments as a list
    pub mode: TypeVarMode,
}

impl Display for TypeVar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", self.mode, self.behavior)?;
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
    if narrower
        .modifiers
        .marks
        .iter()
        .any(|mark| matches!(mark, TypeMark::Label(_) | TypeMark::Pattern(_)))
    {
        return false;
    }
    matches!(
        &wider.kind,
        TypeKind::Any
            | TypeKind::Unknown
            | TypeKind::Never
            | TypeKind::Int
            | TypeKind::Float
            | TypeKind::String
            | TypeKind::Bool
            | TypeKind::Nil
    ) || matches!(&narrower.kind, TypeKind::Literal(_))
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
            map_type(t, &mut |leaf| match &leaf.kind {
                TypeKind::Var(i) => self.type_vars.get(*i).map(|v| Type::Param(v.name.clone())),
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
                    behavior: v.behavior,
                    mode: v.mode,
                })
                .collect(),
            ..self.clone()
        }
    }

    /// The two signatures with every written type-parameter name replaced by
    /// its index, so `fn<A>(x: A): A` and `fn<B>(x: B): B` compare alike.
    fn normalized(&self) -> FunctionType {
        let names: HashMap<&str, usize> = self
            .type_vars
            .iter()
            .enumerate()
            .map(|(i, v)| (v.name.as_ref(), i))
            .collect();
        let rename = |t: &Type| {
            map_type(t, &mut |leaf| match &leaf.kind {
                TypeKind::Param(name) => names.get(name.as_ref()).map(|i| Type::Var(*i)),
                _ => None,
            })
        };
        FunctionType {
            params: self.params.iter().map(rename).collect(),
            returns: self.returns.iter().map(rename).collect(),
            return_var_arg: self.return_var_arg.as_deref().map(|t| Box::new(rename(t))),
            type_vars: self
                .type_vars
                .iter()
                .map(|v| TypeVar {
                    name: v.name.clone(),
                    bound: v.bound.as_deref().map(|b| Box::new(rename(b))),
                    default: v.default.as_deref().map(|d| Box::new(rename(d))),
                    behavior: v.behavior,
                    mode: v.mode,
                })
                .collect(),
            ..self.clone()
        }
    }

    /// Whether a variable occurs anywhere under a type.
    fn mentions(ty: &Type, index: usize) -> bool {
        let mut found = false;
        map_type(ty, &mut |leaf| {
            if matches!(&leaf.kind, TypeKind::Var(i) if *i == index) {
                found = true;
            }
            None
        });
        found
    }

    /// `out T` may only flow out (returns), `in T` only in (parameters). A bare
    /// or const parameter has no position restriction.
    fn variance_positions_ok(&self) -> bool {
        let ft = self.normalized();
        ft.type_vars
            .iter()
            .enumerate()
            .all(|(i, v)| match v.behavior {
                TypeVarBehavior::Out => {
                    ft.params.iter().all(|p| !Self::mentions(p, i))
                        && ft
                            .return_var_arg
                            .as_deref()
                            .is_none_or(|t| !Self::mentions(t, i))
                }
                TypeVarBehavior::In => {
                    ft.returns.iter().all(|r| !Self::mentions(r, i))
                        && ft
                            .return_var_arg
                            .as_deref()
                            .is_none_or(|t| !Self::mentions(t, i))
                }
                TypeVarBehavior::Const | TypeVarBehavior::Default | TypeVarBehavior::Reified => {
                    true
                }
            })
    }

    /// A more permissive annotation can stand where a less permissive one is
    /// wanted; `const` is only an inference hint and never blocks compatibility.
    fn behavior_compatible(want: TypeVarBehavior, have: TypeVarBehavior) -> bool {
        if want == TypeVarBehavior::Const || have == TypeVarBehavior::Const {
            return true;
        }
        match want {
            TypeVarBehavior::Const | TypeVarBehavior::Default => true,
            TypeVarBehavior::Out => have == TypeVarBehavior::Out,
            TypeVarBehavior::In => have == TypeVarBehavior::In,
            // What is available at runtime is part of the signature: a
            // reified parameter cannot stand for a plain one.
            TypeVarBehavior::Reified => have == TypeVarBehavior::Reified,
        }
    }

    /// Same variables, same variance, and bounds compared in the wanted
    /// direction.
    fn type_vars_match(&self, other: &FunctionType) -> bool {
        if self.type_vars.len() != other.type_vars.len() {
            return false;
        }
        self.type_vars
            .iter()
            .zip(other.type_vars.iter())
            .all(|(want, have)| {
                if want.mode != have.mode
                    || !Self::behavior_compatible(want.behavior, have.behavior)
                {
                    return false;
                }
                match (&want.bound, &have.bound) {
                    (None, _) => true,
                    (Some(_), None) => false,
                    (Some(want_bound), Some(have_bound)) => match want.behavior {
                        TypeVarBehavior::In => have_bound.accepts(want_bound),
                        TypeVarBehavior::Out => want_bound.accepts(have_bound),
                        TypeVarBehavior::Const
                        | TypeVarBehavior::Default
                        | TypeVarBehavior::Reified => want_bound == have_bound,
                    },
                }
            })
    }

    pub fn accepts(&self, other: &FunctionType) -> bool {
        if !self.variance_positions_ok() || !other.variance_positions_ok() {
            return false;
        }
        let (want, have) = (self.normalized(), other.normalized());
        // the pre-strict direction on parameters: the wanted signature's
        // parameter types take the given one's, which reads the pair the wrong
        // way round but is what `strict: false` asks for
        want.params
            .iter()
            .zip(have.params.iter())
            .all(|(a, b)| a.accepts(b))
            && want.returns_match(&have)
            && want.effects_match(&have)
            && want.type_vars_match(&have)
    }

    /// The direction a call runs in: a signature can stand where another is
    /// wanted when it takes every argument the wanted one could be given, so
    /// the *given* signature's parameters have to accept the *wanted* one's.
    /// Returns keep their ordinary direction -- what comes back flows out.
    pub fn accepts_strict(&self, other: &FunctionType) -> bool {
        if !self.variance_positions_ok() || !other.variance_positions_ok() {
            return false;
        }
        let (want, have) = (self.normalized(), other.normalized());
        have.params
            .iter()
            .zip(want.params.iter())
            .all(|(given, wanted)| given.accepts(wanted))
            && want.returns_match(&have)
            && want.effects_match(&have)
            && want.type_vars_match(&have)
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

fn render_duka_table<L: Display + PartialEq>(
    fields: &[(ConstValue, Box<DukaType<L>>)],
    depth: usize,
) -> String {
    let pad = "    ".repeat(depth + 1);
    let close = "    ".repeat(depth);
    let body = fields
        .iter()
        .map(|(key, value)| {
            let key = match key {
                ConstValue::String(s) => String::from_utf8_lossy(s).into_owned(),
                other => other.to_string(),
            };
            format!("{pad}{key}: {}", render_duka_at(value, depth + 1))
        })
        .collect::<Vec<_>>()
        .join(",\n");
    format!("{{\n{body}\n{close}}}")
}

fn render_duka_at<L: Display + PartialEq>(ty: &DukaType<L>, depth: usize) -> String {
    match &ty.kind {
        TypeKind::Record(fields, _) => render_duka_table(fields, depth),
        _ => ty.to_string(),
    }
}

fn with_duka_mt<L: Display + PartialEq>(rendered: String, mt: &Option<Box<DukaType<L>>>) -> String {
    match mt {
        Some(mt) => format!("{rendered} + metatable {mt}"),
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
        TypeKind::Table(k, v, mt) => with_duka_mt(
            if k.is_none() && v.is_none() {
                ctype::TAB.to_owned()
            } else {
                format!(
                    "{}<{}, {}>",
                    ctype::TAB,
                    k.as_deref()
                        .map(ToString::to_string)
                        .unwrap_or_else(|| ctype::ANY.to_owned()),
                    v.as_deref()
                        .map(ToString::to_string)
                        .unwrap_or_else(|| ctype::ANY.to_owned())
                )
            },
            mt,
        ),
        TypeKind::Object { name, args, mt, .. } => with_duka_mt(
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
            },
            mt,
        ),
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
        TypeKind::UserData { name, mt } => with_duka_mt(
            if name.is_empty() {
                ctype::USERDATA.to_owned()
            } else {
                format!("{} {name}", ctype::USERDATA)
            },
            mt,
        ),
        TypeKind::Param(name) => rec_name(name).to_string(),
        TypeKind::Var(index) => format!("?{index}"),
        // A string literal type is written with quotes in the language, and a
        // hover should show what the reader would have to write.
        TypeKind::Literal(ConstValue::String(s)) => {
            format!("\"{}\"", String::from_utf8_lossy(s))
        }
        TypeKind::Literal(value) => value.to_string(),
        TypeKind::Tuple(items, rest) => {
            let mut parts = items.iter().map(ToString::to_string).collect::<Vec<_>>();
            if let Some(rest) = rest {
                parts.push(
                    if rest.kind == TypeKind::Any && rest.modifiers == TypeModifiers::default() {
                        "...".to_owned()
                    } else {
                        format!("...{rest}")
                    },
                );
            }
            format!("[{}]", parts.join(", "))
        }
        TypeKind::Record(fields, mt) => with_duka_mt(render_duka_table(fields, 0), mt),
        TypeKind::Recursive(inner) if matches!(inner.kind, TypeKind::Record(..)) => {
            inner.to_string()
        }
        TypeKind::Recursive(inner) => format!("(recursive) {inner}"),
        TypeKind::Union(items) => {
            let render = |item: &DukaType<L>| {
                if matches!(item.kind, TypeKind::Function(..) | TypeKind::Union(..))
                    || item
                        .modifiers
                        .marks
                        .iter()
                        .any(|mark| matches!(mark, TypeMark::Label(_)))
                {
                    format!("({item})")
                } else {
                    item.to_string()
                }
            };
            let rest: Vec<_> = items
                .iter()
                .filter(|item| item.kind != TypeKind::Nil)
                .collect();
            if rest.len() == 1 && rest.len() < items.len() {
                format!("{}?", render(rest[0]))
            } else {
                items.iter().map(render).collect::<Vec<_>>().join(" | ")
            }
        }
        TypeKind::Any => ctype::ANY.to_owned(),
        TypeKind::Unknown => ctype::UNK.to_owned(),
        TypeKind::Never => ctype::NEV.to_owned(),
        TypeKind::Ext(ext) => ext.to_string(),
    }
}

/// Check a quantified predicate against a container written as a literal. A
/// non-literal container carries no element values to inspect, so it is
/// trusted the way a scalar pattern trusts a non-literal value.
/// Whether the type says so little about its shape that a member claim cannot
/// be refused: `any` and an open table may have any member.
fn shape_open(t: &Type) -> bool {
    matches!(
        t.kind,
        TypeKind::Any | TypeKind::Unknown | TypeKind::Table(..)
    )
}

fn quant_holds(q: Quant, inner: &Pred, actual: &Type) -> bool {
    let TypeKind::Tuple(items, _) = &actual.kind else {
        return true;
    };
    let mut unknown = false;
    let mut any_satisfies = false;
    for item in items {
        match &item.kind {
            TypeKind::Literal(cv) if inner.holds(cv) => any_satisfies = true,
            TypeKind::Literal(_) if q == Quant::ForAll => return false,
            TypeKind::Literal(_) => {}
            _ => unknown = true,
        }
    }
    match q {
        Quant::ForAll => true,
        Quant::Exists => any_satisfies || unknown,
    }
}

impl Type {
    pub fn modifiers(&self) -> Option<&TypeModifiers> {
        (!self.modifiers.eq(&TypeModifiers::default())).then_some(&self.modifiers)
    }

    pub fn is_readonly(&self) -> Option<Immutability> {
        self.modifiers
            .immutability
            .filter(|kind| matches!(kind, Immutability::Shallow | Immutability::Deep))
    }

    #[inline]
    pub fn base(&self) -> &Type {
        self
    }

    #[inline(always)]
    pub fn is_branded(&self) -> bool {
        self.modifiers
            .marks
            .iter()
            .any(|mark| matches!(mark, TypeMark::Label(_)))
    }

    /// The type a `rec` alias wraps, if this is one.
    ///
    /// A recursive type is read through this rather than by matching the
    /// variant where all the caller wants is what it stands for.
    #[inline]
    pub fn rec_inner(&self) -> Option<&Type> {
        match &self.kind {
            TypeKind::Recursive(inner) => Some(inner),
            _ => None,
        }
    }
    #[inline]
    pub fn pattern(&self) -> Option<Pattern> {
        let pred = self.pattern_mark()?;
        let mut base = self.clone();
        base.modifiers
            .marks
            .retain(|mark| !matches!(mark, TypeMark::Pattern(_)));
        Some(Pattern { base, pred })
    }
    pub fn pattern_pred(&self) -> Option<&Pred> {
        self.modifiers.marks.iter().find_map(|mark| match mark {
            TypeMark::Pattern(pred) => Some(pred),
            _ => None,
        })
    }

    /// The type of a named field, if this is a record that has one.
    ///
    /// Read here rather than off the rendered text: a record renders one field
    /// per line, and taking that back apart is how a member lookup ends up wrong
    /// about a field whose type happens to contain a brace.
    pub fn field(&self, name: &str) -> Option<Type> {
        // A `Self`-recursive table is a `Rec`; a field read off it is read from
        // the table inside, with `Self` standing for the recursive type itself.
        let (base, whole) = match &self.kind {
            TypeKind::Recursive(inner) => (inner.as_ref(), self),
            _ => (self, self),
        };
        let fields = match &base.kind {
            TypeKind::Record(fields, _) => fields,
            // A userdata with a metatable carries its capabilities as fields of
            // that table; reading a member off it reads the same table.
            TypeKind::UserData { mt, .. } => match mt.as_deref().map(|mt| &mt.kind) {
                Some(TypeKind::Record(fields, _)) => fields,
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
            ctype::USERDATA => Type::UserData("".into(), None),
            _ => return None,
        })
    }
    /// Nilability is a modifier, not a union member: `nilable` attaches `?`,
    /// `nonnilable` attaches `!`, and `| nil` is the spelling that reaches
    /// `nilable` rather than a union holding a nil member.
    ///
    /// ```
    /// use duka_shared::dtype::Type;
    ///
    /// let maybe = Type::Int.nilable();
    /// assert!(maybe.is_nilable());
    /// assert!(!maybe.clone().nonnilable().is_nilable());
    /// assert_eq!(maybe.clone().nilable(), maybe); // already optional
    /// assert_eq!(Type::Int | Type::Nil, maybe);
    ///
    /// // nil stays nil: there is no non-nil value to fall back to
    /// assert_eq!(Type::Nil.nonnilable(), Type::Nil);
    /// ```
    pub fn nonnilable(mut self) -> Self {
        if matches!(self.kind, TypeKind::Nil | TypeKind::Any | TypeKind::Never) {
            return self;
        }
        self.modifiers.nilability = Some(Nilability::Nonnilable);
        self.into_vec_non_nil()
            .into_iter()
            .reduce(Type::bitor)
            .unwrap_or(Type::Any)
    }
    /// 展开为成员列表并去掉所有 nil(递归把嵌套 union 展平)
    fn into_vec_non_nil(mut self) -> Vec<Type> {
        self.modifiers.nilability = Some(Nilability::Nonnilable);
        match self.kind {
            TypeKind::Nil => vec![],
            TypeKind::Union(ts) => ts
                .into_vec()
                .into_iter()
                .flat_map(Type::into_vec_non_nil)
                .collect(),
            _ => vec![self],
        }
    }
    pub fn nilable(mut self) -> Self {
        if matches!(self.kind, TypeKind::Nil | TypeKind::Any | TypeKind::Never) {
            self.modifiers.nilability = None;
            return self;
        }
        self.modifiers.nilability = Some(Nilability::Nilable);
        self
    }

    pub fn is_nilable(&self) -> bool {
        match &self.kind {
            TypeKind::Nil => true,
            TypeKind::Union(members) => {
                matches!(self.modifiers.nilability, Some(Nilability::Nilable))
                    || members.iter().any(Type::is_nilable)
            }
            _ => matches!(self.modifiers.nilability, Some(Nilability::Nilable)),
        }
    }

    /// The type with nil folded out, and whether nil was one of its values.
    ///
    /// Nilability is a modifier, but a union may still hold a member that is
    /// nilable (or a bare `nil`, from an older spelling). This is the single
    /// place that reads all of those as the two-part answer the rest of the
    /// code wants: what is left when nil is not one of the values, and whether
    /// nil was allowed at all.
    pub fn strip_nilability(&self) -> (Type, bool) {
        let mut members = Vec::new();
        let mut nil = false;
        flatten_union_into(self.clone(), &mut members, &mut nil);
        (rebuild_members(members), nil)
    }

    pub fn has_var_arg(&self) -> bool {
        match &self.kind {
            TypeKind::Function(Some(ft)) => ft.return_var_arg.is_some(),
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
    /// Like `accepts`, but Literal members additionally compare against a
    /// compile-time constant (so `local f: Flag = "read"` works while a
    /// runtime string value is rejected).
    pub fn accepts_value(&self, actual: &Type, cv: Option<&ConstValue>) -> bool {
        if !self.is_nilable()
            && !matches!(self.kind, TypeKind::Any | TypeKind::Unknown)
            && (matches!(cv, Some(ConstValue::Nil)) || actual.is_nilable())
        {
            return false;
        }

        if let Some(pred) = self.pattern_pred() {
            let mut base = self.clone();
            base.modifiers
                .marks
                .retain(|m| !matches!(m, TypeMark::Pattern(_)));
            let pattern = Pattern {
                base: base.clone(),
                pred: pred.clone(),
            };
            if let Pred::Quant(q, inner) = pred {
                return quant_holds(*q, inner, actual);
            }
            // A structural claim is about a member, and a record type says
            // which members it has without a value having to be known.
            match pred {
                Pred::Member(name) => {
                    return actual.field(name).is_some() || shape_open(actual);
                }
                Pred::NotMember(name) => return actual.field(name).is_none(),
                Pred::Field(name, inner) => {
                    let Some(field) = actual.field(name) else {
                        return shape_open(actual);
                    };
                    let mut expected = base.clone();
                    expected
                        .modifiers
                        .push_mark(TypeMark::Pattern((**inner).clone()));
                    return expected.accepts_value(&field, None);
                }
                _ => {}
            }
            return match cv {
                Some(value) => pattern.check(value),
                None => match actual.pattern_pred() {
                    Some(other) => {
                        let mut other_base = actual.clone();
                        other_base
                            .modifiers
                            .marks
                            .retain(|m| !matches!(m, TypeMark::Pattern(_)));
                        pattern.accepts(&Pattern {
                            base: other_base,
                            pred: other.clone(),
                        })
                    }
                    None => pattern.base.accepts_value(actual, None),
                },
            };
        }

        if let Some(label) = self.modifiers.marks.iter().find_map(|mark| match mark {
            TypeMark::Label(label) => Some(label),
            _ => None,
        }) {
            let mut base = self.clone();
            base.modifiers
                .marks
                .retain(|m| !matches!(m, TypeMark::Label(_)));
            let actual_label = actual.modifiers.marks.iter().find_map(|mark| match mark {
                TypeMark::Label(label) => Some(label),
                _ => None,
            });
            return match actual_label {
                Some(other) => {
                    if label != other {
                        return false;
                    }
                    let mut actual_base = actual.clone();
                    actual_base
                        .modifiers
                        .marks
                        .retain(|m| !matches!(m, TypeMark::Label(_)));
                    base.accepts_value(&actual_base, cv)
                }
                None if actual.kind == TypeKind::Any => true,
                None => cv.is_some_and(|value| match label {
                    Label::Unit(_) => base.accepts(&Type::Literal(value.clone())),
                    Label::Nominal(_) => false,
                }),
            };
        }

        if actual.kind == TypeKind::Unknown {
            return self.kind == TypeKind::Any;
        }

        match &self.kind {
            TypeKind::Literal(lv) => match cv {
                // `nil` against a literal is answered by nilability, not by the
                // literal: the value is the absence, not `"x"`.
                Some(ConstValue::Nil) => self.is_nilable(),
                Some(cv) => lv == cv,
                // A value whose type is this literal says as much as the value
                // itself would, and a value can carry that type without being
                // written as a literal: `as_const(1)` is a call, not a literal,
                // and it is still `1`.
                None => self.accepts(actual),
            },
            TypeKind::Union(u) => match &actual.kind {
                TypeKind::Any => true,
                TypeKind::Union(u2) => u2
                    .iter()
                    .all(|i| u.contains(i) || u.iter().any(|m| m.accepts_value(i, cv))),
                _ => u.contains(actual) || u.iter().any(|m| m.accepts_value(actual, cv)),
            },
            TypeKind::Recursive(inner) => {
                let mut visited = std::collections::HashSet::new();
                rec_bisim(inner, actual, &mut visited)
            }
            _ if self.is_top() => true,
            TypeKind::Never => false,
            TypeKind::Nil => matches!(actual.kind, TypeKind::Nil | TypeKind::Any),
            _ => self.accepts(actual),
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

        match (self.kind, rhs.kind) {
            (TypeKind::Literal(ConstValue::Bool(b)), TypeKind::Literal(ConstValue::Bool(b2)))
                if b != b2 =>
            {
                Type::Bool
            }
            (TypeKind::Never, _) | (_, TypeKind::Never) => Type::Never,
            (TypeKind::Any, _) | (_, TypeKind::Any) => Type::Any,
            (TypeKind::Record(a, _), TypeKind::Record(b, _)) => {
                let mut items = HashMap::new();
                for (k, v) in a.into_iter().chain(b) {
                    if items.insert(k, v).is_some() {
                        return Type::Never;
                    }
                }
                Type::TypeTable(items.into_iter().collect(), None)
            }
            (TypeKind::Float, TypeKind::Int) | (TypeKind::Int, TypeKind::Float) => Type::Int,
            (TypeKind::Array(i1), TypeKind::Array(i2)) => match (i1, i2) {
                (None, _) | (_, None) => Type::Array(None),
                (Some(i1), Some(i2)) => Type::Array(Some(Box::new(*i1 | *i2))),
            },
            (TypeKind::Table(i1, j1, m1), TypeKind::Table(i2, j2, m2)) => Type::Table(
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
/// Flattens nested unions into one member list, folding `nil` into a flag.
///
/// A union member may itself be nilable, or a bare `nil` may still be written
/// in a union built before nilability became a modifier. Either way the answer
/// is one nil, carried by the flag rather than left as a member.
fn flatten_union_into(ty: Type, flat: &mut Vec<Type>, nil: &mut bool) {
    match ty.kind {
        TypeKind::Nil => *nil = true,
        TypeKind::Union(members) => {
            // A label written on a union applies to every member: flattening
            // must not silently drop it.
            let marks = ty.modifiers.marks.clone();
            let nonnilable = matches!(ty.modifiers.nilability, Some(Nilability::Nonnilable));
            if !nonnilable {
                *nil |= matches!(ty.modifiers.nilability, Some(Nilability::Nilable));
            }
            for member in members {
                let mut member = member;
                for mark in &marks {
                    member.modifiers.push_mark(mark.clone());
                }
                if nonnilable {
                    // an explicit `!` on a union takes nil out of every member
                    let mut ignored = false;
                    flatten_union_into(member, flat, &mut ignored);
                } else {
                    flatten_union_into(member, flat, nil);
                }
            }
        }
        _ => {
            let nilable = matches!(ty.modifiers.nilability, Some(Nilability::Nilable));
            let mut core = ty;
            if nilable {
                *nil = true;
                core.modifiers.nilability = None;
            }
            if core.kind != TypeKind::Never && !flat.contains(&core) {
                flat.push(core);
            }
        }
    }
}

fn rebuild_members(mut members: Vec<Type>) -> Type {
    let mut kept = members.drain(..);
    match (kept.next(), kept.next()) {
        (None, _) => Type::Never,
        // one member left is not a union of one, it is that member
        (Some(only), None) => only,
        (Some(first), Some(second)) => {
            Type::Union([first, second].into_iter().chain(kept).collect())
        }
    }
}

fn with_nil(core: Type, nil: bool) -> Type {
    if !nil {
        core
    } else if core.kind == TypeKind::Never {
        Type::Nil
    } else {
        core.nilable()
    }
}

impl Type {
    pub fn from_union_kept(kept: Vec<Type>) -> Type {
        let mut flat: Vec<Type> = vec![];
        let mut nil = false;
        for ty in kept {
            flatten_union_into(ty, &mut flat, &mut nil);
        }
        with_nil(rebuild_members(flat), nil)
    }

    pub fn from_tuple_kept(kept: Vec<Type>) -> Type {
        Type::TypeTuple(kept, None)
    }
}

//并集
impl BitOr for Type {
    type Output = Type;
    fn bitor(self, rhs: Self) -> Self::Output {
        if self == rhs {
            return self;
        }

        // `|` builds the union of the non-nil parts and remembers whether
        // either side allowed nil, so `T | nil` becomes `T?` instead of a union
        // carrying a nil member.
        let nil = self.is_nilable() || rhs.is_nilable();
        let left = self.strip_nilability().0;
        let right = rhs.strip_nilability().0;

        let core = match (left.kind.clone(), right.kind.clone()) {
            (TypeKind::Never, _) => right,
            (_, TypeKind::Never) => left,
            (TypeKind::Record(..), TypeKind::Table(None, None, m))
            | (TypeKind::Table(None, None, m), TypeKind::Record(..)) => Type::Table(None, None, m),
            (TypeKind::Record(..), TypeKind::Table(k, None, m))
            | (TypeKind::Table(k, None, m), TypeKind::Record(..))
                if matches!(k.as_deref().map(|k| &k.kind), Some(TypeKind::String)) =>
            {
                Type::Table(Some(Box::new(Type::String)), None, m)
            }
            (TypeKind::Any, _) | (_, TypeKind::Any) => Type::Any,
            (TypeKind::Union(a), TypeKind::Union(b)) => {
                Type::from_union_kept(a.into_vec().into_iter().chain(b).collect())
            }
            (TypeKind::Union(a), _) => Type::from_union_kept(
                a.into_vec()
                    .into_iter()
                    .chain(std::iter::once(right))
                    .collect(),
            ),
            (TypeKind::Float, TypeKind::Int) | (TypeKind::Int, TypeKind::Float) => Type::Float,
            (TypeKind::Literal(ConstValue::Bool(a)), TypeKind::Literal(ConstValue::Bool(b)))
                if a != b =>
            {
                Type::Bool
            }
            _ if left.accepts(&right) && folds_into(&left, &right) => left,
            _ if right.accepts(&left) && folds_into(&right, &left) => right,
            _ => Type::from_union_kept(vec![left, right]),
        };
        with_nil(core, nil)
    }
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

    match (&expected.kind, &actual.kind) {
        (TypeKind::Recursive(inner), _) => {
            binders.push((String::new().into_boxed_str(), inner));
            let r = rec_bisim_ctx(inner, actual, visited, binders);
            binders.pop();
            r
        }
        (_, TypeKind::Recursive(ainner)) => rec_bisim_ctx(expected, ainner, visited, binders),
        (TypeKind::Param(name), _) => {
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
        (_, TypeKind::Param(_)) => true,
        (TypeKind::Union(us), _) => {
            us.iter()
                .any(|u| rec_bisim_ctx(u, actual, visited, binders))
                || actual.kind == TypeKind::Any
        }
        (_, TypeKind::Union(aus)) => {
            aus.iter()
                .all(|au| rec_bisim_ctx(expected, au, visited, binders))
                || expected.kind == TypeKind::Any
        }
        (TypeKind::Array(Some(inner)), TypeKind::Array(a)) => a
            .as_deref()
            .is_none_or(|aa| rec_bisim_ctx(inner, aa, visited, binders)),
        (TypeKind::Array(None), TypeKind::Array(_)) => true,
        (TypeKind::Tuple(items, rest), TypeKind::Array(Some(inner))) => {
            let members: Vec<&Type> = match &inner.kind {
                TypeKind::Union(us) => us.iter().collect(),
                _ => vec![inner.as_ref()],
            };
            let slots: Vec<&Type> = items.iter().chain(rest.as_deref()).collect();
            members
                .iter()
                .all(|m| slots.iter().any(|i| rec_bisim_ctx(i, m, visited, binders)))
        }
        (TypeKind::Tuple(_, _), TypeKind::Array(None)) => true,
        (TypeKind::Function(None), TypeKind::Function(_))
        | (TypeKind::Function(_), TypeKind::Function(None)) => true,
        (TypeKind::Function(Some(ef)), TypeKind::Function(Some(af))) => {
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
        (TypeKind::Record(fields, _), TypeKind::Record(af, _)) => fields.iter().all(|(k, dv)| {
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
        CmpOp, DukaType, FunctionType, Immutability, Label, NumPred, NumSet, Pattern, Pred,
        TextPred, Type, TypeKind, TypeMark, TypeModifiers, TypeVar, TypeVarBehavior, TypeWithLabel,
        Unit,
    };
    use crate::{
        dtype::Nominal,
        value::{ConstValue, DukaInt},
    };

    #[test]
    fn function_generics_use_variance_and_are_alpha_equivalent() {
        let var = |name: &str, behavior| TypeVar {
            name: name.into(),
            behavior,
            ..Default::default()
        };
        let fn_ty = |name: &str, behavior, param: Type, ret: Type| FunctionType {
            params: [param].into(),
            returns: [ret].into(),
            type_vars: [var(name, behavior)].into(),
            ..Default::default()
        };

        // `out T` may only flow out: using it as a parameter is not well formed.
        let bad_out = fn_ty("T", TypeVarBehavior::Out, Type::Var(0), Type::Int);
        assert!(!bad_out.accepts(&bad_out));

        let out = fn_ty("T", TypeVarBehavior::Out, Type::Int, Type::Var(0));
        let plain = fn_ty("T", TypeVarBehavior::Default, Type::Int, Type::Var(0));
        assert!(plain.accepts(&out), "a covariant generic fits a plain one");
        assert!(!out.accepts(&plain), "but not the other way round");

        let a = fn_ty("A", TypeVarBehavior::Out, Type::Int, Type::Var(0));
        let b = fn_ty("B", TypeVarBehavior::Out, Type::Int, Type::Var(0));
        assert!(
            a.accepts(&b),
            "type-parameter names are bound, not compared"
        );
    }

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
        let readonly = Type::Int.readonly(Immutability::Deep);
        let modified = readonly.modifiers().expect("readonly modifier");
        assert_eq!(modified.immutability, Some(Immutability::Deep));
    }

    #[test]
    fn type_kind_children_keep_their_modifiers() {
        let legacy = Type::Array(Some(Box::new(Type::Int.readonly(Immutability::Deep))));
        let migrated = DukaType::from_type(&legacy);
        let TypeKind::Array(Some(inner)) = migrated.kind else {
            panic!("expected array type");
        };

        assert_eq!(inner.modifiers.immutability, Some(Immutability::Deep));
        assert_eq!(
            DukaType {
                kind: TypeKind::Array(Some(inner)),
                modifiers: TypeModifiers::default(),
            },
            legacy
        );
    }

    #[test]
    fn mutable_modifier_rejects_readonly_values() {
        let mutable = Type::Array(Some(Box::new(Type::Int))).readonly(Immutability::Mutable);
        let shallow_readonly =
            Type::Array(Some(Box::new(Type::Int))).readonly(Immutability::Shallow);
        let deep_readonly = Type::Array(Some(Box::new(Type::Int))).readonly(Immutability::Deep);
        let plain = Type::Array(Some(Box::new(Type::Int)));

        assert!(mutable.accepts(&plain));
        assert!(!mutable.accepts(&shallow_readonly));
        assert!(!mutable.accepts(&deep_readonly));
        assert!(
            Type::Array(Some(Box::new(Type::Int)))
                .readonly(Immutability::Shallow)
                .accepts(&mutable)
        );
        assert!(
            !Type::Array(Some(Box::new(Type::Int)))
                .readonly(Immutability::Deep)
                .accepts(&shallow_readonly)
        );
        assert!(plain.accepts(&deep_readonly));
    }

    #[test]
    fn duka_type_assignability_checks_nested_modifiers_and_unions() {
        let mutable = DukaType::new(TypeKind::Array(Some(Box::new(DukaType::new(
            TypeKind::Int,
        )))))
        .readonly(Immutability::Mutable);
        let readonly = DukaType::new(TypeKind::Array(Some(Box::new(DukaType::new(
            TypeKind::Int,
        )))))
        .readonly(Immutability::Deep);
        assert!(!mutable.accepts(&readonly));

        let brand = |name: &str| {
            let mut ty = DukaType::new(TypeKind::Int);
            ty.modifiers
                .push_mark(TypeMark::Label(Label::Nominal(Nominal(name.into()))));
            ty
        };
        assert!(!brand("meters").accepts(&brand("seconds")));

        let expected = DukaType::new(TypeKind::Union([DukaType::new(TypeKind::Int)].into()));
        assert!(expected.accepts(&DukaType::new(TypeKind::Literal(ConstValue::Int(1)))));
    }

    #[test]
    fn modifiers_support_multiple_marks_and_one_unit() {
        let mut modified = DukaType::from_type(&Type::Int);
        modified
            .modifiers
            .push_mark(TypeMark::Label(Label::Nominal(Nominal("user".into()))));
        modified
            .modifiers
            .push_mark(TypeMark::Label(Label::Nominal(Nominal("key".into()))));
        modified.modifiers.push_mark(TypeMark::Label(Label::Unit(
            Unit::parse("m").expect("unit"),
        )));
        modified.modifiers.push_mark(TypeMark::Label(Label::Unit(
            Unit::parse("s").expect("unit"),
        )));

        assert_eq!(
            modified
                .modifiers
                .marks
                .iter()
                .filter(|mark| matches!(mark, TypeMark::Label(Label::Unit(_))))
                .count(),
            1
        );
        assert_eq!(
            modified
                .modifiers
                .marks
                .iter()
                .filter(|mark| matches!(mark, TypeMark::Label(Label::Nominal(_))))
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
        let obj = Type::Object(0, "A".into(), None, [].into(), None, None);
        assert!(table.accepts(&obj));
        assert!(!obj.accepts(&table));
        assert!(obj.accepts(&obj.clone()));
    }

    #[test]
    fn a_class_in_another_module_is_only_itself() {
        let here = Type::Object(0, "Point".into(), None, [].into(), None, None);
        // the same id and the same name, declared elsewhere: two analyses number
        // their classes from zero, so this is a different class
        let there = Type::Object(
            0,
            "Point".into(),
            None,
            [].into(),
            Some("m.duka".into()),
            None,
        );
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
        let mapped = super::map_type(&t, &mut |leaf| match &leaf.kind {
            TypeKind::Param(_) => Some(Type::Int),
            _ => None,
        });
        let TypeKind::Tuple(items, rest) = &mapped.kind else {
            panic!("the shape is kept");
        };
        assert!(matches!(rest.as_deref(), Some(t) if t.kind == TypeKind::Int));
        let TypeKind::Record(fields, mt) = &items[0].kind else {
            panic!("a record stays a record");
        };
        assert!(matches!(fields[0].1.kind, TypeKind::Int));
        let Some(TypeKind::Array(Some(inner))) = mt.as_deref().map(|mt| &mt.kind) else {
            panic!("the metatable is walked too");
        };
        assert!(matches!(inner.kind, TypeKind::Int));
        let TypeKind::Function(Some(sig)) = &items[1].kind else {
            panic!("a function stays a function");
        };
        assert!(matches!(sig.params[0].kind, TypeKind::Int));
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
            Type::Object(0, "A".into(), None, [].into(), None, None),
            Type::Object(0, "A".into(), None, [].into(), None, Some(Box::new(meta())))
        );
    }

    #[test]
    fn a_union_keeps_tables_that_differ_only_by_metatable() {
        let union = Type::Table(None, None, None) | Type::Table(None, None, Some(Box::new(meta())));
        assert!(
            matches!(&union.kind, TypeKind::Union(ms) if ms.len() == 2),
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
            Type::Object(
                0,
                "A".into(),
                None,
                [].into(),
                None,
                Some(Box::new(Type::Int))
            )
            .to_string(),
            "A + metatable int"
        );

        for ty in [
            Type::Table(None, None, Some(Box::new(Type::Int))),
            Type::Object(
                0,
                "A".into(),
                None,
                [].into(),
                None,
                Some(Box::new(Type::Int)),
            ),
        ] {
            assert_eq!(DukaType::from_type(&ty).to_string(), ty.to_string());
        }
    }

    fn with_label(base: Type, label: &str) -> Type {
        Type::WithLabel(TypeWithLabel {
            base: Some(base),
            label: Label::Nominal(Nominal(label.into())),
        })
    }

    fn unit(base: Type, units: &str) -> Type {
        Type::WithLabel(TypeWithLabel {
            base: Some(base),
            label: Label::Unit(Unit::parse(units).unwrap()),
        })
    }

    fn pat(base: Type, pred: Pred) -> Type {
        Type::Pattern(Box::new(Pattern { base, pred }))
    }

    #[test]
    fn a_label_is_a_subtype_of_what_it_labels() {
        assert!(Type::Int.accepts(&with_label(Type::Int, "len")));
        assert!(!with_label(Type::Int, "len").accepts(&Type::Int));
    }

    #[test]
    fn two_labels_do_not_stand_in_for_each_other() {
        assert!(!with_label(Type::Int, "len").accepts(&with_label(Type::Int, "usd")));
        assert!(with_label(Type::Int, "len").accepts(&with_label(Type::Int, "len")));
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
        assert_eq!(Unit::parse("m*s").unwrap(), Unit::parse("s*m").unwrap());
        assert_eq!(Unit::parse("m/m").unwrap(), Unit::parse("").unwrap());
        assert_eq!(Unit::parse("m/1").unwrap(), Unit::parse("m").unwrap());
        assert_eq!(
            Unit::parse("m").unwrap().div(&Unit::parse("s^2").unwrap()),
            Unit::parse("m/s^2").unwrap()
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
    fn combining_different_families_keeps_both() {
        let numeric = Pred::Int(NumPred::cmp(CmpOp::Gt, 3));
        let textual = Pred::Text(TextPred::Len(NumPred::cmp(CmpOp::Gt, 1)));
        let both = numeric.clone().and(textual.clone());
        assert!(matches!(both, Pred::All(_)), "{both:?}");
        // neither part is dropped: a value has to satisfy both, and no value
        // is an int and a string at once, so the set is empty -- but the answer
        // is the conjunction, not whichever part was written first
        assert!(!both.holds(&ConstValue::Int(5)));
        assert!(!both.holds(&ConstValue::String(b"xx".to_vec().into())));
        let shown = both.to_string();
        assert!(shown.contains(" ∧ ") || shown.contains(" & "), "{shown}");
        assert!(shown.contains("len"), "{shown}");
        // the same combination the other way round is the same set
        assert_eq!(both, textual.and(numeric));
    }

    #[test]
    fn a_disjunction_keeps_every_alternative() {
        let a = Pred::Int(NumPred::cmp(CmpOp::Lt, 0));
        let b = Pred::Text(TextPred::Starts("x".into()));
        let either = a.clone().or(b.clone());
        assert!(matches!(either, Pred::Any(_)), "{either:?}");
        assert!(either.holds(&ConstValue::Int(-1)));
        assert!(either.holds(&ConstValue::String(b"xy".to_vec().into())));
        assert!(!either.holds(&ConstValue::Int(1)));
        assert!(either.accepts(&a));
        assert!(!a.accepts(&either));
    }

    #[test]
    fn negating_a_combination_is_de_morgan() {
        let a = Pred::Int(NumPred::cmp(CmpOp::Gt, 0));
        let b = Pred::Text(TextPred::Has("@".into()));
        let not_both = a.clone().and(b.clone()).not();
        assert_eq!(not_both, a.clone().not().or(b.clone().not()));
        // failing one part is enough
        assert!(not_both.holds(&ConstValue::Int(-1)));
        assert!(not_both.holds(&ConstValue::String(b"ab".to_vec().into())));
        assert!(!not_both.holds(&ConstValue::String(b"a@b".to_vec().into())));
    }

    #[test]
    fn a_structural_pattern_names_a_member() {
        let has_a = Pred::Member("a".into());
        let field_a = Pred::Field("a".into(), Box::new(Pred::Int(NumPred::cmp(CmpOp::Gt, 0))));
        assert_eq!(has_a.to_string(), "member(\"a\")");
        assert!(
            field_a.to_string().starts_with("field(\"a\", "),
            "{field_a}"
        );
        // a field claim says the member is there; presence alone says less
        assert!(has_a.accepts(&field_a));
        assert!(!field_a.accepts(&has_a));
        assert!(matches!(has_a.clone().not(), Pred::NotMember(n) if &*n == "a"));
        // a record type answers the claim without a value
        let with_a = Type::TypeTable(
            vec![(
                ConstValue::String(b"a".to_vec().into()),
                Box::new(Type::Int),
            )],
            None,
        );
        assert!(pat(Type::Int, Pred::Member("a".into())).accepts_value(&with_a, None));
        assert!(!pat(Type::Int, Pred::Member("b".into())).accepts_value(&with_a, None));
    }

    #[test]
    fn a_constant_table_fits_a_record_shape() {
        let table = ConstValue::Table(
            [
                (ConstValue::String(b"a".to_vec().into()), ConstValue::Int(1)),
                (
                    ConstValue::String(b"b".to_vec().into()),
                    ConstValue::String(b"s".to_vec().into()),
                ),
            ]
            .into(),
        );
        let shape = Type::TypeTable(
            vec![
                (
                    ConstValue::String(b"a".to_vec().into()),
                    Box::new(Type::Int),
                ),
                (
                    ConstValue::String(b"b".to_vec().into()),
                    Box::new(Type::String),
                ),
            ],
            None,
        );
        assert!(shape.accepts(&Type::Literal(table.clone())));
        let field = Pred::Field("a".into(), Box::new(Pred::Int(NumPred::cmp(CmpOp::Eq, 1))));
        assert!(field.holds(&table));
        assert!(Pred::Member("b".into()).holds(&table));
        assert!(Pred::NotMember("z".into()).holds(&table));
    }

    #[test]
    fn a_pattern_lets_an_unknown_value_through() {
        let port = pat(Type::Int, Pred::Int(NumPred::cmp(CmpOp::Gt, 0)));
        assert!(port.accepts_value(&Type::Int, None));
        assert!(Type::Int.accepts(&port));
    }

    #[test]
    fn a_label_and_a_pattern_render_the_way_the_editor_shows_them() {
        assert_eq!(with_label(Type::Int, "len").to_string(), "int ::len::");
        assert_eq!(unit(Type::Float, "m/s^2").to_string(), "float <m/s^2>");
        assert_eq!(
            pat(Type::Int, Pred::Int(NumPred::half_open(0, 65535))).to_string(),
            "int & ∈[0, 65535)"
        );
        assert_eq!(
            with_label(
                pat(Type::Int, Pred::Int(NumPred::half_open(0, 65535))),
                "len"
            )
            .to_string(),
            "int & ∈[0, 65535) ::len::"
        );
        assert_eq!(
            (with_label(Type::Int, "len") | Type::Nil).to_string(),
            "int ::len::?"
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
