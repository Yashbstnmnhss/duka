use duka_lib::harness::simple_run;

#[test]
fn mutating_array_builtins_require_mutable_arrays() {
    simple_run(
        r#"
local values: array<int> = [1]
array.push(values, 2)
local item: int = array.pop(values)
array.insert(values, 0, item)
array.remove(values, 0)
array.sort(values)
local readonly: Readonly(array<int>) = values
local count: int = array.len(readonly)
local contains: bool = array.has(readonly, 2)
"#,
    )
    .expect("mutable arrays can be changed");

    assert!(
        simple_run(
            r#"
local values: array<int> = [1]
local readonly: ShallowReadonly(array<int>) = values
array.push(readonly, 2)
"#,
        )
        .is_err(),
        "push must reject a shallow-readonly array"
    );
    assert!(
        simple_run(
            r#"
local values: array<int> = [1]
local readonly: Readonly(array<int>) = values
array.pop(readonly)
"#,
        )
        .is_err(),
        "pop must reject a deep-readonly array"
    );
}
