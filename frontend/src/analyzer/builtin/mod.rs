use duka_macros::duka_builtin_type_def;
use duka_shared::constants::ctype;
use duka_shared::docs::{MetaInfo, MetaItemInfo, TypeParamMeta};
use duka_shared::dtype::{
    Constraint, DukaType, EnumId, Immutability, NoExt, ObjectId, Subject, Type, TypeKind,
};
use duka_shared::dtype::{FunctionType, Kind};
use duka_shared::regex;
use duka_shared::value::ConstValue;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use crate::analyzer::EnumType;
use crate::analyzer::builtin::arg::{TypeResult, get_str, plain, string_arg};
use crate::analyzer::eval::compose_contributions;
use crate::analyzer::modules::ModuleMap;
use crate::analyzer::objects::ObjectType;
use crate::analyzer::typevalue::{
    TypeClosure, TypeLeaf, TypeValue, TypeValueExt, concept_err, has_typefn_value,
};

pub mod arg;
mod concepts;
mod effects;
mod nominals;
mod patterns;
mod units;

#[inline]
/// Duka's truthiness rather than a comparison against `bool`.
pub fn concept_holds(t: &Type) -> bool {
    !matches!(
        &(t).kind,
        TypeKind::Literal(ConstValue::Bool(false))
            | TypeKind::Literal(ConstValue::Nil)
            | TypeKind::Nil
            | TypeKind::Never
    )
}

#[inline]
/// A concept carrying nothing but its own answer.
fn obligation(t: &Type) -> Option<Type> {
    concept_holds(t)
        .then_some(Type::Literal(ConstValue::Bool(true)))
        .filter(|_| matches!(&(t).kind, TypeKind::Literal(ConstValue::Bool(_))))
}

#[derive(Clone, Copy, Debug)]
pub enum TypeFunctionBuiltin {
    Plain(fn(Box<[TypeValue]>) -> TypeResult),
    Env(fn(&mut TypeNativeApi<'_>, Box<[TypeValue]>) -> TypeResult),
}

impl TypeFunctionBuiltin {
    pub fn call(self, env: &mut TypeNativeApi<'_>, args: Box<[TypeValue]>) -> TypeResult {
        match self {
            Self::Plain(f) => f(args),
            Self::Env(f) => f(env, args),
        }
    }
}

/// The evaluator, as a Rust type function sees it.
pub struct TypeNativeApi<'a> {
    /// What the calls that produced this call's arguments contributed.
    pub contributed: &'a Rc<RefCell<Vec<Constraint>>>,
    /// What this call promises, on top of its value.
    pub provided: &'a mut Vec<Constraint>,
    /// Where each argument started in `contributed`.
    pub marks: Option<&'a [Range<usize>]>,
    objects: &'a [ObjectType],
    enums: &'a [EnumType],
    modules: Option<&'a ModuleMap>,
}

impl<'a> TypeNativeApi<'a> {
    pub fn new(
        contributed: &'a Rc<RefCell<Vec<Constraint>>>,
        provided: &'a mut Vec<Constraint>,
        marks: Option<&'a [Range<usize>]>,
        objects: &'a [ObjectType],
        enums: &'a [EnumType],
        modules: Option<&'a ModuleMap>,
    ) -> Self {
        Self {
            contributed,
            provided,
            marks,
            objects,
            enums,
            modules,
        }
    }

    pub fn get_object_type(&self, id: ObjectId) -> Option<&ObjectType> {
        self.objects.get(id)
    }
    pub fn get_enum_type(&self, id: EnumId) -> Option<&EnumType> {
        self.enums.get(id)
    }

