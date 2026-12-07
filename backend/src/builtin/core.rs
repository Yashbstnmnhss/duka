use crate::builtin::arg::{DukaIterable, err, oks, to_result};
use crate::builtin::{format_arg, get_string, normalize};
use duka_gc::Heap;
use duka_macros::{duka_builtin, duka_builtin_def, duka_user_data};
use duka_shared::constants::{MetaMethod, ctype};
use duka_shared::types::ValueCount;
use duka_shared::value::{DukaFloat, DukaInt};

use crate::builtin::ensure_type;
use crate::builtin::require::__DUKA_IMPL_REQUIRE_META;
use crate::builtin::require::{__DUKA_IMPL_REQUIRE_NAME, impl_require};
use crate::errors::DukaRuntimeError;
use crate::value::{RuntimeDukaTable, RuntimeValue, RustClosure, make_pairs_iterator};
use crate::vm::coroutine::{CoState, NativeApi};
use duka_gc::GcCell;

duka_builtin_def! {
    mod core
    fn {
        meta:
            impl_as,
            impl_is,
            impl_as_const,
            impl_reify,
            impl_bang,
            impl_select,
            impl_require co,
            impl_print co,
            impl_typeof,
            impl_instanceof,
            impl_to_string co,
            impl_to_number,
            impl_assert,
            impl_error,
            impl_is_error,
            impl_unwrap,
            impl_expect,
            impl_get_metatable,
            impl_set_metatable,
            impl_pairs,
            impl_ipairs,
            impl_costatus co,
            impl_try co,
            impl_clone,
            impl_curry co
    }
    init {
        Result: DukaResult.into_value(heap) meta __DUKA_DUKARESULT_META doc("Context for `result` protocol"),
    }
}

duka_user_data! {
    #[duka_builtin(impls = "Bang")]
    #[allow(unused)]
    struct DukaResult;
    #[duka_builtin(name = "__while", params(pred: fn, body: fn), returns(vararg), flags(@returns(result)))]
    fn impl_while(cv: &mut CoState, h: &mut Heap, api: &mut NativeApi, pred: RuntimeValue, body: RuntimeValue) -> Result<Vec<RuntimeValue>, DukaRuntimeError> {
        loop {
            // pred thunk 返回裸条件值, 不带协议
            let pr = match cv.normal_call(h, api, pred, &[]) {
                Ok(v) => v,
                Err(e) => return Ok(err(h, e)),
            };
            if !matches!(pr.as_slice(), [RuntimeValue::Bool(true)]) {
                return Ok(oks([]))
            }

            let br = cv.normal_call(h, api, body, &[]);
            let b = to_result(h, br);
            if !matches!(b.as_slice(), [RuntimeValue::Bool(true), ..]) {
                return Ok(b)
            }
        }
    },
    #[duka_builtin(name = "__forin", params(iter: fn, body: fn), returns(vararg), flags(@returns(result)))]
    fn impl_forin(cv: &mut CoState, h: &mut Heap, api: &mut NativeApi, iter: RuntimeValue, body: RuntimeValue) -> Result<Vec<RuntimeValue>, DukaRuntimeError> {
        let itr = cv.normal_call(h, api, iter, &[]);
        let vals = to_result(h, itr);
        let Some((RuntimeValue::Bool(true), rest)) = vals.split_first() else {
            return Ok(vals);
        };
        let Some(coll) = rest.first().copied() else {
            return Ok(oks([]));
        };
        let mut src = DukaIterable::new(coll).ok_or(DukaRuntimeError::NotIterable(
            coll.type_name_of().to_owned(),
        ))?;
        loop {
            let Some(items) = src.next(cv, h, api)? else {
                return Ok(oks([]));
            };
            let br = cv.normal_call(h, api, body, &items);
            let b = to_result(h, br);
            if !matches!(b.as_slice(), [RuntimeValue::Bool(true), ..]) {
                return Ok(b);
            }
        }
    },
    #[duka_builtin(name = "__bind", params(vals: fn, to: fn), returns(vararg), flags(@returns(result)))]
    fn impl_bind(cv: &mut CoState, h: &mut Heap, api: &mut NativeApi, vals: RuntimeValue, to: RuntimeValue) -> Result<Vec<RuntimeValue>, DukaRuntimeError> {
        let cr = cv.normal_call(h, api, vals, &[]);
        let vals = to_result(h, cr);
        if let Some((RuntimeValue::Bool(true), rest)) = vals.split_first() {
            cv.normal_call(h, api, to, rest)
        }
        else {
            Ok(vals)
        }
    },
    #[duka_builtin(name = "__return", params(vals: vararg), returns(vararg), flags(@returns(result)))]
    fn impl_return(vals: Vec<RuntimeValue>) -> Result<Vec<RuntimeValue>, DukaRuntimeError> {
        let mut v = vec![RuntimeValue::Bool(true)];
        v.extend(vals);
        Ok(v)
    },
    #[duka_builtin(name = "__zero", returns(vararg), flags(@returns(result)))]
    fn impl_zero() -> Result<Vec<RuntimeValue>, DukaRuntimeError> {
        Ok(vec![RuntimeValue::Bool(true)])
    },
    #[duka_builtin(name = "__combine", params(a: fn, b: fn), returns(vararg))]
    fn impl_combine(cv: &mut CoState, h: &mut Heap, api: &mut NativeApi, a: RuntimeValue, b: RuntimeValue) -> Result<Vec<RuntimeValue>, DukaRuntimeError> {
        // thunk a 的返回值已带 Result 协议: [true] 表示零值成功, 继续 b
        let cr = match cv.normal_call(h, api, a, &[]) {
            Ok(v) => v,
            Err(e) => return Ok(err(h, e)),
        };
        if matches!(cr.as_slice(), [RuntimeValue::Bool(true)]) {
            cv.normal_call(h, api, b, &[])
        } else {
            Ok(cr)
        }
    }
}

