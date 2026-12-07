//! Constant tables and arrays: `@const` can hold an aggregate, and the value
//! is materialised once as an immutable runtime table.

use duka_lib::harness::simple_run_last;
use duka_lib::value::RuntimeValue;

#[test]
fn at_const_holds_a_table() {
    let src = "@const local Schema = { a = 1, b = \"s\" }\nreturn Schema.a + 1\n";
    assert_eq!(simple_run_last(src).unwrap(), RuntimeValue::Int(2));
}

#[test]
fn at_const_holds_an_array() {
    let src = "@const local A = [1, 2, 3]\nreturn A[2]\n";
    assert_eq!(simple_run_last(src).unwrap(), RuntimeValue::Int(3));
}

#[test]
fn a_const_table_is_a_literal_type() {
    let src = "@const local Num = 1\n@const local Schema = { a = Num }\nreturn Schema.a\n";
    assert_eq!(simple_run_last(src).unwrap(), RuntimeValue::Int(1));
}

#[test]
fn a_constant_aggregate_can_be_nested() {
    let src =
        "@const local S = { inner = { a = 5 }, list = [1, 2] }\nreturn S.inner.a + S.list[1]\n";
    assert_eq!(simple_run_last(src).unwrap(), RuntimeValue::Int(7));
}
