//! Type-level concept functions.
//!
//! A concept is a type function whose return value is the goal's payload:
//! `match [A, R] = Addable(T)` binds `A` and `R` from what `Addable` returns.
//! Failure is a separate evaluator value produced by `fail(...)`.

use duka_macros::duka_builtin_type_def;
use duka_shared::{
    constants::MetaMethod,
    dtype::{Type, TypeKind},
    value::ConstValue,
};

use super::{TypeNativeApi, TypeResult};
use crate::analyzer::typevalue::{TypeValue, TypeValueExt, concept_err, concept_ok};

/// A concept failure. The reason is an internal evaluator value, not a payload.
fn concept_failure(what: &str) -> TypeResult {
    let reason = tv!(Type::Literal(ConstValue::String(
        what.as_bytes().to_vec().into_boxed_slice()
    )));
    Ok((concept_err(reason), vec![]))
}

/// Shared shape of the binary operator concepts: the successful payload is
/// `[operand, result]`, so `match [A, R] = Addable(T)` can bind both.
fn binary_op_concept(
    v: Box<[TypeValue]>,
    native: impl FnOnce(&Type) -> Option<Type>,
    has_meta: impl FnOnce(&Type) -> bool,
) -> TypeResult {
    let t = v
        .into_iter()
        .next()
        .ok_or_else(|| "missing type argument".to_owned())?
        .to_type();
    if t.is_nilable() {
        return concept_failure("nil is not an operand");
    }
    let ty = t.strip_nilability().0;
    let result = match native(&ty) {
        Some(result) => result,
        None if has_meta(&ty) => ty.clone(),
        None => return concept_failure("operand does not support the operator"),
    };
    let payloads = vec![tv!(ty), tv!(result)].into_boxed_slice();
    Ok((concept_ok(payloads), vec![]))
}

fn arithmetic_native(t: &Type, int_result: Type, float_result: Type) -> Option<Type> {
    match &(t).kind {
        TypeKind::Int | TypeKind::Literal(ConstValue::Int(_)) => Some(int_result),
        TypeKind::Float | TypeKind::Literal(ConstValue::Float(_)) => Some(float_result),
        _ => None,
    }
}

fn element_native(t: &Type) -> Option<Type> {
    match &(t).kind {
        TypeKind::Array(Some(inner)) => Some((**inner).clone()),
        TypeKind::Table(_, Some(value), _) => Some((**value).clone()),
        TypeKind::Tuple(items, _) => items.first().cloned(),
        TypeKind::Record(fields, _) => fields.first().map(|(_, value)| (**value).clone()),
        TypeKind::String | TypeKind::Literal(ConstValue::String(_)) => Some(Type::Int),
        _ => None,
    }
}

