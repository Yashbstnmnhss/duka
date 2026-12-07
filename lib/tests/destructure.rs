//! Destructuring with annotations and defaults, and the `is` / `??` operators.

use duka_lib::harness::{simple_run, simple_run_last};

fn last(src: &str) -> duka_lib::value::RuntimeValue {
    simple_run_last(src).unwrap()
}

fn int(n: i64) -> duka_lib::value::RuntimeValue {
    duka_lib::value::RuntimeValue::Int(n as _)
}

#[test]
fn a_binding_default_applies_only_to_nil() {
    assert_eq!(
        last(
            "function f(t: { a: int?, b: int }): int\n\
             local { a: int ?? 1, b } = t\n\
             return a + b\n\
             end\n\
             return f({ a = nil, b = 2 })\n"
        ),
        int(3)
    );
    // `false`, `0` and `""` are values, not absences.
    assert_eq!(
        last(
            "function f(t: { a: int? }): int\n\
             local { a ?? 5 } = t\n\
             return a\n\
             end\n\
             return f({ a = 0 })\n"
        ),
        int(0)
    );
}

#[test]
fn nil_or_narrows_a_nilable_value() {
    assert_eq!(
        last(
            "function f(t: { a: int? }): int\n\
             local x: int = t.a ?? 1\n\
             return x\n\
             end\n\
             return f({ a = nil })\n"
        ),
        int(1)
    );
}

#[test]
fn a_nested_pattern_can_carry_a_type_and_a_default() {
    let src = "type Pair = { x: int, y: int }\n\
               function f(t: { p: Pair? }): int\n\
               local { p = { x, y }: Pair ?? { x = 1, y = 2 } } = t\n\
               return x + y\n\
               end\n\
               return f({ p = nil })\n";
    assert_eq!(last(src), int(3));

    let src = "type Pair = { x: int, y: int }\n\
               function f(t: { p: Pair? }): int\n\
               local { p = { x, y }: Pair ?? { x = 1, y = 2 } } = t\n\
               return x + y\n\
               end\n\
               return f({ p = { x = 3, y = 4 } })\n";
    assert_eq!(last(src), int(7));
}

#[test]
fn an_array_element_can_carry_a_type_and_a_default() {
    let src = "function f(t: [int?, int]): int\n\
               local [a: int ?? 7, b] = t\n\
               return a + b\n\
               end\n\
               return f([nil, 2])\n";
    assert_eq!(last(src), int(9));
}

#[test]
fn parameters_can_be_destructured() {
    assert_eq!(
        last(
            "function f({ a, b: int ?? 2 }) return a + b end\n\
             return f({ a = 1 })\n"
        ),
        int(3)
    );
    assert_eq!(
        last("function g([x, y]) return x + y end\nreturn g([1, 2])\n"),
        int(3)
    );
}

#[test]
fn a_destructured_parameter_can_carry_a_whole_default() {
    assert_eq!(
        last(
            "function f({ a, b } ?? { a = 1, b = 2 }) return a + b end\n\
             return f(nil)\n"
        ),
        int(3)
    );
}

#[test]
fn nil_or_is_an_expression_operator() {
    assert_eq!(
        last("local x = nil ?? 5\nlocal y = 0 ?? 7\nreturn x + y\n"),
        int(5)
    );
}

#[test]
fn is_tests_the_runtime_kind_and_narrows() {
    let src = "local x: int | string = 1\n\
               if is.<int>(x) then local n: int = x return n end\n\
               return 0\n";
    assert_eq!(last(src), int(1));

    let src = "local x: int | string = \"a\"\n\
               if is.<int>(x) then return 1 else return 0 end\n";
    assert_eq!(last(src), int(0));
}

#[test]
fn is_works_as_a_standalone_expression() {
    // assigned to a local
    assert_eq!(
        last("local x: int | string = 1\nlocal b = is.<int>(x)\nreturn b\n"),
        duka_lib::value::RuntimeValue::Bool(true)
    );
    // returned directly
    assert_eq!(
        last("return is.<string>(1)\n"),
        duka_lib::value::RuntimeValue::Bool(false)
    );
    // written against a bool annotation
    assert_eq!(
        last("local b: bool = is.<int>(1)\nif b then return 1 else return 0 end\n"),
        int(1)
    );
    // composed with another operator
    assert_eq!(
        last("local x: int | string = \"a\"\nreturn is.<int>(x) or is.<string>(x)\n"),
        duka_lib::value::RuntimeValue::Bool(true)
    );
}

#[test]
fn is_narrows_the_failing_branch_too() {
    let src = "local x: int | string = \"a\"\n\
               if is.<int>(x) then return 1 else local s: string = x return 0 end\n";
    assert_eq!(last(src), int(0));
}

#[test]
fn is_probes_the_fields_of_a_record() {
    // The runtime cannot tell one table from another, so a record test reads
    // the fields it declares rather than only checking `table`.
    assert_eq!(
        last("local x: { a: int | string } = { a = 5 }\nreturn is.<{ a: int }>(x)\n"),
        duka_lib::value::RuntimeValue::Bool(true)
    );
    assert_eq!(
        last("local x: { a: int | string } = { a = \"s\" }\nreturn is.<{ a: int }>(x)\n"),
        duka_lib::value::RuntimeValue::Bool(false)
    );
    // a nil field is not an int
    assert_eq!(
        last("local x: { a: int? } = { a = nil }\nreturn is.<{ a: int }>(x)\n"),
        duka_lib::value::RuntimeValue::Bool(false)
    );
}

#[test]
fn is_refuses_a_type_the_runtime_cannot_see() {
    // A type parameter is erased, so there is nothing to test against. Saying
    // `true` (or a table check) would answer for a type that was never seen.
    let err = simple_run(
        "function f<T>(x: T)\n\
         return is.<T>(x)\n\
         end\n\
         return f(1)\n",
    )
    .unwrap_err();
    assert!(err.to_string().contains("runtime"), "{err}");
}

#[test]
fn is_still_reads_its_target_once_when_the_answer_is_known() {
    // The answer is known statically, but the call in the target still runs.
    let src = "local n = 0\n\
               local function f(): int n += 1 return 1 end\n\
               local _ = is.<int>(f())\n\
               return n\n";
    assert_eq!(last(src), int(1));
}

#[test]
fn a_condition_pattern_tests_its_annotation() {
    let src = "function f(v: { a: int | string }): int\n\
               if local { a: int } = v then local n: int = a return n end\n\
               return 0\n\
               end\n\
               return f({ a = 5 })\n";
    assert_eq!(last(src), int(5));

    let src = "function f(v: { a: int | string }): int\n\
               if local { a: int } = v then return 1 else return 0 end\n\
               end\n\
               return f({ a = \"x\" })\n";
    assert_eq!(last(src), int(0));
}

#[test]
fn a_condition_pattern_reads_through_a_nilable_source() {
    let src = "function f(v: { a: int | string }?): int\n\
               if local { a: int } = v then local n: int = a return n end\n\
               return 0\n\
               end\n\
               return f({ a = 5 })\n";
    assert_eq!(last(src), int(5));

    let src = "function f(v: { a: int | string }?): int\n\
               if local { a: int } = v then return 1 else return 0 end\n\
               end\n\
               return f(nil)\n";
    assert_eq!(last(src), int(0));
}

#[test]
fn a_default_is_refused_in_a_condition_pattern() {
    let err = simple_run(
        "local v = { a = nil }\n\
         if local { a ?? 1 } = v then return 1 end\n\
         return 0\n",
    )
    .unwrap_err();
    assert!(err.to_string().contains("??"), "{err}");
}
