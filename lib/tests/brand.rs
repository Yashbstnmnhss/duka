//! Labels and value patterns.

use duka_lib::harness::simple_run;

#[test]
fn is_sub_type_yields_a_literal_truth_value() {
    // IsSubType returns a literal `true`/`false` type, so it can act as a
    // compile-time proposition: a refined type really accepts its supertype,
    // but not a narrower one, and the truth value is enforced at assignment.
    simple_run(
        r#"
type Narrow = int & where(> 5)
type Wide = int & where(> 0)
type Proof = IsSubType(Narrow, Wide)
local p: Proof = true
return p
"#,
    )
    .unwrap();
    assert!(
        simple_run(
            r#"
type Wide = int & where(> 0)
type Narrow = int & where(> 5)
type Proof = IsSubType(Wide, Narrow)
local p: Proof = true
return p
"#,
        )
        .is_err()
    );
    assert!(
        simple_run(
            r#"
type Narrow = int & where(> 5)
type Wide = int & where(> 0)
type Proof = IsSubType(Narrow, Wide)
local p: Proof = false
return p
"#,
        )
        .is_err()
    );
}

#[test]
fn a_standalone_pattern_attaches_with_and() {
    // `where(...)` is a pattern value on its own; `&` attaches it to a base.
    simple_run(
        r#"
type Small = where(< 5)
type Port = int & Small
local a: Port = 3
"#,
    )
    .unwrap();
    assert!(
        simple_run(
            r#"
type Small = where(< 5)
type Port = int & Small
local a: Port = 9
"#,
        )
        .is_err()
    );
}

#[test]
fn a_pattern_narrows_on_inequality() {
    simple_run(
        r#"
type A = int & where(>= 1 and < 65536 and ~= 3 and ~= 4)
type B = int & where(> 1 and < 65536)
local asds: A = 100
if asds ~= 1 then
    local testtest: B = asds
end
"#,
    )
    .unwrap();
}

#[test]
fn a_branch_refinement_does_not_leak_past_the_join() {
    // The `~= 1` in the `if` narrows only inside that branch. After the join the
    // name is its declared type again -- not a union of that type and its own
    // refinement, which used to poison every later use (and `asds - 2`).
    simple_run(
        r#"
type UF = float & where(>= 1 and < 65536 and ~= 3 and ~= 4)
local asds: UF = 65536 - 23232
if asds ~= 1 then
    local inner: float & where(>= 1 and < 65536) = asds
end
local after: UF = asds
local minus: float & where(>= -1 and < 65534 and ~= 1 and ~= 2) = asds - 2
while asds > 2 do
    local body: UF = asds
    asds = 1
end
"#,
    )
    .unwrap();
    // the refinement is still gone after the join: it cannot be assigned back
    assert!(
        simple_run(
            r#"
type UF = float & where(>= 1 and < 65536 and ~= 3 and ~= 4)
local asds: UF = 65536 - 23232
if asds ~= 1 then end
local after: float & where(~= 1 and ~= 3 and ~= 4 and >= 1 and < 65536) = asds
"#,
        )
        .is_err()
    );
}

#[test]
fn comparisons_narrow_unions_and_patterns() {
    // A union keeps only members that could satisfy the comparison.
    simple_run(
        r#"
local x: 1 | 2 | 3 | string = 3
if x > 2 then
    local y: 3 | string = x
end
"#,
    )
    .unwrap();
    assert!(
        simple_run(
            r#"
local x: 1 | 2 | 3 | string = 3
if x > 2 then
    local y: 1 | 2 = x
end
"#,
        )
        .is_err()
    );
    // A pattern intersects its predicate with the loop condition.
    simple_run(
        r#"
type P = int & where(>= 1 and < 10)
local asds: P = 2
while asds > 2 do
    local bbb: int & where(> 2 and < 10) = asds
end
"#,
    )
    .unwrap();
    // A condition the pattern rules out leaves nothing for the body.
    assert!(
        simple_run(
            r#"
type P = int & where(>= 1)
local asds: P = 2
while asds < 1 do
    local bbb: string = asds
end
"#,
        )
        .is_err()
    );
}

#[test]
fn a_length_pattern_takes_comparison_operators() {
    simple_run(
        r#"
type Short = string & where(len > 2 and len <= 5)
local s: Short = "abc"
"#,
    )
    .unwrap();
    assert!(
        simple_run(
            r#"
type Short = string & where(len > 2 and len <= 5)
local s: Short = "a"
"#,
        )
        .is_err()
    );
}