    /// Whether a class type has a member of this name, walking its bases.
    ///
    /// A class names its members by id rather than by what it declares, so the
    /// question needs the table the id indexes; a type function handed types
    /// alone could only answer `never` about every class.
    pub fn has_member(&self, t: &Type, name: &str) -> bool {
        match &(t).kind {
            TypeKind::Recursive(inner) => self.has_member(inner, name),
            TypeKind::Enum { id, module, .. } => {
                let table = match module {
                    None => self.enums,
                    Some(key) => match self.modules.and_then(|m| m.get(key.as_ref())) {
                        Some(module) => &module.analysis.enums,
                        None => return false,
                    },
                };

                let Some(e) = table.get(*id) else {
                    return false;
                };

                e.params
                    .iter()
                    .any(|p| p.name().is_some_and(|n| &n.0 == name))
                    || e.variants.iter().any(|v| &*v.name == name)
            }
            TypeKind::Object { id, module, .. } => {
                let table = match module {
                    None => self.objects,
                    Some(key) => match self.modules.and_then(|m| m.get(key.as_ref())) {
                        Some(module) => &module.analysis.objects,
                        None => return false,
                    },
                };
                let mut cur = Some(*id);
                while let Some(i) = cur {
                    let Some(o) = table.get(i) else {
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
            // a table holds whatever was put in it, and a variable is not decided
            TypeKind::Table(..) | TypeKind::Param(_) | TypeKind::Any => true,
            TypeKind::Union(us) => us.iter().any(|m| self.has_member(m, name)),
            _ => false,
        }
    }

    /// The constraint tail a call's arguments contributed since `start`.
    pub fn take_contributed(&self, start: usize) -> Vec<Constraint> {
        let mut c = self.contributed.borrow_mut();
        if start <= c.len() {
            c.drain(start..).collect()
        } else {
            Vec::new()
        }
    }
}

/// 类型上下文的 builtin 注册表
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TypeBuiltinsContext {
    values: HashMap<Box<str>, TypeValue>,
    decls: Vec<MetaInfo>,
}

impl TypeBuiltinsContext {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_builtins() -> Self {
        let mut ctx = Self::new();
        register_all(&mut ctx);
        ctx
    }

    pub fn register_value(&mut self, name: impl Into<Box<str>>, value: TypeValue) -> &mut Self {
        self.values.insert(name.into(), value);
        self
    }

    pub fn register_func(
        &mut self,
        name: &'static str,
        doc: &'static str,
        params: &'static [TypeParamMeta],
        func: TypeFunctionBuiltin,
    ) -> &mut Self {
        self.decls.push(MetaInfo {
            name,
            doc,
            example: None,
            info: MetaItemInfo::Type { params },
            flags: &[],
        });
        self.register_value(
            name,
            DukaType::Ext(TypeLeaf::Closure(Box::new(TypeClosure::rust(name, func)))),
        )
    }

    pub fn register_decl(&mut self, meta: MetaInfo) -> &mut Self {
        self.decls.push(meta);
        self
    }

    pub fn value(&self, name: &str) -> Option<TypeValue> {
        self.values.get(name).cloned()
    }

    pub fn decls(&self) -> &[MetaInfo] {
        &self.decls
    }
}

pub fn register_all(ctx: &mut TypeBuiltinsContext) {
    ctx.register_decl(TYPE_MODULE_META);
    for (name, value) in registry().into_inner() {
        ctx.register_value(name, value);
    }
    // A module is one record value in the type context. Building it from the
    // module's own registry keeps its members from being replaced by a short
    // name another module happens to share (`With`, `Has`, ...).
    for (module, values) in [
        ("Patterns", patterns::registry().into_inner()),
        ("Effects", effects::registry().into_inner()),
        ("Nominals", nominals::registry().into_inner()),
        ("Units", units::registry().into_inner()),
        ("Concepts", concepts::registry().into_inner()),
    ] {
        let fields: Vec<(ConstValue, Box<TypeValue>)> = values
            .iter()
            .map(|(name, value)| {
                (
                    ConstValue::String(name.as_bytes().to_vec().into_boxed_slice()),
                    Box::new(value.clone()),
                )
            })
            .collect();
        // Keep each member under its qualified name too: a module member can be
        // a userdata value whose `Type` materialization is not the value itself.
        for (name, value) in values {
            let qualified = format!("{module}.{name}").into_boxed_str();
            ctx.register_value(qualified, value);
        }
        ctx.register_value(module, DukaType::TypeTable(fields, None));
    }
}

/// The members a union, tuple or record holds, or `None` for anything else.
fn member_types(t: &Type) -> Option<Vec<Type>> {
    match &(t).kind {
        TypeKind::Union(us) => Some(us.to_vec()),
        TypeKind::Tuple(items, _) => Some(items.clone()),
        TypeKind::Record(fields, _) => Some(fields.iter().map(|(_, v)| (**v).clone()).collect()),
        _ => None,
    }
}

duka_builtin_type_def! {
    type mod type_context
    name "type-context"
    doc "Builtins for type-context"
    flags(@feature("type-context"))

    fn {
        #[duka_builtin(
            doc = "Hand a type back while keeping the constraints its evaluation contributed",
            params(what: type),
            env,
            flags(@keywordish())
        )]
        fn provide(__env: &mut TypeNativeApi<'_>, v: Box<[TypeValue]>) -> TypeResult {
            if v.len() != 1 {
                return Err("provide expects exactly one argument".to_owned());
            }
            let constraints = match __env.marks.and_then(|m| m.first()).map(|r| r.start) {
                Some(start) => __env.take_contributed(start),
                None => vec![],
            };
            __env.provided.extend(constraints.iter().cloned());
            Ok((v.into_iter().next().expect("Checked"), constraints))
        },
        #[duka_builtin(
            doc = "Fail a concept goal with a reason",
            params(reason: type),
            flags(@keywordish())
        )]
        fn fail(v: Box<[TypeValue]>) -> TypeResult {
            let reason = v.into_iter().next().unwrap_or_else(|| tv!(Type::Nil));
            Ok((concept_err(reason), vec![]))
        },

        #[duka_builtin(doc = "Throw an error with a message", count = 1)]
        fn Error(v: Box<[TypeValue]>) -> TypeResult {
            Err(v[0].to_string())
        },

        #[duka_builtin(doc = "If A isn't true, throws an error with message B", count = 2)]
        fn Assert(v: Box<[TypeValue]>) -> TypeResult {
            let ty = v[0].to_type();
            let value = if matches!( &(ty).kind, TypeKind::Literal(ConstValue::Bool(true))) {
                tv!(ty)
            } else {
                return Err(v[1].to_string());
            };
            plain(value)
        },

        #[duka_builtin(doc = "Stringify a type", params(T: type))]
        fn Stringify(v: Box<[TypeValue]>) -> TypeResult {
            plain(tv!(
                Type::Literal(ConstValue::String(
                    v[0].to_string().into_bytes().into_boxed_slice()
                ))
            ))
        },

        #[duka_builtin(doc = "Pack types from type array into a union type", count = 1)]
        fn Union(v: Box<[TypeValue]>) -> TypeResult {
            let t = v[0].to_type();
            if let TypeKind::Tuple(types, rest) = &(t).kind {
                let mut types = types.clone();
                if let Some(tail) = rest {
                    types.push((**tail).clone());
                }
                plain(tv!(Type::Union(types.into_boxed_slice())))
            } else {
                plain(v.into_iter().next().expect("Checked"))
            }
        },

        #[duka_builtin(doc = "Unpack a union type", count = 1)]
        fn Unpack(v: Box<[TypeValue]>) -> TypeResult {
            let t = v[0].to_type();
            if let TypeKind::Union(types) = &(t).kind {
                plain(tv!(Type::TypeTuple(types.clone().into_vec(), None)))
            } else {
                plain(v.into_iter().next().expect("Checked"))
            }
        },

        #[duka_builtin(doc = "The element type of an array, table or tuple type", count = 1)]
        fn Elem(v: Box<[TypeValue]>) -> TypeResult {
            plain(tv!(match &(v[0].to_type()).kind {
                TypeKind::Array(Some(inner)) => (**inner).clone(),
                TypeKind::Array(None) => Type::Any,
                TypeKind::Table(_, Some(value), _) => (**value).clone(),
                TypeKind::Table(_, None, _) => Type::Any,
                TypeKind::Tuple(items, rest) => items
                    .iter()
                    .cloned()
                    .chain(rest.as_deref().map(|t| t.clone()))
                    .reduce(|a, b| a | b)
                    .unwrap_or(Type::Any),
                // an iterator's yields are not a part of its type here
                TypeKind::Function(_) => Type::Any,
                other => DukaType::new(other.clone()),
            }))
        },

        #[duka_builtin(doc = "The keys of a record or table type as literal types", count = 1)]
        fn Keys(v: Box<[TypeValue]>) -> TypeResult {
            let keys: Vec<Type> = match &(v[0].to_type()).kind {
                TypeKind::Record(fields, _) => fields
                    .iter()
                    .map(|(k, _)| match k {
                        ConstValue::String(s) => Type::Literal(ConstValue::String(s.clone())),
                        other => Type::Literal(other.clone()),
                    })
                    .collect(),
                TypeKind::Table(key, _, _) => key
                    .as_deref()
                    .map(|k| vec![k.clone()])
                    .unwrap_or_default(),
                _ => vec![],
            };
            plain(tv!(Type::TypeTuple(keys, None)))
        },