duka_builtin_type_def! {
    type mod Concepts
    name "Concepts"
    doc "Type-level concept functions"

    fn {
        #[duka_builtin(doc = "Whether T can be added", count = 1)]
        fn Addable(v: Box<[TypeValue]>) -> TypeResult {
            let t = v.into_iter().next().expect("Checked").to_type();
            if t.is_nilable() {
                let reason = tv!(Type::Literal(ConstValue::String(
                    b"not addable".to_vec().into_boxed_slice()
                )));
                return Ok((concept_err(reason), vec![]));
            }
            let ty = t.strip_nilability().0;
            let native = match &(ty).kind {
                TypeKind::Int | TypeKind::Float | TypeKind::String => Some(ty.clone()),
                TypeKind::Literal(ConstValue::Int(_)) => Some(Type::Int),
                TypeKind::Literal(ConstValue::Float(_)) => Some(Type::Float),
                TypeKind::Literal(ConstValue::String(_)) => Some(Type::String),
                _ => None,
            };
            let result = match native {
                Some(r) => r,
                None if matches!(
                    &(ty).kind,
                    TypeKind::Record(..)
                        | TypeKind::Table(..)
                        | TypeKind::Object { .. }
                        | TypeKind::Tuple(..)
                ) => ty.clone(),
                None => {
                    let reason = tv!(Type::Literal(ConstValue::String(
                        b"not addable".to_vec().into_boxed_slice()
                    )));
                    return Ok((concept_err(reason), vec![]));
                }
            };
            let payloads = vec![tv!(ty), tv!(result)].into_boxed_slice();
            Ok((concept_ok(payloads), vec![]))
        },

        #[duka_builtin(doc = "Whether T supports subtraction", params(T: type), env)]
        fn Subable(__env: &mut TypeNativeApi<'_>, v: Box<[TypeValue]>) -> TypeResult {
            binary_op_concept(
                v,
                |t| arithmetic_native(t, Type::Int, Type::Float),
                |t| __env.has_member(t, MetaMethod::Sub.name()),
            )
        },

        #[duka_builtin(doc = "Whether T supports multiplication", params(T: type), env)]
        fn Mulable(__env: &mut TypeNativeApi<'_>, v: Box<[TypeValue]>) -> TypeResult {
            binary_op_concept(
                v,
                |t| arithmetic_native(t, Type::Int, Type::Float),
                |t| __env.has_member(t, MetaMethod::Mul.name()),
            )
        },

        #[duka_builtin(doc = "Whether T supports division", params(T: type), env)]
        fn Divable(__env: &mut TypeNativeApi<'_>, v: Box<[TypeValue]>) -> TypeResult {
            binary_op_concept(
                v,
                |t| arithmetic_native(t, Type::Float, Type::Float),
                |t| __env.has_member(t, MetaMethod::Div.name()),
            )
        },

        #[duka_builtin(doc = "Whether T supports integer division", params(T: type), env)]
        fn IDivable(__env: &mut TypeNativeApi<'_>, v: Box<[TypeValue]>) -> TypeResult {
            binary_op_concept(
                v,
                |t| arithmetic_native(t, Type::Int, Type::Int),
                |t| __env.has_member(t, MetaMethod::IDiv.name()),
            )
        },

        #[duka_builtin(doc = "Whether T supports remainder", params(T: type), env)]
        fn Modable(__env: &mut TypeNativeApi<'_>, v: Box<[TypeValue]>) -> TypeResult {
            binary_op_concept(
                v,
                |t| arithmetic_native(t, Type::Int, Type::Float),
                |t| __env.has_member(t, MetaMethod::Mod.name()),
            )
        },

        #[duka_builtin(doc = "Whether T supports exponentiation", params(T: type), env)]
        fn Powable(__env: &mut TypeNativeApi<'_>, v: Box<[TypeValue]>) -> TypeResult {
            binary_op_concept(
                v,
                |t| arithmetic_native(t, Type::Float, Type::Float),
                |t| __env.has_member(t, MetaMethod::Pow.name()),
            )
        },

        #[duka_builtin(doc = "Whether T supports concatenation", params(T: type), env)]
        fn Concattable(__env: &mut TypeNativeApi<'_>, v: Box<[TypeValue]>) -> TypeResult {
            binary_op_concept(
                v,
                |t| match &(t).kind {
                    TypeKind::String | TypeKind::Literal(ConstValue::String(_)) => {
                        Some(Type::String)
                    }
                    _ => None,
                },
                |t| __env.has_member(t, MetaMethod::Concat.name()),
            )
        },

        #[duka_builtin(doc = "Whether T can be compared", params(T: type), env)]
        fn Comparable(__env: &mut TypeNativeApi<'_>, v: Box<[TypeValue]>) -> TypeResult {
            binary_op_concept(
                v,
                |t| match &(t).kind {
                    TypeKind::Int
                    | TypeKind::Float
                    | TypeKind::String
                    | TypeKind::Bool
                    | TypeKind::Literal(_) => Some(Type::Bool),
                    _ => None,
                },
                |t| {
                    __env.has_member(t, MetaMethod::LT.name())
                        || __env.has_member(t, MetaMethod::Eq.name())
                },
            )
        },

        #[duka_builtin(doc = "Whether T can be indexed", params(T: type), env)]
        fn Indexable(__env: &mut TypeNativeApi<'_>, v: Box<[TypeValue]>) -> TypeResult {
            binary_op_concept(
                v,
                element_native,
                |t| __env.has_member(t, MetaMethod::Index.name()),
            )
        },

        #[duka_builtin(doc = "Whether T has a length", params(T: type), env)]
        fn Lenable(__env: &mut TypeNativeApi<'_>, v: Box<[TypeValue]>) -> TypeResult {
            let t = v
                .into_iter()
                .next()
                .ok_or_else(|| "missing type argument".to_owned())?
                .to_type();
            if t.is_nilable() {
                return concept_failure("nil has no length");
            }
            let ty = t.strip_nilability().0;
            let sized = matches!(
                &(ty).kind,
                TypeKind::Array(..)
                    | TypeKind::Tuple(..)
                    | TypeKind::Table(..)
                    | TypeKind::Record(..)
                    | TypeKind::String
                    | TypeKind::Literal(ConstValue::String(_))
            );
            if !sized && !__env.has_member(&ty, MetaMethod::Len.name()) {
                return concept_failure("type has no length");
            }
            let payloads = vec![tv!(ty), tv!(Type::Int)].into_boxed_slice();
            Ok((concept_ok(payloads), vec![]))
        },

        #[duka_builtin(doc = "Whether T can be called", params(T: type))]
        fn Callable(v: Box<[TypeValue]>) -> TypeResult {
            let t = v
                .into_iter()
                .next()
                .ok_or_else(|| "missing type argument".to_owned())?
                .to_type();
            let TypeKind::Function(ft) = &(t).kind else {
                return concept_failure("type is not callable");
            };
            let params = ft
                .as_ref()
                .map(|ft| Type::TypeTuple(ft.params.to_vec(), None))
                .unwrap_or_default();
            let result = ft
                .as_ref()
                .map(|ft| Type::TypeTuple(ft.returns.to_vec(), ft.return_var_arg.clone()))
                .unwrap_or_default();
            let payloads = vec![tv!(params), tv!(result)].into_boxed_slice();
            Ok((concept_ok(payloads), vec![]))
        },
    }
}