#[duka_builtin(
    name = "is",
    doc = "Check the type of a value.",
    example = r#"is.<Type>(abc)"#,
    type_params(T),
    params(who: any),
    returns(bool),
    flags(@inline(rewritten), @keywordish())
)]
fn impl_is(who: RuntimeValue) -> Result<RuntimeValue, DukaRuntimeError> {
    let _ = who; // compile-time
    Ok(RuntimeValue::Bool(true))
}

#[duka_builtin(
    name = "as",
    doc = "Forces the type of a value. The type argument says what it is, and nothing checks that it is right",
    example = r#"as.<any>(1)"#,
    type_params(...T),
    params(who: vararg<T>),
    returns(vararg<T>),
    flags(@inline(pseudo), @keywordish())
)]
fn impl_as(who: Vec<RuntimeValue>) -> Result<Vec<RuntimeValue>, DukaRuntimeError> {
    Ok(who)
}

#[duka_builtin(
    name = "as_const",
    doc = "Keeps a constant at its most precise type: `as_const(1)` is `1`, not `int`. An argument that is not a constant answers whatever it already was",
    example = r#"local n: 1 = as_const(1)"#,
    type_params(const T),
    params(who: T),
    returns(T),
    flags(@inline(pseudo), @keywordish())
)]
fn impl_as_const(who: RuntimeValue) -> Result<RuntimeValue, DukaRuntimeError> {
    Ok(who)
}

#[duka_builtin(
    name = "reify",
    doc = "Reify a type in type into value-context",
    example = r#"type Num = 1
local b = reify.<Num>()"#,
    type_params(T),
    params(),
    returns(Abstract(T)),
    flags(@inline(rewritten), @keywordish(), @feature("reify-type"))
)]
fn impl_reify() -> Result<RuntimeValue, DukaRuntimeError> {
    Ok(RuntimeValue::Nil) // Defined in compiler
}

#[duka_builtin(
    name = "bang",
    doc = "View a table as a Bang userdata whose metatable is that table's shape",
    example = r#"local Result = bang { __bind = f, __return = g }"#,
    type_params(T),
    params(who: T),
    returns(Bang(T)),
    flags(@inline(pseudo), @keywordish(), @feature("bang-fn"))
)]
fn impl_bang(who: RuntimeValue) -> Result<RuntimeValue, DukaRuntimeError> {
    Ok(who)
}