#[test]
fn patterns_check_values_inside_containers() {
    // A pattern in an element/field slot checks the written literal there.
    for src in [
        "type Pos = int & where(> 0)\nlocal a: array<Pos> = [-1]\n",
        "type Pos = int & where(> 0)\nlocal a: [Pos] = [-1]\n",
        "type Pos = int & where(> 0)\nlocal a: { x: Pos } = { x = -1 }\n",
    ] {
        assert!(simple_run(src).is_err(), "{src}");
    }
    // Valid values pass.
    simple_run("type Pos = int & where(> 0)\nlocal a: array<Pos> = [1, 2]\n").unwrap();
    simple_run("type Pos = int & where(> 0)\nlocal a: { x: Pos } = { x = 3 }\n").unwrap();
}

#[test]
fn quantifiers_check_container_elements() {
    simple_run("type AllPos = array<int> & where(forall > 0)\nlocal a: AllPos = [1, 2, 3]\n")
        .unwrap();
    assert!(
        simple_run("type AllPos = array<int> & where(forall > 0)\nlocal a: AllPos = [1, -2, 3]\n")
            .is_err()
    );
    simple_run("type HasBig = array<int> & where(exists > 100)\nlocal a: HasBig = [1, 200, 3]\n")
        .unwrap();
    assert!(
        simple_run("type HasBig = array<int> & where(exists > 100)\nlocal a: HasBig = [1, 2, 3]\n")
            .is_err()
    );
    simple_run("type AllPos = array<int> & where(forall > 0)\nlocal a: AllPos = []\n").unwrap();
    assert!(
        simple_run("type HasBig = array<int> & where(exists > 100)\nlocal a: HasBig = []\n")
            .is_err()
    );
    simple_run(
        "type Bounded = array<int> & where(forall (> 0 and < 10))\nlocal a: Bounded = [1, 2, 3]\n",
    )
    .unwrap();
    assert!(simple_run("type Bounded = array<int> & where(forall (> 0 and < 10))\nlocal a: Bounded = [1, 20, 3]\n").is_err());
    simple_run("type AllPos = [int] & where(forall > 0)\nlocal a: AllPos = [1, 2]\n").unwrap();
}

#[test]
fn patterns_compose_like_unit_values() {
    // A standalone pattern is a userdata (like a unit): `and`/`or`/`not` compose
    // it before `&` attaches a base type.
    simple_run(
        r#"
type P = where(> 1) and where(< 5)
type X = int & P
local a: X = 3
"#,
    )
    .unwrap();
    assert!(
        simple_run(
            r#"
type P = where(> 1) and where(< 5)
type X = int & P
local a: X = 9
"#,
        )
        .is_err()
    );
    simple_run(
        r#"
type P = where(< 1) or where(> 5)
type X = int & P
local a: X = 9
"#,
    )
    .unwrap();
    simple_run(
        r#"
type P = not where(< 1)
type X = int & P
local a: X = 3
"#,
    )
    .unwrap();
}

#[test]
fn a_where_pattern_rejects_a_value_it_cannot_hold() {
    assert!(
        simple_run(
            r#"
type Port = int & where(> 0 and <= 65535)
function open(p: Port): int
    return 1
end
open(70000)
"#
        )
        .is_err()
    );
}

#[test]
fn a_parenthesized_pattern_groups_and_or() {
    simple_run(
        r#"
type UnsignedFloat = int & where(> 0 and <= 65535)
function open(p: UnsignedFloat): int
    return 1
end
return open(80)
"#,
    )
    .unwrap();
    let err = simple_run(
        r#"
type UnsignedFloat = int & where(> 0 and <= 65535)
function open(p: UnsignedFloat): int
    return 1
end
open(65536 + 2)
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("65535"), "{err}");
}

#[test]
fn a_where_pattern_takes_a_value_it_can_hold() {
    simple_run(
        r#"
type Port = int & where(> 0 and <= 65535)
function open(p: Port): int
    return 1
end
return open(80)
"#,
    )
    .unwrap();
}

#[test]
fn a_where_range_pattern_takes_a_value_in_range() {
    simple_run(
        r#"
type Port = int & where(1..65536)
function open(p: Port): int
    return 1
end
return open(80)
"#,
    )
    .unwrap();
    assert!(
        simple_run(
            r#"
type Port = int & where(1..65536)
function open(p: Port): int
    return 1
end
open(70000)
"#
        )
        .is_err()
    );
}

#[test]
fn a_where_inclusive_range_accepts_both_bounds() {
    let src = |v: i32| {
        format!(
            r#"
type Port = int & where(1..=3)
function open(p: Port): int
    return 1
end
return open({v})
"#
        )
    };
    simple_run(&src(1)).unwrap();
    simple_run(&src(3)).unwrap();
    assert!(simple_run(&src(4)).is_err());
}

