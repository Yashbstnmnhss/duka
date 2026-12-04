//! `require` / `match` statements in a function's `where` block.

use duka_lib::harness::simple_run_last;
use duka_lib::value::RuntimeValue;

#[test]
fn require_and_match_are_usable_in_where() {
    let src = "\
type function Integral(T)
    return T == int or T == float
end
type function Addable(T)
    if T == int then
        return T, T
    end
    return false
end
function add<T>(a: T, b: T)
where
    require Integral(T),
    match [Other, R] = Addable(T)
    return a + b
end
return add(1, 2)
";
    assert_eq!(simple_run_last(src).unwrap(), RuntimeValue::Int(3));
}

#[test]
fn a_failed_require_is_reported_at_the_call() {
    let src = "\
type function Integral(T)
    return T == int
end
function f<T>(x: T): T where require Integral(T) return x end
return f(\"x\")
";
    assert!(simple_run_last(src).is_err());
}

#[test]
fn a_failed_match_is_reported_at_the_call() {
    let src = "\
type function Addable(T)
    if T == int then
        return T, T
    end
    return false
end
function f<T>(x: T): T where match [A, B] = Addable(T) return x end
return f(\"x\")
";
    assert!(simple_run_last(src).is_err());
}