        #[duka_builtin(doc = "Whether A is an iterable type value", count = 1)]
        fn IsIterable(v: Box<[TypeValue]>) -> TypeResult {
            plain(tv!(
                Type::Literal(ConstValue::Bool(
                    matches!( v[0].as_type().map(|t| &t.kind), Some(
                        TypeKind::Record(..) | TypeKind::Tuple(..) | TypeKind::Object { .. }
                    ))
                ))
            ))
        },

        #[duka_builtin(doc = "Whether B is a sub type of A", params(A: type, B: type))]
        fn IsSubType(v: Box<[TypeValue]>) -> TypeResult {
            let constraints = vec![Constraint::Sub(Subject::Arg(1), v[1].to_type())];
            Ok((
                tv!(Type::Literal(ConstValue::Bool(v[1].accepts(&v[0])))),
                constraints,
            ))
        },

        #[duka_builtin(doc = "A type with nil taken out of it", params(T: type))]
        fn NonNil(v: Box<[TypeValue]>) -> TypeResult {
            let constraints = vec![Constraint::IsNot(Subject::Arg(0), Type::Nil)];
            Ok((tv!(v[0].to_type().nonnilable()), constraints))
        },

        #[duka_builtin(doc = "Get the super type of a type value in type context", params(T: type))]
        fn Abstract(v: Box<[TypeValue]>) -> TypeResult {
            let ty = v.into_iter().next().expect("Checked");
            plain(tv!(match &(ty.to_type()).kind {
                TypeKind::Literal(l) => l.type_of(),
                TypeKind::Record(..) => Type::Table(None, None, None),
                TypeKind::Tuple(..) => Type::Array(None),
                TypeKind::Param(..) => Type::Any,
                a => DukaType::new(a.clone())
            }))
        },

        #[duka_builtin(doc = "Whether A is in B", params(A: type, B: type))]
        fn In(v: Box<[TypeValue]>) -> TypeResult {
            if let Some(other) = &v[0].as_type() {
                if let Some(TypeKind::Union(types)) = v[1].as_type().map(|t| &t.kind) {
                    return plain(tv!(Type::Literal(ConstValue::Bool(types.contains(other)))))
                }
                else if let Some(TypeKind::Tuple(types, _)) = v[1].as_type().map(|t| &t.kind) {
                    return plain(tv!(Type::Literal(ConstValue::Bool(types.contains(other)))))
                }
                else if let Some(TypeKind::Record(types, _)) = v[1].as_type().map(|t| &t.kind) &&
                    let TypeKind::Literal(c) = &(other).kind
                {
                    return plain(tv!(Type::Literal(ConstValue::Bool(types.iter().any(|i| &i.0 == c)))))
                }
            }
            plain(tv!(Type::Literal(ConstValue::Bool(false))))
        },

        #[duka_builtin(doc = "Whether the function type has var-arg parameter", params(F: function))]
        fn HasVarArg(v: Box<[TypeValue]>) -> TypeResult {
            plain(tv!(if let Some(TypeKind::Function(Some(ft))) = v[0].as_type().map(|t| &t.kind) {
                Type::Literal(ConstValue::Bool(ft.var_arg))
            } else {
                Type::Literal(ConstValue::Bool(false))
            }))
        },

        #[duka_builtin(doc = "Whether the function type has var-arg returns", params(F: function))]
        fn HasRetVarArg(v: Box<[TypeValue]>) -> TypeResult {
            plain(tv!(if let Some(TypeKind::Function(Some(ft))) = v[0].as_type().map(|t| &t.kind) {
                Type::Literal(ConstValue::Bool(ft.return_var_arg.is_some()))
            } else {
                Type::Literal(ConstValue::Bool(false))
            }))
        },

        #[duka_builtin(doc = "Build a function type", params(args: type, var_arg: const Type::Bool, rets: type, var_ret: const Type::Bool))]
        fn BuildFunction(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let args = v.next().expect("Checked");
            let var_arg = v.next().expect("Checked");
            let rets = v.next().expect("Checked");
            let var_ret = v.next().expect("Checked");

            fn deal(tv: TypeValue) -> Box<[Type]> {
                match &(tv.without_tag()).kind {
                    tvp!(ty) => match &(ty).kind {
                        TypeKind::Tuple(t, _) => t.clone().into_boxed_slice(),
                        TypeKind::Never => [].into(),
                        other => [DukaType::new(other.clone())].into()
                    },
                    _ => [].into()
                }
            }

            plain(
                tv!(Type::Function(Some(
                    FunctionType {
                        params: deal(args),
                        var_arg: matches!(var_arg.without_tag().to_type().kind, TypeKind::Literal(ConstValue::Bool(true))),
                        returns: deal(rets),
                        return_var_arg : matches!(var_ret.without_tag().to_type().kind, TypeKind::Literal(ConstValue::Bool(true))).then(|| Box::new(Type::Any)),
                        ..Default::default()
                    }
                )))
            )
        },

        #[duka_builtin(doc = "Bind the leading parameters of F, leaving a function over the rest", params(F: function, Bound: type))]
        fn Curry(v: Box<[TypeValue]>) -> TypeResult {
            let f = v[0].to_type();
            let bound = v[1].to_type();
            let TypeKind::Function(Some(ft)) = &((f)).kind else {
                return plain(tv!(Type::Any));
            };
            let n = match &(bound).kind {
                TypeKind::Tuple(items, _) => items.len(),
                TypeKind::Nil => 0,
                _ => 1,
            };
            let take = n.min(ft.params.len());
            let rest: Box<[Type]> = ft.params[take..].to_vec().into_boxed_slice();
            plain(tv!(Type::Function(Some(FunctionType {
                params: rest,
                required_params: ft.required_params.map(|r| r.saturating_sub(take)),
                var_arg: ft.var_arg,
                var_arg_bind: ft.var_arg_bind.clone(),
                returns: ft.returns.clone(),
                return_var_arg: ft.return_var_arg.clone(),
                return_var_arg_bind: ft.return_var_arg_bind.clone(),
                type_vars: ft.type_vars.clone(),
                decl: ft.decl.clone(),
                effects: ft.effects,
            }))))
        },

        #[duka_builtin(doc = "Remove B in union or type array A", params(A: type, B: type))]
        fn Exclude(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let first = v.next().expect("Checked");
            let second = v.next().expect("Checked");
            if let Some(t) = second.as_type() {
                match &(first).kind {
                    tvp!(TypeKind::Union(types)) if types.contains(t) => {
                        let kept: Vec<Type> = types.into_iter().filter(|i| *i != t).cloned().collect();
                        return plain(tv!(Type::from_union_kept(kept)))
                    },
                    tvp!(TypeKind::Tuple(types, _)) if types.contains(t) => {
                        let kept: Vec<Type> = types.into_iter().filter(|i| *i != t).cloned().collect();
                        return plain(tv!(Type::from_tuple_kept(kept)))
                    },
                    _ => ()
                }
            }
            plain(first)
        },

