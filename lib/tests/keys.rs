use duka_lib::harness::simple_run;

#[test]
fn keys_of_a_record_are_literal_types() {
    simple_run(
        r#"
type Point = { x: int, y: int }
type K = Keys(Point)
local a: K[0] = "x"
local b: K[1] = "y"
return a
"#,
    )
    .unwrap();
}

#[test]
fn keys_rejects_a_key_that_is_not_there() {
    let err = simple_run(
        r#"
type Point = { x: int, y: int }
local a: Keys(Point)[0] = "z"
return a
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains('x'), "{err}");
}

#[test]
fn keys_of_a_non_record_is_empty() {
    simple_run(
        r#"
type K = Keys(int)
type L = [K]
return 0
"#,
    )
    .unwrap();
}
