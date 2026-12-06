//! Unit and nominal labels, including standalone unit/nominal userdata.

use duka_lib::harness::{simple_run, simple_run_results};

#[test]
fn a_standalone_unit_takes_the_algebra_of_a_label() {
    simple_run_results(
        r#"
type Speed = Units.Of(Units.Mul(Units.Meter, Units.Second), float)
type NotSpeed = Units.With(float, Units.New("m"))
local s: Speed = 1.0
return 1
"#,
    )
    .unwrap();

    // the standalone product has the unit m*s, so an m-only place refuses it
    assert!(
        simple_run(
            r#"
type Speed = Units.Of(Units.Mul(Units.Meter, Units.Second), float)
type NotSpeed = Units.With(float, Units.New("m"))
local s: Speed = 1.0
local wrong: NotSpeed = s
return 1
"#
        )
        .is_err()
    );
}

#[test]
fn a_standalone_unit_can_be_powered_and_squared() {
    simple_run_results(
        r#"
type Area = Units.Of(Units.Pow(Units.Meter, 2), float)
type Length = Units.Of(Units.Sqrt(Units.New("m^2")), float)
local a: Area = 1.0
local l: Length = 1.0
return 1
"#,
    )
    .unwrap();
}

#[test]
fn unit_binaries_do_not_need_parentheses() {
    simple_run_results(
        r#"
type SSS = Units.Meter * Units.Meter / Units.Meter
type V = SSS / Units.Second * SSS
type V2 = V * V
return as.<V2>(1)
"#,
    )
    .unwrap();
}

#[test]
fn a_standalone_nominal_userdata_is_its_name() {
    simple_run_results(
        r#"
type HasA = Nominals.Has(Nominals.New("a"), "a")
type HasB = Nominals.Has(Nominals.New("a"), "b")
local pa: HasA = true
local no_b: HasB = false
return 1
"#,
    )
    .unwrap();
}

#[test]
fn several_nominal_labels_coexist() {
    simple_run_results(
        r#"
type A = Nominals.With(int, "a")
type B = Nominals.Push(A, "b")
type HasA = Nominals.Has(B, "a")
type HasB = Nominals.Has(B, "b")
local pa: HasA = true
local pb: HasB = true
return 1
"#,
    )
    .unwrap();

    // `B` keeps both names, so arithmetic on two `B`s is still a `B`.
    simple_run_results(
        r#"
type A = Nominals.With(int, "a")
type B = Nominals.Push(A, "b")
function add(x: B, y: B): B
    return x + y
end
local z: B = add(as.<B>(1), as.<B>(2))
return z
"#,
    )
    .unwrap();
}

#[test]
fn removing_one_nominal_leaves_the_other() {
    simple_run_results(
        r#"
type A = Nominals.With(int, "a")
type B = Nominals.Push(A, "b")
type NoB = Nominals.Remove(B, "b")
type HasA = Nominals.Has(NoB, "a")
type HasB = Nominals.Has(NoB, "b")
local pa: HasA = true
local no_b: HasB = false
return 1
"#,
    )
    .unwrap();
}