        #[duka_builtin(doc = "Return true if literal string type A ends with B", params(A: const Type::String, B: const Type::String))]
        fn EndsWith(v: Box<[TypeValue]>) -> TypeResult {
            plain(tv!(
                if let Some(TypeKind::Literal(ConstValue::String(tar))) = v[0].as_type().map(|t| &t.kind) && let Some(TypeKind::Literal(ConstValue::String(end))) = v[1].as_type().map(|t| &t.kind) {
                    let tar = get_str(&tar)?;
                    let end = get_str(&end)?;
                    Type::Literal(ConstValue::Bool(tar.ends_with(end)))
                } else {
                    Type::Literal(ConstValue::Bool(false))
                },
            ))
        },

        #[duka_builtin(doc = "Return true if literal string type A starts with B", params(A: const Type::String, B: const Type::String))]
        fn StartsWith(v: Box<[TypeValue]>) -> TypeResult {
            plain(tv!(
                if let Some(TypeKind::Literal(ConstValue::String(tar))) = v[0].as_type().map(|t| &t.kind) && let Some(TypeKind::Literal(ConstValue::String(start))) = v[1].as_type().map(|t| &t.kind) {
                    let tar = get_str(&tar)?;
                    let start = get_str(&start)?;
                    Type::Literal(ConstValue::Bool(tar.starts_with(start)))
                } else {
                    Type::Literal(ConstValue::Bool(false))
                },
            ))
        },

        #[duka_builtin(doc = "Remove an element in type tuple or type table by its index or key", params(A: type, B: type))]
        fn Remove(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let first = tv!(v.next().expect("Checked").to_type());
            let second = v.next().expect("Checked").without_tag();
            plain(match (first.kind, second.kind) {
                (tvp!(TypeKind::Tuple(mut t, rest)), tvp!(TypeKind::Literal(ConstValue::Int(idx)))) => {
                    // a negative index counts back from the tail; either end that
                    // leaves no element is reported rather than removed
                    let at = usize::try_from(idx)
                        .ok()
                        .or_else(|| (t.len() as i64).checked_add(idx as i64).and_then(|i| usize::try_from(i).ok()))
                        .filter(|&at| at < t.len());
                    let Some(at) = at else {
                        return Err(format!(
                            "index {idx} is out of range for a tuple of length {}",
                            t.len()
                        ));
                    };
                    t.remove(at);
                    tv!(Type::TypeTuple(t, rest))
                },
                (tvp!(TypeKind::Record(mut t, mt)), tvp!(TypeKind::Literal(key))) => {
                    t.retain(|v| v.0 != key);
                    tv!(Type::TypeTable(t, mt))
                },
                (other, _) => DukaType::new(other)
            })
        },

        #[duka_builtin(doc = "Insert new element to the head of a type tuple or type table", params(A: type, B: type))]
        fn AppendHead(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let first = v.next().expect("Checked").without_tag();
            let second = v.next().expect("Checked");
            plain(match first.kind {
                tvp!(TypeKind::Tuple(mut t, rest)) => {
                    t.insert(0, second.to_type());
                    tv!(Type::TypeTuple(t, rest))
                },
                tvp!(TypeKind::Record(mut t, mt)) => {
                    if let Some(TypeKind::Literal(cv)) = second.as_type().map(|t| &t.kind) {
                        let val = v.next().unwrap_or_default().to_type();
                        t.insert(0, (cv.clone(), Box::new(val)));
                    }
                    tv!(Type::TypeTable(t, mt))
                },
                other => DukaType::new(other)
            })
        },

        #[duka_builtin(doc = "Append new element to type tuple or type table", params(A: type, B: type))]
        fn Append(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let first = v.next().expect("Checked").without_tag();
            let second = v.next().expect("Checked");
            plain(match first.kind {
                tvp!(TypeKind::Tuple(mut t, rest)) => {
                    t.push(second.to_type());
                    tv!(Type::TypeTuple(t, rest))
                },
              tvp!(TypeKind::Record(mut t, mt)) => {
                    if let Some(TypeKind::Literal(cv)) = second.as_type().map(|t| &t.kind) {
                        let val = v.next().unwrap_or_default().to_type();
                        t.push((cv.clone(), Box::new(val)));
                    }
                    tv!(Type::TypeTable(t, mt))
                },
                other => DukaType::new(other)
            })
        },

        #[duka_builtin(doc = "Slice string literal type A with start index B and optional end index C", count = 2)]
        fn Slice(v: Box<[TypeValue]>) -> TypeResult {
            plain(tv!(
                if let Some(TypeKind::Literal(ConstValue::String(tar))) = v[0].as_type().map(|t| &t.kind) && let Some(TypeKind::Literal(ConstValue::Int(start))) = v[1].as_type().map(|t| &t.kind) {
                    let start = *start as usize;
                    let tar = get_str(&tar)?;
                    Type::Literal(ConstValue::String(if let Some(TypeKind::Ext(crate::analyzer::typevalue::TypeLeaf::Final(::duka_shared::dtype::DukaType { kind: TypeKind::Literal(ConstValue::Int(end)), .. }))) = v.get(2).map(|t| &t.kind) {
                        let end = *end as usize;
                        &tar[start..end]
                    } else {
                        &tar[start..]
                    }.as_bytes().into()))
                } else {
                    return plain(v.into_iter().next().expect("Checked"))
                },
            ))
        },

        #[duka_builtin(doc = "Split string literal type A by separator string literal type B", count = 2)]
        fn Split(v: Box<[TypeValue]>) -> TypeResult {
            plain(tv!(
                if let Some(TypeKind::Literal(ConstValue::String(tar))) = v[0].as_type().map(|t| &t.kind) && let Some(TypeKind::Literal(ConstValue::String(sep))) = v[1].as_type().map(|t| &t.kind) {
                    let tar = get_str(&tar)?;
                    let sep = get_str(&sep)?;
                    Type::TypeTuple(
                        tar.split(sep).map(|i| Type::Literal(ConstValue::String(i.as_bytes().into()))).collect(),
                        None,
                    )
                } else {
                    return plain(v.into_iter().next().expect("Checked"))
                },
            ))
        },

