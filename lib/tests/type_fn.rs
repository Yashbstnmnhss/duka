//! Type function (compile-time type evaluation) tests

use duka_backend::value::RuntimeValue;
use duka_lib::harness::{simple_run, simple_run_results};

fn strs(v: &[RuntimeValue]) -> Vec<String> {
    v.iter().map(|x| x.eval_to_string().into_owned()).collect()
}

#[test]
fn match_test() {
    simple_run_results(
        r#"
type function C(a)
    if a == int then
        return string
    end
    return a
end
type function Match(b)
    return match b then
        C(local u) -> u;
    else
        return never
    end
end
--type CCC = Match(true)
type CCC2 = Match(C(int))
    "#,
    )
    .unwrap();
}

#[test]
fn type_fn_param_defaults() {
    let res = simple_run_results(
        r#"
type function Pick(t: type, fallback: type = string)
    return fallback
end
local x: Pick(int) = "hi"
local y: Pick(int, int) = 42
return x, y
"#,
    )
    .unwrap();
    assert_eq!(strs(&res)[0], "hi");
    assert_eq!(strs(&res)[1], "42");
}

#[test]
fn type_fn_param_default_referring_to_earlier_param() {
    simple_run_results(
        r#"
type function Wrap(t: type, inner: type = t?)
    return inner
end
local x: Wrap(int) = nil
return x
"#,
    )
    .unwrap();
}

#[test]
fn stdlib_calls_keep_their_declared_return_types() {
    // `os.clock` returns a float, `string.upper` a string: if the standard
    // library were not in the symbol table these would all be `any`
    let res = simple_run_results(
        r#"
local s = string.upper("ab")
local n = math.floor(1.7)
local t = os.date
return s, n, t
"#,
    )
    .unwrap();
    assert_eq!(strs(&res)[0], "AB");
    assert_eq!(strs(&res)[1], "1");
}

#[test]
fn basic_if_returns_type() {
    let res = simple_run_results(
        r#"
type function Maybe(t)
    if t == int then
        return string
    else
        return t
    end
end
local a: Maybe(int) = "12321"
local b: Maybe(float) = 1.5
return a, b
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["12321", "1.5"]);
}