#[duka_builtin(
    name = "select",
    doc = "Select element(s) or length from var args",
    example = r#"... |$> select(2)   -- [...][2]"#,
    type_params(const P, ...T),
    where(bound(P: int | array<int> | "#")),
    params(pat: P, vals: vararg<T>),
    returns(vararg<Select(P, T)>),
    flags(@keywordish())
)]
fn impl_select(
    pat: RuntimeValue,
    vals: Vec<RuntimeValue>,
) -> Result<Vec<RuntimeValue>, DukaRuntimeError> {
    Ok(match pat {
        RuntimeValue::Int(idx) => {
            vec![
                vals.get(normalize(idx, vals.len()))
                    .cloned()
                    .unwrap_or_default(),
            ]
        }
        RuntimeValue::Array(a) => a
            .borrow()
            .items
            .iter()
            .filter_map(|v| match v {
                RuntimeValue::Int(idx) => Some(
                    vals.get(normalize(*idx, vals.len()))
                        .cloned()
                        .unwrap_or_default(),
                ),
                _ => None,
            })
            .collect(),
        rv if rv.is_string() && rv.eval_to_string() == "#" => {
            vec![RuntimeValue::Int(vals.len() as DukaInt)]
        }
        _ => vals,
    })
}
#[duka_builtin(
    name = "clone",
    doc = "Clone a value (shallowly)",
    type_params(T),
    params(val: T),
    returns(T)
)]
fn impl_clone(h: &mut Heap, val: RuntimeValue) -> Result<RuntimeValue, DukaRuntimeError> {
    Ok(match val {
        RuntimeValue::Array(a) => RuntimeValue::from_vec(h, a.borrow().items.clone()),
        RuntimeValue::Table(t) => {
            let t = t.borrow();
            RuntimeValue::Table(h.alloc(GcCell::new(RuntimeDukaTable {
                inner: t.inner.clone(),
                metatable: t.metatable.clone(),
            })))
        }
        _ => val,
    })
}
#[duka_builtin(name = "collect_garbage", doc = "Try to collect garbages", flags(@feature(gc)))]
fn impl_collect_garbage(api: &mut NativeApi) -> Result<(), DukaRuntimeError> {
    api.request_gc();
    Ok(())
}
#[duka_builtin(
    name = "curry",
    doc = "Bind arguments to a function partially",
    type_params(F, ...Bound),
    params(f: F, args: vararg<Bound>),
    returns(Curry(F, Bound))
)]
fn impl_curry(
    h: &mut Heap,
    _sv: &mut CoState,
    _api: &mut NativeApi,
    f: RuntimeValue,
    args: Vec<RuntimeValue>,
) -> Result<RuntimeValue, DukaRuntimeError> {
    if !f.is_function() {
        return Ok(f);
    }
    let bound = std::rc::Rc::new(args);
    let func = f;
    Ok(RuntimeValue::from_rust_closure(
        h,
        RustClosure::returns(
            move |c: &mut CoState, h: &mut Heap, api: &mut NativeApi| {
                let rest = c.take_stack_many(1, ValueCount::VarArg)?;
                let mut all: Vec<RuntimeValue> = bound.as_ref().clone();
                all.extend(rest);
                let results = c.normal_call(h, api, func, &all)?;
                for v in results {
                    c.append_stack(v)?;
                }
                Ok(ValueCount::VarArg)
            },
            Some("curried".into()),
        ),
    ))
}

#[duka_builtin(
    name = "try",
    doc = "Run a function in protected mode, results follow Result Protocol",
    params(func: fn | table, params: vararg),
    flags(@returns(result), @keywordish())
)]
fn impl_try(
    sv: &mut CoState,
    h: &mut Heap,
    api: &mut NativeApi,
    func: RuntimeValue,
    params: Vec<RuntimeValue>,
) -> Result<Vec<RuntimeValue>, DukaRuntimeError> {
    match sv.protected_call(h, api, func, &params)? {
        Ok(values) => {
            let mut out = Vec::with_capacity(values.len() + 1);
            out.push(RuntimeValue::Bool(true));
            out.extend(values);
            Ok(out)
        }
        Err(kind) => Ok(err(h, kind)),
    }
}

#[duka_builtin(
    name = "expect",
    doc = "Expect a non-nil value",
    type_params(T),
    params(val: T, msg: string = "Got nil value".to_owned(), @default = "Got nil value"),
    constraint(is_not(0, nil)),
    returns(T!),
    flags(@effects(throw))
)]
fn impl_expect(val: RuntimeValue, msg: String) -> Result<RuntimeValue, DukaRuntimeError> {
    if val.is_nil() {
        Err(DukaRuntimeError::Custom(msg))
    } else {
        Ok(val)
    }
}
#[duka_builtin(name = "unwrap", doc = "Unwrap a result", params(val: vararg), returns(vararg), flags(@effects(throw)))]
fn impl_unwrap(mut val: Vec<RuntimeValue>) -> Result<Vec<RuntimeValue>, DukaRuntimeError> {
    match val.as_slice() {
        [RuntimeValue::Bool(false), t] if t.is_string() => {
            Err(DukaRuntimeError::Custom(t.to_string()))
        }
        [RuntimeValue::Bool(true), ..] => {
            val.remove(0);
            Ok(val)
        }
        _ => Ok(val),
    }
}