        #[duka_builtin(doc = "Convert a string literal type into uppercase", params(T: const Type::String))]
        fn Uppercase(v: Box<[TypeValue]>) -> TypeResult {
            plain(tv!(
                if let Some(TypeKind::Literal(ConstValue::String(str))) = v[0].as_type().map(|t| &t.kind) {
                    Type::Literal(ConstValue::String(
                        str.iter().map(|b| b.to_ascii_uppercase()).collect(),
                    ))
                } else {
                    return plain(v.into_iter().next().expect("Checked"))
                },
            ))
        },

        #[duka_builtin(doc = "Capitalize a string literal type", params(T: const Type::String))]
        fn Capitalize(v: Box<[TypeValue]>) -> TypeResult {
            plain(tv!(
                if let Some(TypeKind::Literal(ConstValue::String(str))) = v[0].as_type().map(|t| &t.kind) {
                    Type::Literal(ConstValue::String(
                        str.iter().enumerate().map(|(i, b)| if i == 0 { b.to_ascii_uppercase() } else { *b }).collect(),
                    ))
                } else {
                    return plain(v.into_iter().next().expect("Checked"))
                },
            ))
        },

        #[duka_builtin(doc = "Uncapitalize a string literal type", params(T: const Type::String))]
        fn Uncapitalize(v: Box<[TypeValue]>) -> TypeResult {
            plain(tv!(
                if let Some(TypeKind::Literal(ConstValue::String(str))) = v[0].as_type().map(|t| &t.kind) {
                    Type::Literal(ConstValue::String(
                        str.iter().enumerate().map(|(i, b)| if i == 0 { b.to_ascii_lowercase() } else { *b }).collect(),
                    ))
                } else {
                    return plain(v.into_iter().next().expect("Checked"))
                },
            ))
        },

        #[duka_builtin(doc = "Convert a string literal type into lowercase", params(T: const Type::String))]
        fn Lowercase(v: Box<[TypeValue]>) -> TypeResult {
            plain(tv!(
                if let Some(TypeKind::Literal(ConstValue::String(str))) = v[0].as_type().map(|t| &t.kind) {
                    Type::Literal(ConstValue::String(
                        str.iter().map(|b| b.to_ascii_lowercase()).collect(),
                    ))
                } else {
                    return plain(v.into_iter().next().expect("Checked"))
                },
            ))
        },

        #[duka_builtin(doc = "Search a RegEx pattern in a string literal type", params(A: const Type::String, B: const Type::String))]
        fn Regex(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let first = v.next().expect("Checked");
            let second = v.next().expect("Checked");
            if let TypeKind::Literal(ConstValue::String(pat)) = &(first.to_type()).kind && let TypeKind::Literal(ConstValue::String(who)) = &(second.to_type()).kind {
                let pat = get_str(&pat)?;
                let who2 = get_str(&who)?;
                let mac = regex::Runner::new(&regex::compile(pat).map_err(|e| e.to_string())?).search(who2, 0);
                plain(tv!(Type::TypeTuple(
                    mac.map(|v| v.captures.into_iter().map(|i| Type::Literal(ConstValue::String(who[i.0..i.1].into()))).collect()).unwrap_or_default(),
                    None,
                )))
            } else {
                plain(second)
            }
        },

        #[duka_builtin(doc = "Whether A is a member of union, tuple or record B", count = 2)]
        fn NotIn(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let first = v.next().expect("Checked").to_type();
            let second = v.next().expect("Checked").to_type();
            let Some(members) = member_types(&second) else {
                return Ok((
                    tv!(Type::Never),
                    vec![Constraint::Never(Subject::Arg(0))],
                ));
            };
            let value = if members.contains(&first) {
                Type::Never
            } else {
                first
            };
            let constraints: Vec<Constraint> = members
                .into_iter()
                .map(|m| Constraint::IsNot(Subject::Arg(0), m))
                .collect();
            Ok((tv!(value), constraints))
        },

        #[duka_builtin(doc = "Narrow A when A has a member called B", params(A: type, B: type), env)]
        fn Has(__env: &mut TypeNativeApi<'_>, v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let first = v.next().expect("Checked").to_type();
            let second = v.next().expect("Checked").to_type();
            let TypeKind::Literal(ConstValue::String(name)) = &((second)).kind else {
                return plain(tv!(Type::Any));
            };
            let name = get_str(&name)?;
            // A class names its members by id rather than by what it declares,
            // so the question is answered off the class table when the type is
            // one; everything else is answered by the type itself.
            let value = if matches!( &(first).kind, TypeKind::Object { .. } | TypeKind::Union(_) | TypeKind::Recursive(_)) {
                if __env.has_member(&first, &name) {
                    first
                } else {
                    Type::Never
                }
            } else if first.field(name).is_some() {
                first
            } else if matches!( &(first).kind, TypeKind::Table(..) | TypeKind::Param(_) | TypeKind::Any) {
                // a table holds whatever was put in it, and a variable is not
                // decided -- the same reading the flow gives the constraint
                first
            } else {
                Type::Never
            };
            let constraints = vec![
                Constraint::Has(Subject::Arg(0), name.to_owned().into_boxed_str())
            ];
            Ok((tv!(value), constraints))
        },

        #[duka_builtin(doc = "A if it answers, otherwise B -- one of the two, whichever answers", params(A: type, B: type), env)]
        fn Any(__env: &mut TypeNativeApi<'_>, v: Box<[TypeValue]>) -> TypeResult {
            if let Some(marks) = __env.marks {
                compose_contributions(__env.contributed, "Any", &v, marks);
            }
            let mut v = v.into_iter();
            let a = v.next().expect("Checked").to_type();
            let b = v.next().expect("Checked").to_type();
            let narrowed = match (a.clone(), b.clone()) {
                (a, _) if !concept_holds(&a) => b,
                (_, b) if !concept_holds(&b) => a,
                (a, b) => match (obligation(&a), obligation(&b)) {
                    (Some(_), None) => a,
                    (None, Some(_)) => b,
                    _ => a | b,
                },
            };
            plain(tv!(if concept_holds(&narrowed) {
                narrowed
            } else {
                Type::Never
            }))
        },

        #[duka_builtin(doc = "Narrow A when both answer -- either side may be the one that narrowed", params(A: type, B: type), env)]
        fn All(__env: &mut TypeNativeApi<'_>, v: Box<[TypeValue]>) -> TypeResult {
            if let Some(marks) = __env.marks {
                compose_contributions(__env.contributed, "All", &v, marks);
            }
            let mut v = v.into_iter();
            let a = v.next().expect("Checked").to_type();
            let b = v.next().expect("Checked").to_type();
            if !concept_holds(&a) || !concept_holds(&b) {
                return plain(tv!(Type::Never));
            }
            plain(tv!(match (obligation(&a), obligation(&b)) {
                (Some(_), None) => b,
                (None, Some(_)) => a,
                _ => a & b,
            }))
        },

