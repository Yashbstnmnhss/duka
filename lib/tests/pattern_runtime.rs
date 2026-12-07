//! Pattern types are sets of values, and `is` can ask the runtime about them.

use duka_lib::harness::{simple_run, simple_run_last};
use duka_lib::value::RuntimeValue;

fn last(src: &str) -> RuntimeValue {
    simple_run_last(src).unwrap()
}

fn boolean(src: &str) -> bool {
    match last(src) {
        RuntimeValue::Bool(b) => b,
        other => panic!("expected a bool, got {other:?}"),
    }
}

#[test]
fn a_numeric_pattern_is_checked_against_a_literal_at_compile_time() {
    // The checker knows the value, so the two answers are decided without a
    // runtime test.
    assert!(boolean("return is.<int & where(> 3)>(5)\n"));
    assert!(!boolean("return is.<int & where(> 3)>(2)\n"));
    // and an impossible combination is false rather than an error
    assert!(!boolean("return is.<int & where(> 3)>(\"s\")\n"));
}

#[test]
fn a_numeric_pattern_becomes_a_runtime_check() {
    assert!(boolean(
        "local x: int = 5\nreturn is.<int & where(> 3)>(x)\n"
    ));
    assert!(!boolean(
        "local x: int = 2\nreturn is.<int & where(> 3)>(x)\n"
    ));
    // a half-open range keeps its ends: [2, 5) holds 2 and 4, not 5
    assert!(boolean(
        "local x: int = 2\nreturn is.<int & where(2..5)>(x)\n"
    ));
    assert!(boolean(
        "local x: int = 4\nreturn is.<int & where(2..5)>(x)\n"
    ));
    assert!(!boolean(
        "local x: int = 5\nreturn is.<int & where(2..5)>(x)\n"
    ));
}

#[test]
fn patterns_of_different_families_keep_both_parts() {
    // `> 0` is numeric and `len > 2` is textual; combining them used to drop
    // one of the two. Both are asked now.
    let src = "local s: string = \"abc\"\n\
               return is.<string & where(len > 2) & where(starts(\"ab\"))>(s)\n";
    assert!(boolean(src));
    let src = "local s: string = \"abc\"\n\
               return is.<string & where(len > 2) & where(starts(\"zz\"))>(s)\n";
    assert!(!boolean(src));
}

#[test]
fn a_text_pattern_becomes_a_runtime_check() {
    assert!(boolean(
        "local s: string = \"abcd\"\nreturn is.<where(len > 2)>(s)\n"
    ));
    assert!(!boolean(
        "local s: string = \"a\"\nreturn is.<where(len > 2)>(s)\n"
    ));
    assert!(boolean(
        "local s: string = \"user@host\"\nreturn is.<where(has(\"@\"))>(s)\n"
    ));
    assert!(!boolean(
        "local s: string = \"userhost\"\nreturn is.<where(has(\"@\"))>(s)\n"
    ));
    assert!(boolean(
        "local s: string = \"abcd\"\nreturn is.<where(starts(\"ab\"))>(s)\n"
    ));
}

#[test]
fn a_quantified_pattern_walks_the_container() {
    assert!(boolean(
        "local a: array<int> = [1, 2, 3]\nreturn is.<where(forall > 0)>(a)\n"
    ));
    assert!(!boolean(
        "local a: array<int> = [1, -2, 3]\nreturn is.<where(forall > 0)>(a)\n"
    ));
    assert!(boolean(
        "local a: array<int> = [-1, 2]\nreturn is.<where(exists > 0)>(a)\n"
    ));
    assert!(!boolean(
        "local a: array<int> = [-1, -2]\nreturn is.<where(exists > 0)>(a)\n"
    ));
    // an empty container: forall holds, exists does not
    assert!(boolean(
        "local a: array<int> = []\nreturn is.<where(forall > 0)>(a)\n"
    ));
    assert!(!boolean(
        "local a: array<int> = []\nreturn is.<where(exists > 0)>(a)\n"
    ));
}

#[test]
fn a_pattern_can_be_written_as_a_math_proposition() {
    // interval notation, with the brackets saying whether an end is included
    assert!(boolean(
        "local x: int = 5\nreturn is.<int & where(∈ [0, 10))>(x)\n"
    ));
    assert!(!boolean(
        "local x: int = 10\nreturn is.<int & where(∈ [0, 10))>(x)\n"
    ));
    assert!(boolean(
        "local x: int = 10\nreturn is.<int & where(∈ [0, 10])>(x)\n"
    ));
    // an unbounded end
    assert!(boolean(
        "local x: int = 999\nreturn is.<int & where(∈ [0, ∞))>(x)\n"
    ));
    assert!(!boolean(
        "local x: int = -1\nreturn is.<int & where(∈ [0, ∞))>(x)\n"
    ));
    // a chained comparison around the subject
    assert!(boolean(
        "local x: int = 5\nreturn is.<int & where(0 ≤ _ < 10)>(x)\n"
    ));
    assert!(!boolean(
        "local x: int = -1\nreturn is.<int & where(0 ≤ _ < 10)>(x)\n"
    ));
    // logic symbols
    assert!(boolean(
        "local x: int = 5\nreturn is.<int & where(¬ (> 10) ∧ < 10)>(x)\n"
    ));
}

#[test]
fn a_structural_pattern_reads_the_members_of_a_record() {
    assert!(boolean(
        "local x: { a: int, b: string } = { a = 1, b = \"s\" }\n\
         return is.<where(member(\"a\"))>(x)\n"
    ));
    assert!(!boolean(
        "local x: { a: int } = { a = 1 }\nreturn is.<where(member(\"zz\"))>(x)\n"
    ));
    assert!(boolean(
        "local x: { a: int } = { a = 1 }\nreturn is.<where(field(\"a\", > 0))>(x)\n"
    ));
    assert!(!boolean(
        "local x: { a: int } = { a = 1 }\nreturn is.<where(field(\"a\", > 5))>(x)\n"
    ));
    // a member that is not there fails the field predicate instead of
    // comparing nil with a number
    assert!(!boolean(
        "local x: { a: int? } = { a = nil }\nreturn is.<where(field(\"a\", > 0))>(x)\n"
    ));
}

#[test]
fn a_pattern_narrows_the_branch_it_guards() {
    let src = "local x: int | string = 5\n\
               if is.<int & where(> 3)>(x) then\n\
                   local n: int = x\n\
                   return n\n\
               end\n\
               return 0\n";
    assert_eq!(last(src), RuntimeValue::Int(5));
}

#[test]
fn a_pattern_the_runtime_cannot_ask_is_refused() {
    // A regex needs the engine, which the generated check does not carry.
    let err =
        simple_run("local s: string = \"aa\"\nreturn is.<where(regex(\"a+\"))>(s)\n").unwrap_err();
    assert!(err.to_string().contains("runtime"), "{err}");
}