#[duka_builtin(
    name = "is_error",
    doc = "Check if it is an error",
    params(val: vararg),
    returns(bool),
    constraint(is(1, string), is(0, bool))
)]
fn impl_is_error(val: Vec<RuntimeValue>) -> Result<RuntimeValue, DukaRuntimeError> {
    Ok(RuntimeValue::Bool(match val.as_slice() {
        [RuntimeValue::Bool(false), t] if t.is_string() => true,
        _ => false,
    }))
}

#[duka_builtin(
    name = "costatus",
    doc = "Get coroutine's status",
    params(coroutine: coroutine),
    returns(type(CoStatus))
)]
fn impl_costatus(
    api: &mut NativeApi,
    coroutine: RuntimeValue,
) -> Result<RuntimeValue, DukaRuntimeError> {
    ensure_type(&coroutine, ctype::COR, "costatus", 1)?;
    let RuntimeValue::Coroutine(id) = coroutine else {
        unreachable!()
    };
    Ok(RuntimeValue::from_short_str_unsafe(
        api.co_status(id).name(),
    ))
}

#[duka_builtin(name = "print", doc = "Prints to standard output", params(args: vararg), flags(@effects(external)))]
fn impl_print(
    sv: &mut CoState,
    h: &mut Heap,
    api: &mut NativeApi,
    args: Vec<RuntimeValue>,
) -> Result<(), DukaRuntimeError> {
    for i in 0..args.len() {
        let f = format_arg(sv, h, api, &args[i])?;
        api.write(&f)?;
        if i != args.len() - 1 {
            api.write(" ")?;
        }
    }
    api.write("\n")?;
    Ok(())
}

#[duka_builtin(name = "typeof", doc = "Get type name of value", params(val: any), returns(string), flags(@keywordish()))]
fn impl_typeof(h: &mut Heap, val: RuntimeValue) -> Result<RuntimeValue, DukaRuntimeError> {
    let name = val.type_name_of();
    Ok(RuntimeValue::from_string(h, name.to_string()))
}

#[duka_builtin(name = "to_string", doc = "Convert to string", params(val: any), returns(string))]
fn impl_to_string(
    sv: &mut CoState,
    h: &mut Heap,
    api: &mut NativeApi,
    val: RuntimeValue,
) -> Result<RuntimeValue, DukaRuntimeError> {
    let s = get_string(sv, h, api, val)?;
    Ok(RuntimeValue::from_string(h, s))
}

#[duka_builtin(name = "to_number", doc = "Convert to number", params(val: any), returns(float?))]
fn impl_to_number(val: RuntimeValue) -> Result<RuntimeValue, DukaRuntimeError> {
    Ok(match val {
        v if v.is_number() => v,
        RuntimeValue::ShortString(..)
        | RuntimeValue::MediumString(_)
        | RuntimeValue::LongString(_) => {
            let s = format!("{}", val);
            if let Ok(n) = s.parse::<DukaInt>() {
                RuntimeValue::Int(n)
            } else if let Ok(f) = s.parse::<DukaFloat>() {
                RuntimeValue::Float(f)
            } else {
                RuntimeValue::Nil
            }
        }
        _ => RuntimeValue::Nil,
    })
}

#[duka_builtin(name = "assert", doc = "Assertion", params(cond: any, msg: string = "Assertion failed".to_owned(), @default = "Assertion failed"), flags(@keywordish(), @effects(throw)))]
fn impl_assert(cond: RuntimeValue, msg: String) -> Result<RuntimeValue, DukaRuntimeError> {
    if !cond.eval_to_bool() {
        return Err(DukaRuntimeError::Custom(msg));
    }
    Ok(cond)
}

#[duka_builtin(name = "error", doc = "Raise an error", params(msg: string = "Error".to_owned(), @default = "Error"), flags(@returns(exit), @effects(throw)))]
fn impl_error(msg: String) -> Result<(), DukaRuntimeError> {
    Err(DukaRuntimeError::Custom(msg))
}

#[duka_builtin(name = "get_metatable", doc = "Get metatable", params(val: table), returns(table?))]
fn impl_get_metatable(val: RuntimeValue) -> Result<RuntimeValue, DukaRuntimeError> {
    let r = match val {
        RuntimeValue::Table(t) => t
            .borrow()
            .metatable
            .map(RuntimeValue::Table)
            .unwrap_or_default(),
        _ => RuntimeValue::Nil,
    };
    Ok(r)
}