        #[duka_builtin(doc = "Whether given type is a type tuple", count = 1)]
        fn IsTuple(v: Box<[TypeValue]>) -> TypeResult {
            plain(tv!(Type::Literal(ConstValue::Bool(matches!( &(v.into_iter().next().expect("Checked").to_type()).kind, TypeKind::Tuple(..))))))
        },

        #[duka_builtin(doc = "Narrow A when C does not answer -- impossible once C does", params(A: type, C: type), env)]
        fn Not(__env: &mut TypeNativeApi<'_>, v: Box<[TypeValue]>) -> TypeResult {
            if let Some(marks) = __env.marks {
                compose_contributions(__env.contributed, "Not", &v, marks);
            }
            let mut v = v.into_iter();
            let a = v.next().expect("Checked").to_type();
            let c = v.next().expect("Checked").to_type();
            plain(tv!(if concept_holds(&c) {
                Type::Never
            } else {
                a
            }))
        },

        #[duka_builtin(doc = "Whether the given type tuple is checking types loosely (etc [bool, string, ...] returns true)", count = 1)]
        fn IsLoosely(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let t = v.next().expect("Checked").to_type();
            plain(tv!(
                Type::Literal(ConstValue::Bool(
                    matches!( &(t).kind, TypeKind::Tuple(_, Some(_)))
                ))
            ))
        },

        #[duka_builtin(doc = "Mark a non-readonly type", count = 1)]
        fn Mutable(v: Box<[TypeValue]>) -> TypeResult {
            let base = v[0].to_type();
            let mut modified = DukaType::from_type(&base);
            modified.modifiers.immutability = Some(Immutability::Mutable);
            plain(tv!(Type::Modified(modified)))
        },

        #[duka_builtin(doc = "Create a deep readonly type", count = 1)]
        fn Readonly(v: Box<[TypeValue]>) -> TypeResult {
            let base = v[0].to_type();
            let mut modified = DukaType::from_type(&base);
            modified.modifiers.immutability = Some(Immutability::Deep);
            plain(tv!(Type::Modified(modified)))
        },

        #[duka_builtin(doc = "Create a shallow readonly type", count = 1)]
        fn ShallowReadonly(v: Box<[TypeValue]>) -> TypeResult {
            let base = v[0].to_type();
            let mut modified = DukaType::from_type(&base);
            modified.modifiers.immutability = Some(Immutability::Shallow);
            plain(tv!(Type::Modified(modified)))
        },

        #[duka_builtin(doc = "Get metatable type", count = 1)]
        fn GetMetatable(v: Box<[TypeValue]>) -> TypeResult {
            if let TypeKind::Record(_, mt) = &(v[0].untag()).kind {
                return plain(mt.as_deref().cloned().unwrap_or(DukaType::Nil));
            }
            let t = v[0].to_type();
            plain(tv!(match &(t).kind {
                TypeKind::Record(_, mt) => mt.as_deref().cloned().unwrap_or_default(),
                TypeKind::Table(.., mt) => mt.as_deref().cloned().unwrap_or_default(),
                TypeKind::Object { mt, .. } => mt.as_deref().cloned().unwrap_or_default(),
                other => {
                    return Err(format!(
                        "GetMetatable takes a table or object type, got {}",
                        other
                    ))
                }
            }))
        },
        #[duka_builtin(doc = "Attach metatable MT to T, or take it off when MT is nil", count = 2)]
        fn WithMetatable(v: Box<[TypeValue]>) -> TypeResult {
            let arg1 = v[1].untag().clone();
            let mt: Option<Box<DukaType<TypeLeaf>>> = match &arg1.kind {
                TypeKind::Nil => None,
                TypeKind::Ext(TypeLeaf::Final(t)) if t.kind == TypeKind::Nil => None,
                _ => Some(Box::new(arg1)),
            };
            if let TypeKind::Record(fields, _) = &v[0].untag().kind {
                return plain(DukaType::TypeTable(fields.clone(), mt));
            }
            let t = v[0].to_type();
            let mt: Option<Box<Type>> = mt.map(|m| Box::new(m.to_type()));
            plain(tv!(match &t.kind {
                TypeKind::Record(fields, _) => Type::TypeTable(fields.clone(), mt),
                TypeKind::Table(k, v, _) => Type::Table(k.clone(), v.clone(), mt),
                TypeKind::Object { id, name, base, args, module, .. } => Type::Object(
                    *id, name.clone(), *base, args.clone(), module.clone(), mt,
                ),
                other => return Err(format!("WithMetatable takes a table or object type, got {}", other)),
            }))
        },
        #[duka_builtin(doc = "Get the kind of given type", count = 1)]
        fn KindOf(v: Box<[TypeValue]>) -> TypeResult {
            plain(tv!(Type::Literal(ConstValue::String(
                if has_typefn_value(&v[0]) {
                    Kind::<NoExt>::TypeFn(None)
                        .simple_name_of()
                        .into_bytes()
                        .into_boxed_slice()
                } else {
                    match &(v[0].to_type()).kind {
                        TypeKind::Literal(cv) => Kind::LiteralType(cv.type_of().into()),
                        ty => Kind::OfType(DukaType::new(ty.clone()))
                    }.simple_name_of().into_bytes().into_boxed_slice()
                })
            )))
        },
        #[duka_builtin(doc = "View a table type as a Bang userdata carrying it as its metatable", count = 1)]
        fn Bang(v: Box<[TypeValue]>) -> TypeResult {
            let source = v[0].untag().to_type();
            if !matches!( &(source).kind, TypeKind::Record(..)) {
                return Err(format!(
                    "Bang takes a table type, got {}",
                    source
                ));
            }
            plain(tv!(Type::UserData(
                ctype::BANG_TRAIT.into(),
                Some(Box::new(source))
            )))
        },
    }

    mod { patterns, effects, nominals, units, concepts }
}