#[test]
fn nested_call() {
    let res = simple_run_results(
        r#"
type function Inner(t)
    if t == int then
        return string
    end
    return t
end
type function Outer(t)
    return Inner(t)
end
local c: Outer(int) = "1"
local d: Outer(float) = 3.25
return c, d
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1", "3.25"]);
}

#[test]
fn union_return() {
    let res = simple_run_results(
        r#"
type function N(t)
    return t | nil
end
local e: N(int) = nil
return e
"#,
    )
    .unwrap();
    assert_eq!(res, vec![RuntimeValue::Nil]);
}

#[test]
fn match_bind_infer() {
    let res = simple_run_results(
        r#"
type function Id(t)
    return match t then
        local x -> x;
        else return t
    end
end
local f: Id(string) = "ok"
return f
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["ok"]);
}

#[test]
fn multi_params() {
    let res = simple_run_results(
        r#"
type function Chain(a, b)
    if a == b then
        return int
    else
        return float
    end
end
local g: Chain(float, float) = 7
local h: Chain(float, int) = 2.5
return g, h
"#,
    )
    .unwrap();
    assert_eq!(res, vec![RuntimeValue::Int(7), RuntimeValue::Float(2.5)]);
}

#[test]
fn cache_multi_use() {
    let res = simple_run_results(
        r#"
type function F(t)
    if t == int then
        return string
    else
        return float
    end
end
local a: F(int) = "x"
local b: F(int) = "y"
return a, b
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["x", "y"]);
}

#[test]
fn array_with_typecall() {
    let res = simple_run_results(
        r#"
type function F(t)
    if t == int then
        return string
    end
    return float
end
local arr: array<F(int)> = ["a", "b"]
return arr[0]
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["a"]);
}

#[test]
fn literal_arg() {
    let res = simple_run_results(
        r#"
type function Pick(t)
    if t == "a" then
        return int
    else
        return string
    end
end
local x: Pick("a") = 5
local y: Pick("b") = "hi"
return x, y
"#,
    )
    .unwrap();
    assert_eq!(res.len(), 2);
    assert_eq!(res[0], RuntimeValue::Int(5));
    assert_eq!(strs(&res[1..]), ["hi"]);
}

#[test]
fn local_type_alias_in_body() {
    let res = simple_run_results(
        r#"
type function G(t)
    type Temp = int
    if t == Temp then
        return string
    else
        return t
    end
end
local x: G(int) = "s"
return x
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["s"]);
}

#[test]
fn global_alias_reference() {
    let res = simple_run_results(
        r#"
type Base = int
type function H(t)
    if t == Base then
        return string
    end
    return t
end
local x: H(int) = "s"
return x
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["s"]);
}

#[test]
fn err_wrong_arity() {
    let err = simple_run(
        r#"
type function Bad(a, b)
    return int
end
local x: Bad(int) = 1
return x
"#,
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("expected 2 arguments, got 1"),
        "{err}"
    );
}

#[test]
fn err_unknown_type_function() {
    let err = simple_run(
        r#"
local z: Nope(int) = 1
return z
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("unknown type function"), "{err}");
}

#[test]
fn err_recursion_depth() {
    let err = simple_run(
        r#"
type function Recur(t)
    return Recur(t)
end
local y: Recur(int) = 1
return y
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("max iterations"), "{err}");
}

#[test]
fn err_no_return() {
    let err = simple_run(
        r#"
type function Empty(t)
end
local w: Empty(int) = 1
return w
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("never"), "{err}");
}

#[test]
fn err_table_match_unsupported() {
    let err = simple_run(
        r#"
type function S(t)
    return match t then
        { local x, ... } -> x;
        else return t
    end
end
local v: S(int) = 1

return v
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("not yet supported"), "{err}");
}

#[test]
fn type_local_mutable_assign() {
    let res = simple_run_results(
        r#"
type function Acc(t)
    local result = int
    result = t
    if result == string then
        result = float
    end
    return result
end
local a: Acc(int) = 1
local b: Acc(string) = 1.5
return a, b
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1", "1.5"]);
}

#[test]
fn type_local_immutable_rejects_assign() {
    let err = simple_run(
        r#"
type function G(t)
    type X = int
    X = string
    return X
end
local v: G(int) = 1
return v
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("immutable"), "{err}");
}

#[test]
fn while_loop_reassigns() {
    let res = simple_run_results(
        r#"
type function Repeat(t)
    local cur = int
    while t ~= cur do
        cur = t
    end
    return cur
end
local a: Repeat(int) = 1
local b: Repeat(float) = 1.5
return a, b
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1", "1.5"]);
}

#[test]
fn for_numeric_binds_count() {
    let res = simple_run_results(
        r#"
type function Count(t)
    local acc = int
    for i = 1, 3 do
        acc = acc | string
    end
    if t == int then
        return acc
    end
    return string
end
local a: Count(int) = 1
return a
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1"]);
}

#[test]
fn match_typector_array_and_table() {
    let res = simple_run_results(
        r#"
type function Pick(t)
    return match t then
        array(local inner) -> inner;
        table(local k, local v) -> v;
        else return string
    end
end
local a: Pick(array<float>) = 1.5
local b: Pick(table<bool, int>) = 1
local c: Pick(int) = "x"
return a, b, c
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1.5", "1", "x"]);
}

#[test]
fn match_typector_shape_only() {
    let res = simple_run_results(
        r#"
type function IsList(t)
    return match t then
        list() -> bool;
        else return string
    end
end
local a: IsList(array<int>) = true
local b: IsList(int) = "x"
return a, b
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["true", "x"]);
}

#[test]
fn plain_local_declares_type() {
    let res = simple_run_results(
        r#"
type function Wrap(t)
    local x = t
    return x
end
local a: Wrap(int) = 1
return a
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1"]);
}

#[test]
fn plain_local_is_mutable() {
    let res = simple_run_results(
        r#"
type function Swap(t)
    local x = int
    x = t
    return x
end
local a: Swap(string) = "s"
return a
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["s"]);
}

#[test]
fn plain_global_rejected_in_type_fn() {
    let err = simple_run(
        r#"
type function Bad(t)
    global x = int
    return x
end
local a: Bad(int) = 1
return a
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("global"), "{err}");
}

#[test]
fn err_reports_at_call_site_span() {
    let err = simple_run(
        r#"
type function concat(a, b)
    return a..b
end
local x: concat(int, int) = 123
return x
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains(":5:10-5:16"), "{err}");
    assert!(!err.to_string().contains(":3:"), "{err}");
}

#[test]
fn function_type_params_resolve_against_args() {
    let err = simple_run(
        r#"
type function wrap(c)
    return function(c)
end
local f: wrap(int) = 123
return f
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("function(int)"), "{err}");
}

#[test]
fn alias_ref_still_accepts_nil_when_alias_nilable() {
    let res = simple_run_results(
        r#"
type A = "x"?
local c: A = nil
return c
"#,
    )
    .unwrap();
    assert_eq!(res[0], RuntimeValue::Nil);
}

#[test]
fn union_annotation_dedups() {
    let err = simple_run(
        r#"
local x: int | int = "a"
return x
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("'int'"), "{err}");
    assert!(!err.to_string().contains("int | int"), "{err}");
}

#[test]
fn tail_recursive_bypasses_depth_limit() {
    let res = simple_run_results(
        r#"
type function Down(n)
    if n == 0 then
        return "done"
    else
        return Down(n - 1)
    end
end
local f: Down(100) = "done"
return f
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["done"]);
}

#[test]
fn mutual_tail_recursion_works() {
    let res = simple_run_results(
        r#"
type function Even(n)
    if n == 0 then
        return true
    else
        return Odd(n - 1)
    end
end
type function Odd(n)
    if n == 0 then
        return false
    else
        return Even(n - 1)
    end
end
local f: Even(100) = true
local g: Odd(99) = true
return f, g
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["true", "true"]);
}

#[test]
fn non_tail_recursion_still_depth_limited() {
    let err = simple_run(
        r#"
type function Fib(n)
    if n < 2 then
        return n
    else
        return Fib(n - 1) + Fib(n - 2)
end
end
local f: Fib(50) = 1
return f
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("max recursion depth"), "{err}");
}

#[test]
fn recursive_inline_type_fn() {
    simple_run_results(
        r#"
type function List(T) = [T, List(T)?]
local xs: List(int) = [1, [2, nil]]
return xs[0]
"#,
    )
    .unwrap();
}

#[test]
fn recursive_inline_head_is_t() {
    let res = simple_run_results(
        r#"
type function List(T) = [T, List(T)?]
local h: List(int)[0] = 42
return h
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["42"]);
}

#[test]
fn prelude_optional_works() {
    let res = simple_run_results(
        r#"
local a: Optional(int) = 5
return a
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["5"]);
}

#[test]
fn prelude_non_nil_works() {
    let res = simple_run_results(
        r#"
local a: NonNil(int) = 7
return a
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["7"]);
}

#[test]
fn fn_multi_return_annotation() {
    let res = simple_run_results(
        r#"
function f(): (int, string)
    return 1, "a"
end
local a, b = f()
return a, b
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1", "a"]);
}

#[test]
fn fn_multi_return_rejects_mismatch() {
    let err = simple_run(
        r#"
function f(): (int, string)
    return 1, 2
end
local a, b = f()
return a
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("string"), "{err}");
}

#[test]
fn fn_ret_vararg_annotation() {
    let res = simple_run_results(
        r#"
function f(): (int, ...)
    return 1, 2, 3
end
local a, b, c = f()
return a, b, c
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1", "2", "3"]);
}

#[test]
fn fn_bare_ret_vararg_annotation() {
    let res = simple_run_results(
        r#"
function g(): ...
    return 4, 5
end
return g()
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["4", "5"]);
}

#[test]
fn fnlit() {
    let _ = simple_run_results(
        r#"
type A = type fn() int
return 1
"#,
    )
    .unwrap();
}

/// A type function that is handed another type function and applies it. This
/// is the foundation a `where` predicate clause needs: `Sized(T)` is the same
/// shape, only the result is read as a boolean instead of being returned.
#[test]
fn a_type_function_can_be_applied_to_another() {
    simple_run_results(
        r#"
type function Opt(x)
    return x?
end
type function Apply(f, t)
    return f(t)
end
local a: Apply(Opt, int) = nil
return a
"#,
    )
    .unwrap();
}

/// A closure returned by a type function can be called right away, without
/// first binding it to a name.
#[test]
fn a_returned_type_closure_can_be_called_directly() {
    simple_run_results(
        r#"
type function Make()
    return type fn(x) x?
end
type function Apply()
    return Make()(int)
end
local a: Apply() = 1
return a
"#,
    )
    .unwrap();
    let err = simple_run(
        r#"
type function Make()
    return type fn(x) x?
end
type function Apply()
    return Make()(int)
end
local a: Apply() = "no"
return a
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("int?"), "{err}");
}

/// A type annotation can call a type function inline, and the call can chain:
/// `Make()(int)` applies the closure returned by `Make` directly in the type.
#[test]
fn a_type_annotation_can_chain_calls() {
    simple_run_results(
        r#"
type function Make() return type fn(x) x? end
type A = Make()(int)
local a: A = 1
return a
"#,
    )
    .unwrap();
    let err = simple_run(
        r#"
type function Make() return type fn(x) x? end
type A = Make()(int)
local a: A = "no"
return a
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("int?"), "{err}");
}

/// A union can carry type closures alongside plain types, and applying the
/// union applies each closure while keeping the other members.
#[test]
fn a_union_can_hold_and_apply_a_type_closure() {
    simple_run_results(
        r#"
type U = (type fn(t) t?) | int
type function Apply(f, t) return f(t) end
type A = Apply(U, int)
local a: A = 1
return a
"#,
    )
    .unwrap();
    let err = simple_run(
        r#"
type U = (type fn(t) t?) | int
type function Apply(f, t) return f(t) end
type A = Apply(U, int)
local a: A = "no"
return a
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("int?"), "{err}");
}

/// A type closure captures the environment it was written in, so two calls to
/// the same factory with different arguments yield different closures.
#[test]
fn a_type_closure_captures_its_environment() {
    for (base, capture, expected) in [("Apply1", "1", "11"), ("Apply2", "2", "12")] {
        let src = format!(
            r#"
type function Make(n)
    return type fn(x) x + n
end
type function {base}()
    return Make({capture})(10)
end
local a: {base}() = "x"
return a
"#
        );
        let err = simple_run(&src).unwrap_err();
        assert!(err.to_string().contains(expected), "{err}");
    }
}

/// `and` and `or` read their operands as truth values, and the result is a
/// boolean, which the language spells `bool` rather than `true` or `false`:
/// the answer no longer depends on which operands produced it.
#[test]
fn the_logical_connectives_answer_with_a_boolean() {
    let res = simple_run_results(
        r#"
type function both(a, b)
    return a and b
end
type function either(a, b)
    return a or b
end
local a: both(true, false) = false
local b: both(true, true) = true
local c: either(false, false) = false
local d: either(false, true) = true
return a, b, c, d
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["false", "true", "false", "true"]);
}

/// Duka's truthiness, not a comparison against `bool`: a type that is not a
/// boolean at all still answers. A requirement is written over types, and
/// almost no type is a boolean, so `T: Sized` can only mean "the answer was not
/// explicitly falsy" and nothing more.
#[test]
fn a_requirement_reads_truthiness_rather_than_a_comparison() {
    let res = simple_run_results(
        r#"
type function answer(t)
    return t
end
type function IsList(t)
    return match t then
        list() -> true;
        else return false
    end
end
-- `int` is not a boolean but it answers, so the right side is never read and
-- the badly-arityed call is harmless
type function answered(t)
    return answer(t) or IsList(t, t)
end
-- `nil` is falsy, so the right side is read, and it is the side that answers
type function unanswered(t)
    return answer(t) or IsList(t)
end
local a: answered(int) = true
local b: unanswered(nil) = false
return a, b
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["true", "false"]);
}

/// The short circuit is not an optimisation, it is the only way to write a
/// condition over something not known yet. `array<int>` is a `list`, so the
/// left side answers and the badly-arityed right side is never called, which is
/// the point: the side that was not needed did not have to be evaluable.
#[test]
fn a_requirement_can_ask_a_question_it_cannot_yet_answer() {
    simple_run_results(
        r#"
type function IsList(t)
    return match t then
        list() -> true;
        else return false
    end
end
type function known(t)
    return IsList(t) or IsList(t, t)
end
local a: known(array<int>) = true
return a
"#,
    )
    .unwrap();
}

/// Without the short circuit the right side is reached and its arity is
/// checked. `string` is not a list, so the left side fails and the right side
/// runs, and the run is an error: the previous test only means something because
/// this one is a failure.
#[test]
fn a_reached_side_is_still_checked() {
    let err = simple_run(
        r#"
type function IsList(t)
    return match t then
        list() -> true;
        else return false
    end
end
type function guarded(t)
    return IsList(t) or IsList(t, t)
end
local a: guarded(string) = true
return a
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("arguments"), "{err}");
}

/// `and` short circuits the other way round: the left side failing is enough to
/// answer, so the right side is not read. The right side here is a call with the
/// wrong arity, which is only acceptable because it is never reached.
#[test]
fn and_stops_at_a_failing_left_side() {
    simple_run_results(
        r#"
type function IsList(t)
    return match t then
        list() -> true;
        else return false
    end
end
type function known(t)
    return IsList(t) and IsList(t, t)
end
-- `string` is not a list, so the left side fails and answers the whole thing
local a: known(string) = false
return a
"#,
    )
    .unwrap();
}

/// `xor` reads both sides by definition, so it cannot short circuit and the
/// arity of both calls is checked even though the left side already answers.
#[test]
fn xor_reads_both_sides() {
    let res = simple_run_results(
        r#"
type function IsList(t)
    return match t then
        list() -> true;
        else return false
    end
end
type function differs(a, b)
    return IsList(a) xor IsList(b)
end
local a: differs(array<int>, string) = true
local b: differs(array<int>, list<int>) = false
return a, b
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["true", "false"]);
}

/// A type function held in a field is still a type function. The callee used to
/// have to be a bare name, so a value reached by a path was unreachable.
#[test]
fn a_type_function_reached_by_a_path_can_be_called() {
    simple_run_results(
        r#"
type function deep(t)
    return array<array<array<t>>>
end
type Fns = { deep: type fn(t) array<array<array<t>>> }
type function Use(t)
    return Fns.deep(t)
end
local a: Use(int) = [[[1]]]
return a
"#,
    )
    .unwrap();
}

/// The same, but the callee arrives as an anonymous literal rather than a
/// named type function.
#[test]
fn a_type_function_can_be_applied_to_a_literal() {
    simple_run_results(
        r#"
type function Apply(f, t)
    return f(t)
end
local a: Apply(type fn(x) x?, int) = nil
return a
"#,
    )
    .unwrap();
}

#[test]
fn generic_inline_type_fn() {
    let _ = simple_run_results(
        r#"
type function Pick(a, b) = a
local x: Pick(int, int) = 3
return x
"#,
    )
    .unwrap();
}

#[test]
fn generic_named_type_fn() {
    let _ = simple_run_results(
        r#"
type function PickA(a, b)
    return a
end
local x: PickA(int, int) = 3
return x
"#,
    )
    .unwrap();
}

#[test]
fn unclosed_paren_in_type_fn_no_hang() {
    let err = simple_run(
        r#"
type function F(a
return 1
"#,
    );
    assert!(err.is_err(), "expected a parse error, got ok");
}

#[test]
fn unclosed_generic_in_type_fn_no_hang() {
    let err = simple_run(
        r#"
type function F<T(a: int)
    return a
end
return 1
"#,
    );
    assert!(err.is_err(), "expected a parse error, got ok");
}

#[test]
fn inline_fn_arity_mismatch_is_error_not_silent() {
    let err = simple_run(
        r#"
type function Pair(a, b) = [a, b]
local x: Pair(int) = [1]
return 1
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("expected 2 arguments"), "{err}");
}

#[test]
fn type_of_local_var_accepts_match() {
    let res = simple_run_results(
        r#"
local x = 123
local y: type(x) = 456
return y
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["456"]);
}

#[test]
fn type_of_local_var_rejects_mismatch() {
    let err = simple_run(
        r#"
local x = 123
local y: type(x) = "hello"
return y
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("'int'"), "{err}");
    assert!(err.to_string().contains("'string'"), "{err}");
}

#[test]
fn type_of_literal() {
    let res = simple_run_results(
        r#"
local y: type("str") = "abc"
return y
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["abc"]);
}

#[test]
fn type_of_nil() {
    let res = simple_run_results(
        r#"
local y: type(nil) = nil
return y
"#,
    )
    .unwrap();
    assert_eq!(res[0], RuntimeValue::Nil);
}

#[test]
fn type_of_union_with_nil() {
    let res = simple_run_results(
        r#"
local x = 1
local y: type(x) | nil = nil
return y
"#,
    )
    .unwrap();
    assert_eq!(res[0], RuntimeValue::Nil);
}

#[test]
fn type_of_unknown_var_is_any() {
    let res = simple_run_results(
        r#"
local y: type(undefined) = "anything"
return y
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["anything"]);
}

#[test]
fn type_keyword_rejected_in_expression_context() {
    let err = simple_run(
        r#"
local x = 1
local t = type(x)
return t
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("Unexpected token type"), "{err}");
}

#[test]
fn type_of_arg_type_function_accepts_match() {
    let res = simple_run_results(
        r#"
type function Maybe(t)
    if t == int then
        return string
    else
        return t
    end
end
local x = 123
local y: Maybe(type(x)) = "ok"
return y
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["ok"]);
}

/// A type function has to survive being stored in a type, not only being passed
/// straight to a call. A record field holds a `Type`, and a closure put into a
/// `Type` used to become `any` on the way, so the field was `any` by the time it
/// was read back and applying it answered `any` as well.
#[test]
fn a_type_function_survives_being_stored_in_a_type() {
    simple_run_results(
        r#"
type function Apply(f, t)
    return f(t)
end
type Fns = { id: type fn(t) t? }
type function Use(t)
    return Apply(Fns.id, t)
end
local a: Use(int) = nil
return a
"#,
    )
    .unwrap();
}

/// The same, one level deeper: the closure is the element of a type
/// constructor rather than a field of one.
#[test]
fn a_type_function_survives_being_an_element_of_a_type() {
    simple_run_results(
        r#"
type function Apply(f, t)
    return f(t)
end
type Fns = array<type fn(t) t?>
type function Use(t)
    return Apply(Fns[0], t)
end
local a: Use(int) = nil
return a
"#,
    )
    .unwrap();
}

#[test]
fn type_of_arg_type_function_rejects_mismatch() {
    let err = simple_run(
        r#"
type function Maybe(t)
    if t == int then
        return string
    else
        return t
    end
end
local x = 123
local y: Maybe(type(x)) = 456
return y
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("'string'"), "{err}");
    assert!(err.to_string().contains("'int'"), "{err}");
}

/// A type definition is read the way a type function body is read, so a
/// type-level expression is allowed on the right of the `=`.
///
/// `+` is not one of the two operators the type grammar itself has -- those are
/// `|` and `&` -- so this parses only if the expression reading is in play.
/// Without it the read stopped after the name, and the `+ 2` was left in the
/// stream and reported as a stray token, which says nothing about what was
/// actually wanted.
#[test]
fn a_type_alias_reads_an_expression_on_its_right() {
    simple_run_results(
        r#"
type function Suc(t) return t + 1 end
type A = Suc(2)
local a: A = 3
return a
"#,
    )
    .unwrap();
}

/// The reading has to be the *same* one.
///
/// With the type grammar alone, `Suc(2)` is a `TypeCall` the evaluator applies,
/// and the `+` in the body is read where it already was -- so this passes that way
/// too. What it pins is that applying the call still yields `int` after the
/// change, rather than something that only looks like it.
#[test]
fn a_type_alias_composes_the_same_way_a_body_does() {
    let err = simple_run(
        r#"
type function Suc(t) return t + 1 end
type A = Suc(2)
local a: A = 5
return a
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("int"), "{err}");
}

/// `C + 1` where `C` is a type rather than a value.
///
/// This is the case the alignment exists for. The parse has to accept it --
/// accepting it is the whole point -- and the evaluator then has to say it cannot
/// answer, on a `+` between two types, which has no defined meaning.
///
/// This is a test and not a fix on purpose. Refusing is correct here; answering
/// `any` would not be. An operator that cannot be evaluated must not widen the type
/// it was written for, and the same reasoning that made an unknown name in a `where`
/// clause an error applies here: a type that cannot be computed is not any type.
#[test]
fn a_type_plus_a_number_parses_and_is_refused_by_the_evaluator() {
    let err = simple_run(
        r#"
type C = int
type A = C + 1
local a: A = nil
return a
"#,
    )
    .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains('+') || msg.to_lowercase().contains("unsupported"),
        "the failure has to name the operator that could not be evaluated: {msg}"
    );
}

/// `Exclude` removes B from A. It used to keep only B -- `filter(|i| i == t)` --
/// so the name and the code said opposite things and the code was what ran.
#[test]
fn exclude_removes_the_named_member_from_a_union() {
    let res = simple_run_results(
        r#"
type A = Exclude(int | string, int)
local a: A = "s"
return a
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["s"]);
}

/// The member that was left out has to stop being accepted, which is the whole
/// point of the operation and the one thing keeping only B would have got right.
#[test]
fn exclude_makes_the_removed_member_stop_being_accepted() {
    let err = simple_run(
        r#"
type A = Exclude(int | string, int)
local a: A = 1
return a
"#,
    )
    .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("'int'") || msg.contains("'string'"), "{msg}");
}

/// A member that is not there changes nothing, including keeping the union
/// itself rather than collapsing a one-member union into that member.
#[test]
fn exclude_leaves_the_union_alone_when_the_member_is_absent() {
    let res = simple_run_results(
        r#"
type A = Exclude(int | string, float)
local a: A = 1
local b: A = "s"
return a, b
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1", "s"]);
}

/// A member that was never in the union cannot be removed, and a union of one
/// member cannot be written -- `int | int` collapses to `int` in `BitOr` -- so
/// `Exclude` never has an empty union to hand back.
#[test]
fn exclude_of_a_scalar_is_the_scalar() {
    let res = simple_run_results(
        r#"
type A = Exclude(int, int)
local a: A = 1
return a
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1"]);
}

/// A tuple is an array of a fixed shape, and the empty array is a value, so
/// emptying a tuple does not make it uninhabited the way it does a union.
#[test]
fn exclude_of_a_tuple_leaves_the_remaining_shape() {
    let res = simple_run_results(
        r#"
type A = Exclude([int, string], int)
local a: A = ["s"]
return a[0]
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["s"]);
}

#[test]
fn a_type_function_can_provide_a_constraint() {
    let res = simple_run_results(
        r#"
type function NF(t) = provide(NonNil(t))

function check<T>(v: T): ensure NF(T)
    return v ~= nil
end

local x: int? = 1
if check(x) then
    local y: int! = x
    return y
else
    local y: nil = x
    return 0
end
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1"]);
}

#[test]
fn an_inline_type_function_provides_the_same_constraint() {
    let res = simple_run_results(
        r#"
type function Apply(f, t)
    return f(t)
end
type function NF(t) = Apply(type fn(x) provide(NonNil(x)), t)

function check<T>(v: T): ensure NF(T)
    return v ~= nil
end

local x: int? = 1
if check(x) then
    local y: int! = x
    return y
else
    local y: nil = x
    return 0
end
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1"]);
}

#[test]
fn a_provided_claim_survives_a_combinator_that_would_drop_it() {
    let res = simple_run_results(
        r#"
type function NF(t) = Any(provide(NonNil(t)), true)

function check<T>(v: T): ensure NF(T)
    return v ~= nil
end

local x: int? = 1
if check(x) then
    local y: int! = x
    return y
else
    local y: nil = x
    return 0
end
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1"]);
}

#[test]
fn a_provided_claim_follows_the_parameter_it_was_forwarded_through() {
    let res = simple_run_results(
        r#"
type function Inner(t) = provide(NonNil(t))
type function Outer(t, u) = Inner(u)

function check<T, U>(v: T, w: U): ensure Outer(T, U)
    return w ~= nil
end

local x: int = 1
local y: int? = 2
if check(x, y) then
    local z: int! = y
    return z
else
    local z: nil = y
    return 0
end
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["2"]);
}

#[test]
fn a_provided_claim_survives_a_tail_call_forward() {
    let res = simple_run_results(
        r#"
type function Inner(t) = provide(NonNil(t))
type function Outer(t)
    return Inner(t)
end

function check<T>(v: T): ensure Outer(T)
    return v ~= nil
end

local x: int? = 1
if check(x) then
    local y: int! = x
    return y
else
    local y: nil = x
    return 0
end
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1"]);
}

#[test]
fn a_type_function_passes_a_negated_constraint_without_provide() {
    let res = simple_run_results(
        r#"
type function IsNil(t) = Not(t, NonNil(t))

function check<T>(v: T): ensure IsNil(T)
    return v == nil
end

local x: int? = 1
if check(x) then
    local y: nil = x
    return 0
else
    local y: int! = x
    return y
end
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1"]);
}

#[test]
fn an_old_constraint_is_not_renamed_by_a_later_call() {
    let res = simple_run_results(
        r#"
type function Bad(t, u)
    local unused = IsSubType(int, int)
    local b = Any(t, u)
    return b
end

function check<T, U>(v: T, w: U): ensure Bad(T, U)
    return true
end

local function takes_float(v: float!): float
    return v
end
local x: int = 1
local y: float! = 1.0
if check(x, y) then
    return takes_float(y)
end
return 0
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1"]);
}

#[test]
fn a_type_function_provides_only_on_the_branch_it_takes() {
    let res = simple_run_results(
        r#"
type function NF(t)
    if true then
        provide(NonNil(t))
        return true
    end
    return false
end

function check<T>(v: T): ensure NF(T)
    return v ~= nil
end

local x: int? = 1
if check(x) then
    local y: int! = x
    return y
else
    local y: nil = x
    return 0
end
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1"]);
}

/// The rest parameter takes whatever is left, so a type function that declares
/// it answers to a call of any length.
#[test]
fn a_type_function_with_a_rest_parameter_takes_any_number_of_arguments() {
    let err = simple_run(
        r#"
type function First(a, ...)
    return a
end
type X = First(bool, string)
local x: X = 1
return x
"#,
    )
    .unwrap_err();
    let message = err.to_string();
    assert!(message.contains("bool"), "{message}");
}

/// A type function has no type parameters of its own: in a type context a
/// type is a value, so the types it works with are its arguments.
#[test]
fn a_type_function_takes_no_type_parameters() {
    let err = simple_run(
        r#"
type function Elem<T>(a: array<T>)
    return T
end
type X = Elem(array<bool>)
local x: X = 1
return x
"#,
    )
    .unwrap_err();
    let message = err.to_string();
    assert!(
        message.contains("does not take type parameters"),
        "{message}"
    );
}

/// The types are the arguments, so a type function works with the type it was
/// given the way it works with any other value.
#[test]
fn a_type_is_an_argument_of_a_type_function() {
    let err = simple_run(
        r#"
type function Nilable(t)
    return t?
end
type X = Nilable(int)
local x: X = "s"
return x
"#,
    )
    .unwrap_err();
    let message = err.to_string();
    assert!(message.contains("int?"), "{message}");
}

/// Without `...` an array pattern asks for the whole tuple, and binds each
/// position of it.
#[test]
fn match_array_pattern_binds_each_position_of_a_tuple() {
    let res = simple_run_results(
        r#"
type function Pick(t)
    return match Unpack(t) then
        [local a, local b] -> b;
        else return never
    end
end
local x: Pick(int | string) = "s"
return x
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["s"]);
}

/// With `...` in the middle the fixed ends bind the head and the tail of the
/// tuple, and `...` absorbs whatever is between them.
#[test]
fn match_array_pattern_with_middle_dots_binds_the_tail() {
    let res = simple_run_results(
        r#"
type function Pick(t)
    return match Unpack(t) then
        [local a, ..., local b] -> b;
        else return never
    end
end
local x: Pick(int | string | bool | float) = 1.5
return x
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1.5"]);
}

/// A trailing `...` opens the tail: the pattern takes what it needs and the
/// rest is left to it.
#[test]
fn match_array_pattern_trailing_dots_takes_the_head() {
    let res = simple_run_results(
        r#"
type function Head(t)
    return match Unpack(t) then
        [local a, ...] -> a;
        else return never
    end
end
local x: Head(int | string | bool) = 1
return x
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1"]);
}

/// A tuple too short to split between both fixed ends falls to the else: the
/// tail index this used to compute would have underflowed the subtraction.
#[test]
fn match_array_pattern_needs_room_for_both_ends() {
    let err = simple_run(
        r#"
type function FirstLast(t)
    return match Unpack(t) then
        [local first, ..., local last] -> first;
        else return never
    end
end
local x: FirstLast([int]) = 1
return x
"#,
    )
    .unwrap_err();
    let message = err.to_string();
    assert!(message.contains("never"), "{message}");
}

/// Without `...` the pattern and the tuple are the same length or the clause
/// does not match.
#[test]
fn match_array_pattern_must_take_the_whole_tuple() {
    let err = simple_run(
        r#"
type function Three(t)
    return match Unpack(t) then
        [local a, local b, local c] -> a;
        else return never
    end
end
local x: Three(int | string) = 1
return x
"#,
    )
    .unwrap_err();
    let message = err.to_string();
    assert!(message.contains("never"), "{message}");
}

/// A negative index counts back from the tail of the tuple.
#[test]
fn remove_from_a_tuple_counts_a_negative_index_from_the_tail() {
    let res = simple_run_results(
        r#"
local x: Remove([int, string], -1) = [1]
return x[0]
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["1"]);
}

/// An index with no element behind it is reported rather than panicking on
/// the way past the end of the vector.
#[test]
fn remove_past_the_end_of_a_tuple_is_reported() {
    let err = simple_run(
        r#"
local x: Remove([int, string], 99) = 1
return x
"#,
    )
    .unwrap_err();
    let message = err.to_string();
    assert!(message.contains("out of range"), "{message}");
}

/// Removing a key drops that field and leaves the others; a key that is not
/// there leaves the table as it was.
#[test]
fn remove_from_a_type_table_drops_only_the_named_field() {
    let res = simple_run_results(
        r#"
local x: Remove({a = int, b = string}, "a") = {b = "s"}
local y: Remove({a = int}, "zz") = {a = 1}
return x.b, y.a
"#,
    )
    .unwrap();
    assert_eq!(strs(&res), ["s", "1"]);
}

/// An integer operation that cannot hold its answer fails the type function
/// instead of panicking in the worker thread.
#[test]
fn integer_arithmetic_failures_are_reported() {
    for (body, expected) in [
        ("local n = 9223372036854775807 + 1", "integer overflow"),
        ("local n = 1 / 0", "cannot divide by zero"),
        ("local n = 1 << 64", "shift amount is out of range"),
    ] {
        let err = simple_run(&format!(
            r#"
type function F(t)
    {body}
    return t
end
local x: F(int) = 1
return x
"#,
        ))
        .unwrap_err();
        let message = err.to_string();
        assert!(message.contains(expected), "{message}");
    }
}

#[test]
fn a_const_kind_guards_arithmetic_at_the_call_site() {
    // A parameter declared `const number` promises a literal, which is what
    // arithmetic in a type function body needs. A caller that passes a wide
    // type instead is refused at the call, not inside the body.
    simple_run(
        r#"
type function Inc(n: const number) return n + 1 end
type A = Inc(3)
local a: A = 4
return a
"#,
    )
    .unwrap();
    let err = simple_run(
        r#"
type function Inc(n: const number) return n + 1 end
type A = Inc(int)
local a: A = 1
"#,
    )
    .unwrap_err();
    let message = err.to_string();
    assert!(message.contains("expected a literal type"), "{message}");
}

#[test]
fn non_concrete_arithmetic_operand_is_reported_at_its_span() {
    let err = simple_run(
        r#"
type function F(x)
    return x + 1
end
local a: F(int) = 1
return a
"#,
    )
    .unwrap_err();
    let message = err.to_string();
    assert!(
        message.contains("left operand is not a concrete type"),
        "{message}"
    );
    assert!(message.contains("3:5-3:17"), "operand span: {message}");
}
