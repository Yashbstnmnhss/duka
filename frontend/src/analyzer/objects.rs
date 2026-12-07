use duka_shared::{
    dtype::{
        FnDecl, FnWhere, FunctionType, ObjectId, Type, TypeKind, TypeVarBehavior, TypeVarMode,
    },
    errors::Span,
    value::ConstValue,
};

use crate::parser::ast::{FuncBody, ObjectDef, ObjectProperty, Param, TypeDesc, TypeParam};

/// object中的成员(properties)
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectMember {
    pub name: Box<str>,
    pub ty: TypeDesc,
    pub span: Span,
}
/// object中的静态,实例方法
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectMethod {
    pub name: Box<str>,
    pub sig: FunctionType,
    pub span: Span,
    /// Where the body is, so a checker walking into it can tell which class the
    /// method belongs to and what `self` is.
    pub body_span: Span,
    /// Starting with `:` means this is a method on instance, instead of a static function
    pub is_static: bool,
}
///object类型本身
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectType {
    pub name: Box<str>,
    pub global: bool,
    pub base: Option<ObjectId>,
    pub base_ref: Option<(Box<str>, Span)>,
    /// The variables the class itself declares, in the order they are written.
    ///
    /// A member that mentions one of them is a function of what the class was
    /// applied to -- the first field of a `Pair<int, string>` is an `int` -- so
    /// the declarations are kept here rather than left to resolve as ordinary
    /// lookups, where a name nobody declared would answer `any` and every
    /// application of the class would lose its arguments.
    pub type_params: Box<[DeclaredTypeParam]>,
    pub members: Box<[ObjectMember]>,
    pub methods: Box<[ObjectMethod]>,
    pub decl_span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PatternVariant {
    pub span: Span,
    pub enum_name: Box<str>,
    pub variant: Box<str>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnumVariantInfo {
    pub name: Box<str>,
    pub span: Span,
    pub params: Option<Box<[TypeDesc]>>,
    pub param_names: Box<[Box<str>]>,
    pub value: Option<Box<str>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnumType {
    pub name: Box<str>,
    pub global: bool,
    pub type_params: Box<[DeclaredTypeParam]>,
    pub repr: Option<TypeDesc>,
    pub flags: bool,
    pub params: Box<[Param]>,
    pub object_id: Option<ObjectId>,
    pub variants: Box<[EnumVariantInfo]>,
    pub decl_span: Span,
}

/// Whether `target` is anywhere above `from` in the class table.
///
/// `Type::Object.base` is an `ObjectId` -- an index into one analysis's own
/// table -- so `Type::accepts` can compare the link but cannot follow it, and
/// says so in its own comment. Following it is what turns `C extends B extends A`
/// from two steps into one.
fn is_transitively(target: ObjectId, from: Option<ObjectId>, objects: &[ObjectType]) -> bool {
    let mut cur = from;
    while let Some(id) = cur {
        if id == target {
            return true;
        }
        cur = objects.get(id).and_then(|o| o.base);
    }
    false
}

/// `Type::accepts`, with the class table in hand for the one case it cannot
/// settle on its own: two classes standing in for each other.
///
/// A union is taken apart here rather than left to `Type::accepts`, because its
/// members are checked by a recursive `accepts` call that has no table to walk:
/// an annotation on a parameter is nilable by default, so `x: A` reaches this
/// as `A | nil` and the class is one member of it.
pub fn accepts(expected: &Type, actual: &Type, objects: &[ObjectType], fn_types: bool) -> bool {
    match (&expected.kind, &actual.kind) {
        // two unions are compared member to member: distributing only the
        // expected side asks whether one member accepts the whole other union,
        // which is how `int?` came out not accepting `int?`
        (TypeKind::Union(us), TypeKind::Union(ws)) => ws
            .iter()
            .all(|w| us.iter().any(|u| accepts(u, w, objects, fn_types))),
        (TypeKind::Union(us), _) => us.iter().any(|u| accepts(u, actual, objects, fn_types)),
        (TypeKind::Function(Some(want)), TypeKind::Function(Some(have))) => {
            let fits = if fn_types {
                want.accepts_strict(have)
            } else {
                want.accepts(have)
            };
            fits && where_entails(have.decl.as_deref(), want.decl.as_deref())
        }
        _ => object_of(expected).zip(object_of(actual)).map_or_else(
            || expected.accepts(actual),
            |((id, base, args, amodule), (aid, abase, aargs, module))| {
                if module != amodule {
                    return false;
                }
                if id == aid {
                    let variances = objects.get(id).map(|o| o.type_params.as_ref());
                    return args
                        .iter()
                        .zip(aargs.iter())
                        .enumerate()
                        .all(|(i, (a, b))| {
                            variance_accepts(
                                a,
                                b,
                                variances.and_then(|v| v.get(i)).map(|p| &p.behavior),
                                objects,
                                fn_types,
                            )
                        });
                }
                is_transitively(id, abase, objects) || is_transitively(aid, base, objects)
            },
        ),
    }
}

/// How one instantiated type argument is compared. `in T` reverses the check:
/// a sink of a wider type is usable where a sink of a narrower one is wanted.
fn variance_accepts(
    expected: &Type,
    actual: &Type,
    behavior: Option<&TypeVarBehavior>,
    objects: &[ObjectType],
    fn_types: bool,
) -> bool {
    match behavior {
        Some(TypeVarBehavior::In) => accepts(actual, expected, objects, fn_types),
        Some(TypeVarBehavior::Out) => accepts(expected, actual, objects, fn_types),
        Some(TypeVarBehavior::Const | TypeVarBehavior::Default | TypeVarBehavior::Reified)
        | None => expected == actual,
    }
}

/// Whether the requirements a value states entail the ones a position asks for.
///
/// Fewer requirements is a subtype: a function that needs nothing can stand
/// where one needing a `where` is wanted, and the reverse cannot.
fn where_entails(have: Option<&FnDecl>, want: Option<&FnDecl>) -> bool {
    let Some(want) = want else {
        return true;
    };
    let want_bounds: Vec<_> = want
        .params
        .iter()
        .filter(|p| p.bound.is_some() || p.mode == TypeVarMode::Pack)
        .collect();
    if want.wheres.is_empty() && want_bounds.is_empty() {
        return true;
    }
    let Some(have) = have else {
        return false;
    };
    let want_wheres = want
        .wheres
        .iter()
        .all(|w| have.wheres.iter().any(|h| clause_entails(h, w)));
    let want_bounds_ok = want_bounds.iter().all(|wp| {
        have.params.iter().any(|hp| {
            hp.name.0 == wp.name.0
                && hp.bound == wp.bound
                && hp.mode == wp.mode
                && hp.behavior == wp.behavior
        })
    });
    want_wheres && want_bounds_ok
}

fn clause_entails(have: &FnWhere, want: &FnWhere) -> bool {
    match (have, want) {
        (FnWhere::Bound(hn, hb), FnWhere::Bound(wn, wb)) => hn == wn && wb == hb,
        (FnWhere::Require(he), FnWhere::Require(we)) => he == we,
        _ => have == want,
    }
}

/// The parts of a class a comparison needs, for the two types that carry them.
fn object_of(t: &Type) -> Option<(ObjectId, Option<ObjectId>, &[Type], &Option<Box<str>>)> {
    let TypeKind::Object {
        id,
        base,
        args,
        module,
        ..
    } = &(t).kind
    else {
        return None;
    };
    Some((*id, *base, args, module))
}

/// `Type::accepts_value` with the same table, for the call site that has a
/// literal in hand and so compares against the constant rather than its type.
pub fn accepts_value(
    expected: &Type,
    actual: &Type,
    cv: Option<&ConstValue>,
    objects: &[ObjectType],
    fn_types: bool,
) -> bool {
    match (&expected.kind, &actual.kind) {
        (TypeKind::Union(us), TypeKind::Union(ws)) => ws.iter().any(|w| {
            us.iter()
                .any(|u| accepts_value(u, w, cv, objects, fn_types))
        }),
        (TypeKind::Union(us), _) => us
            .iter()
            .any(|u| accepts_value(u, actual, cv, objects, fn_types)),
        (TypeKind::Function(Some(want)), TypeKind::Function(Some(have))) => {
            let fits = if fn_types {
                want.accepts_strict(have)
            } else {
                want.accepts(have)
            };
            fits && where_entails(have.decl.as_deref(), want.decl.as_deref())
        }
        _ if object_of(expected).is_some() && object_of(actual).is_some() => {
            accepts(expected, actual, objects, fn_types)
        }
        _ => expected.accepts_value(actual, cv),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MethodLink {
    pub call_span: Span,
    pub name_span: Span,
    pub decl_span: Span,
    pub owner: ObjectId,
}

/// What a declaration's type parameter list said, in the order it was written.
///
/// A reader needs the list as it stands -- the bounds, the defaults, and which
/// of the parameters take the rest of the arguments -- and the symbol table
/// keeps those per name, which is the wrong shape for it: order is part of what
/// was written, and so is the `...` in front of a parameter. Keeping it here is
/// what lets the editor render a declaration without reading the text back.
#[derive(Debug, Clone, PartialEq)]
pub struct DeclaredTypeParam {
    pub name: Box<str>,
    pub span: Span,
    pub bound: Option<Box<str>>,
    pub default: Option<Box<str>>,
    /// `...V` takes the rest of the type arguments as a list; `V` takes one.
    pub mode: TypeVarMode,
    /// `in V`, `out V`, `const V`: how the parameter varies in a subtype.
    pub behavior: TypeVarBehavior,
}

impl std::fmt::Display for DeclaredTypeParam {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}{}{}{}{}",
            self.mode,
            self.behavior,
            self.name,
            if let Some(bound) = &self.bound {
                format!(": {bound}")
            } else {
                "".to_owned()
            },
            if let Some(default) = &self.default {
                format!(" = {default}")
            } else {
                "".to_owned()
            }
        )
    }
}

/// The span an object covers: its name and everything written inside it.
///
/// A reader hovering a member of the class stands inside that span, so this is
/// what tells which class the member belongs to.
pub fn object_span(object: &ObjectDef) -> Span {
    let mut span = object.name.1;
    if let Some((_, base)) = &object.base {
        span = span + *base;
    }
    for TypeParam((_, at), ..) in object.type_params.iter() {
        span = span + *at;
    }
    for property in object.properties.iter() {
        match property {
            ObjectProperty::NameValue((_, at), value, ty) => {
                span = span + *at;
                if let Some(value) = value {
                    span = span + value.1;
                }
                if let Some(ty) = ty.as_ref().and_then(|t| t.span()) {
                    span = span + ty;
                }
            }
            ObjectProperty::KeyValue(key, value, ty) => {
                span = span + key.1;
                if let Some(value) = value {
                    span = span + value.1;
                }
                if let Some(ty) = ty.as_ref().and_then(|t| t.span()) {
                    span = span + ty;
                }
            }
        }
    }
    for (name, _, body) in object.static_methods.iter().chain(object.methods.iter()) {
        span = span + name.1 + func_body_span(body);
    }
    span
}

/// Whether a function declared in an object is a metamethod.
///
/// `__`-named ones are, and they are read as instance methods: the operation's
/// receiver is `self`, and the parameters after it are the other operands.
#[inline]
pub fn is_metamethod_name(name: &str) -> bool {
    name.starts_with("__")
}

/// Where a body is, which is what a checker walking into it has to match on.
#[inline]
pub fn func_body_span(body: &FuncBody) -> Span {
    body.4.0.last().map_or(Span::EMPTY, |stmt| stmt.1)
}

/// Reads one written type-parameter list, in the order it was written.
pub fn declared_type_params_of(params: &[TypeParam]) -> Box<[DeclaredTypeParam]> {
    params
        .iter()
        .map(
            |TypeParam((name, span), bound, default, mode, behavior)| DeclaredTypeParam {
                name: name.clone().into_boxed_str(),
                span: *span,
                bound: bound.as_ref().map(|b| b.to_string().into_boxed_str()),
                default: default.as_ref().map(|d| d.to_string().into_boxed_str()),
                mode: mode.type_var(),
                behavior: behavior.into_type_var(),
            },
        )
        .collect()
}

/// Reads the list a signature was written with, in the order it was written.
#[inline]
pub fn declared_type_params(body: &FuncBody) -> Box<[DeclaredTypeParam]> {
    declared_type_params_of(&body.1)
}