pub use self::TYPE_MODULE_META as TYPE_BUILTINS_META;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::ScopeAnalysis;
    use crate::analyzer::typevalue::{TypeClosure, TypeLeaf, tv};
    use duka_shared::docs::MetaItemInfo;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn call_value(value: TypeValue, args: Box<[Type]>) -> Result<Type, String> {
        let TypeKind::Ext(TypeLeaf::Closure(c)) = value.kind else {
            return Err("not a function".to_owned());
        };
        let TypeClosure::Rust { func, .. } = *c else {
            return Err("not a function".to_owned());
        };
        let args = args
            .into_iter()
            .map(tv)
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let contributed = Rc::new(RefCell::new(Vec::new()));
        let mut provided = Vec::new();
        let mut env = TypeNativeApi::new(&contributed, &mut provided, None, &[], &[], None);
        func.call(&mut env, args).map(|(v, _)| v.to_type())
    }

    fn apply(name: &str, args: Box<[Type]>) -> Result<Type, String> {
        let ctx = TypeBuiltinsContext::with_builtins();
        let value = ctx.value(name).ok_or_else(|| "missing".to_owned())?;
        call_value(value, args)
    }

    /// The effects functions live in their own type module; read them from it
    /// rather than from the flattened root registry, where short names like
    /// `With` and `Has` collide with the other sub modules.
    fn apply_effects(name: &str, args: Box<[Type]>) -> Result<Type, String> {
        let registry = super::effects::registry();
        let value = registry
            .get(&name)
            .cloned()
            .ok_or_else(|| "missing".to_owned())?;
        call_value(value, args)
    }

    fn obj() -> Type {
        Type::Object(0, "A".into(), None, [].into(), None, None)
    }

    /// A `params(name: kind)` entry is enforced on the way in and reads back
    /// from the meta table: the declaration is the whole of what a reader sees.
    #[test]
    fn a_type_function_checks_its_parameter_kinds() {
        assert!(
            apply("HasVarArg", [Type::Function(None)].into()).is_ok(),
            "a function type is what the parameter asks for"
        );
        let why = apply("HasVarArg", [Type::Int].into()).expect_err("an int is not a function");
        assert!(why.contains("Expected function"), "{why}");

        let MetaItemInfo::Module { inner } = &super::TYPE_MODULE_META.info else {
            panic!("a type builtin module");
        };
        let meta = inner
            .iter()
            .find(|m| m.name == "HasVarArg")
            .expect("HasVarArg is declared");
        let MetaItemInfo::Type { params } = &meta.info else {
            panic!("a type function");
        };
        assert_eq!(params.len(), 1);
        assert_eq!(params[0].name, "F");
        assert_eq!(params[0].kind, "function");

        // A function written with `count` still reads back, positionally named.
        let positional = inner
            .iter()
            .find(|m| m.name == "Remove")
            .expect("Remove is declared");
        let MetaItemInfo::Type { params } = &positional.info else {
            panic!("a type function");
        };
        assert_eq!(params.len(), 2);
        assert_eq!(params[0].name, "A");
        assert_eq!(params[0].kind, "type");
    }

    #[test]
    fn a_user_registered_type_builtin_is_injected() {
        use crate::analyzer::prelude::inject_type_builtins;

        let mut ctx = TypeBuiltinsContext::new();
        ctx.register_func(
            "MyConst",
            "a user type builtin",
            &[],
            TypeFunctionBuiltin::Plain(|_| plain(tv!(Type::Int))),
        );

        let mut analysis = ScopeAnalysis::default();
        inject_type_builtins(&mut analysis, &Default::default(), &ctx);

        assert!(analysis.symbols.lookup_anywhere("MyConst").is_some());
        let value = analysis.type_values.get("MyConst").expect("declared");
        let TypeKind::Ext(TypeLeaf::Closure(c)) = &value.kind else {
            panic!("the registered builtin is a closure");
        };
        let TypeClosure::Rust { func, .. } = &**c else {
            panic!("the registered builtin is a Rust closure");
        };
        let contributed = Rc::new(RefCell::new(Vec::new()));
        let mut provided = Vec::new();
        let mut env = TypeNativeApi::new(&contributed, &mut provided, None, &[], &[], None);
        let (result, _) = func.call(&mut env, [].into()).expect("call");
        assert_eq!(result.to_type(), Type::Int);
    }

    #[test]
    fn a_user_builtin_can_shadow_a_shipped_one() {
        use crate::analyzer::prelude::inject_type_builtins;

        let mut ctx = TypeBuiltinsContext::with_builtins();
        ctx.register_func(
            "Elem",
            "a replacement for Elem",
            &[],
            TypeFunctionBuiltin::Plain(|_| plain(tv!(Type::Bool))),
        );
        let mut analysis = ScopeAnalysis::default();
        inject_type_builtins(&mut analysis, &Default::default(), &ctx);

        let value = analysis.type_values.get("Elem").expect("declared");
        let TypeKind::Ext(TypeLeaf::Closure(c)) = &value.kind else {
            panic!("the registered builtin is a closure");
        };
        let TypeClosure::Rust { func, .. } = &**c else {
            panic!("the registered builtin is a Rust closure");
        };
        let contributed = Rc::new(RefCell::new(Vec::new()));
        let mut provided = Vec::new();
        let mut env = TypeNativeApi::new(&contributed, &mut provided, None, &[], &[], None);
        let (result, _) = func.call(&mut env, [tv(Type::Int)].into()).expect("call");
        assert_eq!(result.to_type(), Type::Bool);
    }

    #[test]
    fn with_metatable_attaches_to_table_and_object() {
        let mt = Type::TypeTable(vec![], None);
        let on_table = apply(
            "WithMetatable",
            [Type::Table(None, None, None), mt.clone()].into(),
        )
        .expect("table accepts a metatable");
        assert_eq!(
            on_table,
            Type::Table(None, None, Some(Box::new(mt.clone())))
        );
        let on_obj =
            apply("WithMetatable", [obj(), mt.clone()].into()).expect("object accepts a metatable");
        let mut want = obj();
        if let TypeKind::Object { mt: slot, .. } = &mut want.kind {
            *slot = Some(Box::new(mt));
        }
        assert_eq!(on_obj, want);
    }

    #[test]
    fn with_metatable_nil_takes_it_off() {
        let had = Type::Table(None, None, Some(Box::new(Type::Int)));
        assert_eq!(
            apply("WithMetatable", [had, Type::Nil].into()).expect("nil detaches"),
            Type::Table(None, None, None)
        );
    }

    #[test]
    fn with_metatable_rejects_other_types() {
        assert!(apply("WithMetatable", [Type::Int, Type::Nil].into()).is_err());
    }

    #[test]
    fn effects_read_write_and_merge_through_tables() {
        use duka_shared::effects::{Effect, EffectFlags, EffectParamFlags, EffectSet};

        fn str_key(name: &str) -> ConstValue {
            ConstValue::String(name.as_bytes().into())
        }

        let held = FunctionType {
            effects: Some(EffectSet {
                yes: EffectFlags::from(Effect::Mutable),
                no: EffectFlags::from(Effect::Throw),
                params: EffectParamFlags::empty(),
            }),
            ..Default::default()
        };
        assert_eq!(
            apply_effects("Get", [Type::Function(Some(held.clone()))].into())
                .expect("effects read back"),
            Type::TypeTable(
                vec![
                    (
                        str_key("mutable"),
                        Box::new(Type::Literal(ConstValue::Bool(true)))
                    ),
                    (
                        str_key("throw"),
                        Box::new(Type::Literal(ConstValue::Bool(false)))
                    ),
                ],
                None
            )
        );

        let cleared = apply_effects(
            "Set",
            [Type::Function(Some(held.clone())), Type::Nil].into(),
        )
        .expect("nil takes the effects off");
        let TypeKind::Function(Some(ft)) = cleared.kind else {
            panic!("expected a function type back, got {cleared}");
        };
        assert_eq!(ft.effects, None);

        let merged = apply_effects(
            "Merge",
            [
                Type::Function(Some(held)),
                Type::TypeTable(
                    vec![(
                        str_key("throw"),
                        Box::new(Type::Literal(ConstValue::Bool(true))),
                    )],
                    None,
                ),
            ]
            .into(),
        )
        .expect("merge folds the table in");
        let TypeKind::Function(Some(ft)) = merged.kind else {
            panic!("expected a function type back, got {merged}");
        };
        let mut want = EffectSet {
            yes: EffectFlags::from(Effect::Mutable),
            no: EffectFlags::from(Effect::Throw),
            params: EffectParamFlags::empty(),
        };
        want.merge(&EffectSet {
            yes: EffectFlags::from(Effect::Throw),
            no: EffectFlags::empty(),
            params: EffectParamFlags::empty(),
        });
        assert_eq!(ft.effects, Some(want));

        let bad = Type::TypeTable(
            vec![(
                str_key("explode"),
                Box::new(Type::Literal(ConstValue::Bool(true))),
            )],
            None,
        );
        assert!(
            apply_effects(
                "Set",
                [Type::Function(Some(FunctionType::default())), bad].into()
            )
            .is_err(),
            "an unknown effect name is an error"
        );
    }

    #[test]
    fn effects_turn_single_atoms_and_meet_a_policy() {
        use duka_shared::effects::{Effect, EffectFlags, EffectParamFlags, EffectSet};

        fn name_arg(name: &str) -> Type {
            Type::Literal(ConstValue::String(name.as_bytes().into()))
        }

        fn field(name: &str, on: bool) -> (ConstValue, Box<Type>) {
            (
                ConstValue::String(name.as_bytes().into()),
                Box::new(Type::Literal(ConstValue::Bool(on))),
            )
        }

        let held = Type::Function(Some(FunctionType {
            effects: Some(EffectSet {
                yes: EffectFlags::from(Effect::Mutable),
                no: EffectFlags::from(Effect::Throw),
                params: EffectParamFlags::empty(),
            }),
            ..Default::default()
        }));

        let turned_on = apply_effects("With", [held.clone(), name_arg("throw")].into())
            .expect("an effect turns on");
        let TypeKind::Function(Some(ft)) = turned_on.kind else {
            panic!("expected a function type back, got {turned_on}");
        };
        assert_eq!(
            ft.effects,
            Some(EffectSet {
                yes: EffectFlags::from_bits(Effect::Mutable.bit() | Effect::Throw.bit()),
                no: EffectFlags::empty(),
                params: EffectParamFlags::empty(),
            })
        );

        let turned_off = apply_effects("Without", [held.clone(), name_arg("mutable")].into())
            .expect("an effect turns off");
        let TypeKind::Function(Some(ft)) = turned_off.kind else {
            panic!("expected a function type back, got {turned_off}");
        };
        assert_eq!(
            ft.effects,
            Some(EffectSet {
                yes: EffectFlags::empty(),
                no: EffectFlags::from_bits(Effect::Mutable.bit() | Effect::Throw.bit()),
                params: EffectParamFlags::empty(),
            })
        );

        let meets = |policy: Vec<(ConstValue, Box<Type>)>| {
            apply_effects("Has", [held.clone(), Type::TypeTable(policy, None)].into())
                .expect("policy checked")
        };
        assert_eq!(
            meets(vec![field("mutable", true)]),
            Type::Literal(ConstValue::Bool(true))
        );
        assert_eq!(
            meets(vec![field("throw", false)]),
            Type::Literal(ConstValue::Bool(true))
        );
        assert_eq!(
            meets(vec![field("throw", true)]),
            Type::Literal(ConstValue::Bool(false))
        );
        assert_eq!(
            meets(vec![field("external", true)]),
            Type::Literal(ConstValue::Bool(false))
        );
        assert_eq!(meets(vec![]), Type::Literal(ConstValue::Bool(true)));

        assert_eq!(
            apply_effects("Has", [held.clone(), Type::Nil].into()).expect("no policy, no claim"),
            Type::Literal(ConstValue::Bool(true))
        );
        let unknown = Type::Function(Some(FunctionType::default()));
        assert_eq!(
            apply_effects("Has", [unknown.clone(), Type::Nil].into()).expect("empty policy met"),
            Type::Literal(ConstValue::Bool(true))
        );
        assert_eq!(
            apply_effects(
                "Has",
                [
                    unknown,
                    Type::TypeTable(vec![field("external", true)], None)
                ]
                .into()
            )
            .expect("policy checked"),
            Type::Literal(ConstValue::Bool(false))
        );

        assert!(apply_effects("With", [held.clone(), name_arg("explode")].into()).is_err());
        assert!(apply_effects("With", [held.clone(), Type::Int].into()).is_err());
    }

    #[test]
    fn every_meta_name_is_in_the_registry() {
        fn walk(metas: &[duka_shared::docs::MetaInfo], out: &mut Vec<String>) {
            for m in metas {
                if let duka_shared::docs::MetaItemInfo::Module { inner } = &m.info {
                    walk(inner, out);
                } else {
                    out.push(m.name.to_owned());
                }
            }
        }
        let mut names = vec![];
        if let duka_shared::docs::MetaItemInfo::Module { inner } = &TYPE_BUILTINS_META.info {
            walk(inner, &mut names);
        }
        assert!(!names.is_empty());
        let ctx = TypeBuiltinsContext::with_builtins();
        for name in names {
            assert!(
                ctx.value(&name).is_some(),
                "`{name}` is in the meta but not in the registry"
            );
        }
    }
}
