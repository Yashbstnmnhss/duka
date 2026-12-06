use duka_lib::harness::simple_run;

/// A type parameter of an earlier function must not stay in the enclosing
/// scope, or a later `type V` resolves to that parameter and unit algebra on
/// the alias fails with "neither operand is a concrete type".
#[test]
fn a_function_type_parameter_does_not_shadow_a_later_alias() {
    let src = r#"
function F<V>()
    return 1
end
type SSS = (Units.Meter * Units.Meter / Units.Meter)
type V = (SSS / Units.Second * SSS)
type V2 = V * V
return as.<V2>(1)
"#;
    simple_run(src).unwrap();
}