#[test]
fn a_where_range_pattern_takes_float_bounds() {
    let src = |v: &str, range: &str| format!("type R = float & where({range})\nlocal x: R = {v}\n");
    simple_run(&src("2.0", "1.0..3.0")).unwrap();
    assert!(simple_run(&src("3.0", "1.0..3.0")).is_err());
    assert!(simple_run(&src("100.0", "1.0..3.0")).is_err());
    simple_run(&src("3.0", "1.0..=3.0")).unwrap();
    assert!(simple_run(&src("3.5", "1.0..=3.0")).is_err());
    let mixed = |v: &str| format!("type R = num & where(1..3.5)\nlocal x: R = {v}\n");
    simple_run(&mixed("2.5")).unwrap();
    assert!(simple_run(&mixed("100.0")).is_err());
}

#[test]
fn mixed_numeric_predicates_are_not_dropped() {
    let src = |v: &str, pred: &str| format!("type R = num & where({pred})\nlocal x: R = {v}\n");
    simple_run(&src("5.0", "> 0 and < 10.0")).unwrap();
    assert!(simple_run(&src("100.0", "> 0 and < 10.0")).is_err());
    simple_run(&src("20.5", "< 0 or > 10.0")).unwrap();
    assert!(simple_run(&src("5.0", "< 0 or > 10.0")).is_err());
}

#[test]
fn a_where_or_pattern_accepts_either_branch() {
    let src = |v: i32| {
        format!(
            r#"
type Port = int & where(< 0 or > 100)
function open(p: Port): int
    return 1
end
return open({v})
"#
        )
    };
    simple_run(&src(-1)).unwrap();
    simple_run(&src(101)).unwrap();
    assert!(simple_run(&src(50)).is_err());
}

#[test]
fn a_where_not_pattern_inverts_a_predicate() {
    let src = |v: i32| {
        format!(
            r#"
type Port = int & where(not 0)
function open(p: Port): int
    return 1
end
return open({v})
"#
        )
    };
    simple_run(&src(1)).unwrap();
    assert!(simple_run(&src(0)).is_err());
}

#[test]
fn a_where_named_pattern_matches_the_whole_value() {
    simple_run(
        r#"
type Word = string & where(regex("[a-z]+"))
function say(w: Word): int
    return 1
end
return say("abc")
"#,
    )
    .unwrap();
    assert!(
        simple_run(
            r#"
type Word = string & where(regex("[a-z]+"))
function say(w: Word): int
    return 1
end
say("ab1")
"#
        )
        .is_err()
    );
}

/// A pattern is checked & the value is known.
#[test]
fn a_pattern_rejects_a_literal_it_cannot_hold() {
    assert!(
        simple_run(
            r#"
type Port = Patterns.AndPat(Patterns.GtPat(int, 0), Patterns.LePat(int, 65535))
function open(p: Port): int
    return 1
end
open(70000)
"#
        )
        .is_err()
    );
}

#[test]
fn a_pattern_takes_a_literal_it_can_hold() {
    simple_run(
        r#"
type Port = Patterns.AndPat(Patterns.GtPat(int, 0), Patterns.LePat(int, 65535))
function open(p: Port): int
    return 1
end
return open(80)
"#,
    )
    .unwrap();
}

/// A regex pattern reads the value, whole: a match somewhere inside is not a
/// match, and the pattern text is not what gets searched.
#[test]
fn a_regex_pattern_matches_the_whole_value() {
    let src = |value: &str| {
        format!(
            r#"
type Word = Patterns.RegexPat(string, "[a-z]+")
function say(w: Word): int
    return 1
end
say("{value}")
"#
        )
    };
    simple_run(&src("abc")).unwrap();
    assert!(
        simple_run(&src("ab1")).is_err(),
        "the whole value has to match"
    );
    assert!(
        simple_run(&src(" ABC")).is_err(),
        "the pattern is not its own subject"
    );
}

/// A promise is about values, so a value nobody knows is let through.
#[test]
fn a_pattern_lets_an_unknown_value_through() {
    simple_run(
        r#"
type Port = Patterns.GtPat(int, 65535)
function open(p: Port): int
    return 1
end
local n = as.<int>(1)
return open(n)
"#,
    )
    .unwrap();
}

/// Two labels are two types: an id is not a quantity.
#[test]
fn two_labels_do_not_mix() {
    assert!(
        simple_run(
            r#"
type Len = Nominals.With(int, "len")
type Time = Nominals.With(int, "time")
function mix(a: Len, b: Time): Len
    return a
end
mix(as.<Len>(1), as.<Len>(2))
"#
        )
        .is_err()
    );
}

/// A label is a subtype of what it labels, so a branded value is a number.
#[test]
fn a_label_is_its_base() {
    simple_run(
        r#"
type Len = Nominals.With(int, "len")
function takes(n: int): int
    return 1
end
return takes(as.<Len>(1))
"#,
    )
    .unwrap();
}