#[duka_builtin(
    name = "set_metatable", doc = "Set metatable", 
    type_params(T: table, V: table | nil),
    params(val: T, metatable: V),
    returns(WithMetatable(T, V)),
    flags(@effects(mutable))
)]
fn impl_set_metatable(
    val: RuntimeValue,
    metatable: RuntimeValue,
) -> Result<RuntimeValue, DukaRuntimeError> {
    let RuntimeValue::Table(tab) = val else {
        return Err(DukaRuntimeError::InvalidValueType(ctype::TAB));
    };
    match metatable {
        RuntimeValue::Nil => {
            tab.borrow_mut().metatable = None;
        }
        RuntimeValue::Table(mt) => {
            tab.borrow_mut().metatable = Some(mt);
        }
        _ => return Err(DukaRuntimeError::InvalidValueType(ctype::TAB)),
    }
    Ok(RuntimeValue::Table(tab))
}

#[duka_builtin(name = "instanceof", doc = "Check if the value is an instance of target", params(value: any, target: any), returns(bool), flags(@keywordish()))]
fn impl_instanceof(
    h: &mut Heap,
    value: RuntimeValue,
    target: RuntimeValue,
) -> Result<RuntimeValue, DukaRuntimeError> {
    let RuntimeValue::Table(cls) = target else {
        return Err(DukaRuntimeError::InvalidValueType(ctype::TAB));
    };
    let mut result = false;
    if let RuntimeValue::Table(x) = value {
        let index_key = RuntimeValue::meta_method_key(h, &MetaMethod::Index);
        let mut cur: Option<_> = Some(x);
        let mut seen: Vec<_> = vec![];
        while let Some(t) = cur {
            if seen.contains(&t) {
                break;
            }
            seen.push(t);
            if std::ptr::eq(&*t, &*cls) {
                result = true;
                break;
            }
            let inner = t.borrow();
            cur = inner.metatable.as_ref().cloned().or_else(|| {
                inner.get(&index_key).and_then(|v| match v {
                    RuntimeValue::Table(n) => Some(*n),
                    _ => None,
                })
            });
        }
    }
    Ok(RuntimeValue::Bool(result))
}

#[duka_builtin(
    name = "pairs",
    doc = "Return key-value iterator for table",
    type_params(K, V),
    params(tab: table<K, V>),
    returns(Iterator(false, K, V)),
    flags(@returns(iterator))
)]
fn impl_pairs(h: &mut Heap, tab: RuntimeValue) -> Result<RuntimeValue, DukaRuntimeError> {
    let RuntimeValue::Table(t) = tab else {
        return Err(DukaRuntimeError::InvalidValueType(ctype::TAB));
    };
    let entries: Vec<(RuntimeValue, RuntimeValue)> =
        t.borrow().inner.iter().map(|(k, v)| (*k, *v)).collect();
    let func = make_pairs_iterator(h, entries);
    Ok(func)
}

#[duka_builtin(
    name = "ipairs",
    doc = "Return index-value iterator for table or array",
    type_params(V),
    params(tab: array<V> | table<any, V>),
    returns(Iterator(false, int, V)),
    flags(@returns(iterator))
)]
fn impl_ipairs(h: &mut Heap, tab: RuntimeValue) -> Result<RuntimeValue, DukaRuntimeError> {
    let items: Vec<RuntimeValue> = match tab {
        RuntimeValue::Array(a) => a.borrow().items.clone(),
        RuntimeValue::Table(t) => {
            let mut out: Vec<RuntimeValue> = vec![];
            let tab = t.borrow();
            let mut i: DukaInt = 0;
            while let Some(v) = tab.array_get(i as usize) {
                out.push(*v);
                i += 1;
            }
            out
        }
        _ => return Err(DukaRuntimeError::InvalidValueType(ctype::ITER)),
    };
    let captures = items.clone();
    let mut iter = items.into_iter().enumerate();
    let func = RustClosure::returns_with_captures(
        move |c, _h, _n| match iter.next() {
            Some((i, v)) => {
                c.set_stack(0, RuntimeValue::Bool(true))?;
                c.set_stack(1, RuntimeValue::Int(i as DukaInt))?;
                c.set_stack(2, v)?;
                Ok(ValueCount::Exact(3))
            }
            None => {
                c.set_stack(0, RuntimeValue::Bool(false))?;
                Ok(ValueCount::Exact(1))
            }
        },
        captures,
        Some("__ipairs_iter".into()),
    );
    let func = h.alloc(GcCell::new(func));
    Ok(RuntimeValue::NativeFunc(func))
}
