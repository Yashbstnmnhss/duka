//! Units as type-context userdata with Rust-defined algebra.

use duka_lib::harness::simple_run;

#[test]
fn unit_algebra_needs_no_metamethod_table() {
    // `Unit` is userdata now; the operators work without a `__mul` table on it.
    simple_run(
        r#"
type Meter = Units.New("m")
type Second = Units.New("s")
type Velocity = Units.With(float, (Meter / Second))
return as.<Velocity>(1.0)
"#,
    )
    .unwrap();
}

#[test]
fn a_unit_divides_into_a_derived_unit() {
    simple_run(
        r#"
type Meter = Units.New("m")
type Second = Units.New("s")
type Velocity = Units.With(float, (Meter / Second))
function speed(v: Velocity): Velocity?
    return v
end
return speed(as.<Velocity>(1.0))
"#,
    )
    .unwrap();
}

#[test]
fn a_unit_power_scales_the_exponents() {
    simple_run(
        r#"
type Meter = Units.New("m")
type Area = Units.With(float, (Meter ^ 2))
return as.<Area>(2.0)
"#,
    )
    .unwrap();
}

#[test]
fn a_unit_power_needs_a_whole_constant() {
    assert!(
        simple_run(
            r#"
type Meter = Units.New("m")
type Nope = Units.With(float, (Meter ^ 2.5))
return 1
"#
        )
        .is_err()
    );
}

#[test]
fn an_operator_without_a_metatable_is_refused() {
    assert!(
        simple_run(
            r#"
type Nope = Units.With(float, (1 / 2))
return 1
"#
        )
        .is_err()
    );
}

#[test]
fn a_derived_unit_nests() {
    simple_run(
        r#"
type Meter = Units.New("m")
type Second = Units.New("s")
type Accel = Units.With(float, ((Meter / Second) / Second))
local a: Accel = as.<Accel>(9.8)
return a
"#,
    )
    .unwrap();
}

#[test]
fn a_unit_chain_keeps_combining() {
    simple_run(
        r#"
type Meter = Units.New("m")
type Second = Units.New("s")
type Force = Units.With(float, (((Meter / Second) ^ 2) * Second))
local a: Force = as.<Force>(1.0)
return a
"#,
    )
    .unwrap();
}

#[test]
fn a_dimensionless_text_handed_to_with_unit_leaves_the_base() {
    simple_run(
        r#"
type Plain = Units.With(float, Units.New("1"))
return as.<Plain>(1.0)
"#,
    )
    .unwrap();
}