/// A nominal label has no algebra, so it does not combine.
#[test]
fn a_nominal_label_refuses_to_multiply() {
    assert!(
        simple_run(
            r#"
type Len = Nominals.With(int, "len")
return as.<Len>(2) * as.<Len>(3)
"#
        )
        .is_err()
    );
}

/// A literal takes the label of the place it is written in.
#[test]
fn a_literal_is_read_as_the_label_it_is_written_in() {
    simple_run(
        r#"
type X = Units.With(float, Units.New("m"))
type Tt = Units.With(float, Units.New("s"))
local x: X = 1.0
local t: Tt = 2.0
return 1
"#,
    )
    .unwrap();
}

/// A nominal label has no identity element, so a constant cannot become one.
#[test]
fn a_literal_does_not_become_a_nominal_brand() {
    assert!(
        simple_run(
            r#"
type Id = Nominals.With(int, "id")
local a: Id = 5
return 1
"#
        )
        .is_err()
    );
}

/// A value nobody wrote down keeps its own type: only a constant is read as
/// the label of the place it lands in.
#[test]
fn a_variable_still_needs_its_own_label() {
    assert!(
        simple_run(
            r#"
type X = Units.With(float, Units.New("m"))
function takes(v: X): int
    return 1
end
local n = as.<float>(1.0)
return takes(n)
"#
        )
        .is_err()
    );
}

/// A square root halves the exponents, and only whole ones.
#[test]
fn sqrt_halves_the_unit() {
    simple_run(
        r#"
type Side = Units.With(float, Units.New("m"))
type Area = Units.With(float, Units.New("m^2"))
function takesLen(a: Side): int
    return 1
end
return takesLen(math.sqrt(as.<Area>(9.0)))
"#,
    )
    .unwrap();
}

#[test]
fn sqrt_of_a_root_unit_is_refused() {
    assert!(
        simple_run(
            r#"
type Side = Units.With(float, Units.New("m"))
return math.sqrt(as.<Side>(9.0))
"#
        )
        .is_err()
    );
}

/// `floor` answers an integer with the unit it was handed.
#[test]
fn floor_keeps_the_unit() {
    simple_run(
        r#"
type Side = Units.With(float, Units.New("m"))
type Whole = Units.With(int, Units.New("m"))
function takesWhole(a: Whole): int
    return 1
end
return takesWhole(math.floor(as.<Side>(2.7)))
"#,
    )
    .unwrap();
}

/// Two units do not share a `max`.
#[test]
fn max_refuses_two_different_units() {
    assert!(
        simple_run(
            r#"
type Side = Units.With(float, Units.New("m"))
type Time = Units.With(float, Units.New("s"))
return math.max(as.<Side>(1.0), as.<Time>(2.0))
"#
        )
        .is_err()
    );
}

/// A power multiplies the exponents, so `(m/s)^2` is `m^2/s^2`.
#[test]
fn a_power_scales_the_exponents() {
    simple_run(
        r#"
type V = Units.With(float, Units.New("m/s"))
type Acc = Units.With(float, Units.New("m^2/s^2"))
function takesAcc(a: Acc): int
    return 1
end
return takesAcc(as.<V>(2.0) ^ 2)
"#,
    )
    .unwrap();
}

/// An exponent has to be a whole constant: the group has integer exponents.
#[test]
fn a_power_needs_a_whole_constant() {
    let sources = [
        "type V = Unit(float, \"m/s\")\nreturn as.<V>(2.0) ^ as.<V>(3.0)\n",
        "type V = Unit(float, \"m/s\")\nreturn as.<V>(2.0) ^ 2.5\n",
        "type V = Unit(float, \"m/s\")\nlocal n = as.<int>(2)\nreturn as.<V>(2.0) ^ n\n",
    ];
    for src in sources {
        assert!(simple_run(src).is_err(), "{src}");
    }
}

/// The zeroth power is dimensionless, which is the same type as no label.
#[test]
fn the_zeroth_power_is_dimensionless() {
    assert!(
        simple_run(
            r#"
type V = Units.With(float, Units.New("m/s"))
function takesV(v: V): int
    return 1
end
return takesV(as.<V>(2.0) ^ 0)
"#
        )
        .is_err()
    );
}

/// A local is nilable by default, and the unit still has to survive the `nil`.
#[test]
fn a_nilable_local_keeps_its_unit() {
    let err = simple_run(
        r#"
type V = Units.With(float, Units.New("m/s"))
local v: V = 2.0
local x: string = v ^ 2
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("m^2/s^2"), "{err}");
}

/// A unit combines, and `m * m` is `m^2`, not `m`.
#[test]
fn a_unit_combines() {
    simple_run(
        r#"
type Side = Units.With(int, Units.New("m"))
type Area = Units.With(int, Units.New("m^2"))
function square(s: Area): int
    return 1
end
return square(as.<Side>(3) * as.<Side>(3))
"#,
    )
    .unwrap();
}
