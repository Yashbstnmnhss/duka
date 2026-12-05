use duka_macros::duka_builtin_type_def;
use duka_shared::{
    dtype::{DukaType, Label, Type, TypeKind, TypeMark, TypeWithLabel, Unit},
    types::BinOp,
    value::ConstValue,
};

use crate::analyzer::{
    TypeValue,
    builtin::arg::{TypeResult, plain, string_arg, units_of},
    tyval::{TypeValueExt, new_unit_ud, unit_value, userdata_binary},
};

fn collect_label(t: &Type, found: &mut Option<Unit>) -> Result<(), String> {
    // Only a unit label says anything about quantity. Nominal labels may be
    // several and must not be mistaken for units here.
    if let Some(unit) = t.unit_mark() {
        match found {
            Some(seen) if *seen != unit => {
                return Err(format!("`{seen}` and `{unit}` are different units"));
            }
            _ => *found = Some(unit),
        }
        let mut base = t.clone();
        base.modifiers.remove_unit();
        return collect_label(&base, found);
    }
    match &(t).kind {
        TypeKind::Tuple(items, _) => {
            for item in items {
                collect_label(item, found)?;
            }
            Ok(())
        }
        TypeKind::Array(Some(inner)) => collect_label(inner, found),
        TypeKind::Table(_, Some(value), _) => collect_label(value, found),
        _ => Ok(()),
    }
}

fn collect_numbers(t: &Type, wide: &mut Option<Type>) -> Option<()> {
    match &(t.structural_base()).kind {
        TypeKind::Tuple(items, _) => {
            for item in items {
                collect_numbers(&item, wide)?;
            }
            Some(())
        }
        TypeKind::Array(Some(inner)) => collect_numbers(inner.as_ref(), wide),
        TypeKind::Table(_, Some(value), _) => collect_numbers(value.as_ref(), wide),
        TypeKind::Int | TypeKind::Literal(ConstValue::Int(_)) => {
            if !matches!(wide.as_ref(), Some(t) if t.kind == TypeKind::Float) {
                *wide = Some(Type::Int);
            }
            Some(())
        }
        TypeKind::Float | TypeKind::Literal(ConstValue::Float(_)) => {
            *wide = Some(Type::Float);
            Some(())
        }
        _ => None,
    }
}

/// The unit a single type carries, if it carries one.
#[inline]
fn label_of(t: &Type) -> Option<Unit> {
    t.unit_mark()
}

fn widen_of(pack: &Type) -> Option<Type> {
    let mut wide = None;
    collect_numbers(pack, &mut wide)?;
    Some(wide.unwrap_or(Type::Any))
}

fn with_label(base: Type, unit: Option<Unit>) -> Type {
    match unit {
        Some(unit) => Type::WithLabel(TypeWithLabel {
            base: Some(base),
            label: Label::Unit(unit),
        }),
        None => base,
    }
}

fn same_unit(v: Box<[TypeValue]>) -> TypeResult {
    let pack = v.into_iter().next().expect("Checked").to_type();
    let mut label = None;
    collect_label(&pack, &mut label)?;
    let answer = match widen_of(&pack) {
        Some(base) => with_label(base, label),
        None => union_of(&pack),
    };
    // one collection answers `T?`: it may hold nothing to pick from
    let empty_maybe = matches!( &(pack).kind,
        TypeKind::Tuple(items, _) if items.len() == 1
            && matches!( &(items[0].structural_base()).kind,
                TypeKind::Array(_) | TypeKind::Table(..) | TypeKind::Tuple(..)
            )
    );
    plain(tv!(if empty_maybe {
        answer | Type::Nil
    } else {
        answer
    }))
}

fn union_of(pack: &Type) -> Type {
    fn walk(t: &Type, out: &mut Vec<Type>) {
        match &(t).kind {
            TypeKind::Tuple(items, _) => {
                for item in items {
                    walk(item, out);
                }
            }
            other => out.push(DukaType::new(other.clone())),
        }
    }
    let mut flat = Vec::new();
    walk(pack, &mut flat);
    if flat.is_empty() {
        Type::Any
    } else {
        Type::from_union_kept(flat)
    }
}

fn unit_of(v: Box<[TypeValue]>) -> TypeResult {
    let mut v = v.into_iter();
    let source = v.next().expect("Checked");
    let base = v.next().expect("Checked").to_type();
    let mut label = None;
    collect_label(&source.to_type(), &mut label)?;
    if label.is_none() {
        // A standalone unit userdata carries the unit in its payload; its
        // materialized type is only the exponent table.
        label = units_of(&source).ok().filter(|unit| !unit.is_empty());
    }
    plain(tv!(with_label(base, label)))
}

fn sqrt_of(v: Box<[TypeValue]>) -> TypeResult {
    let source_value = v.into_iter().next().expect("Checked");
    let source = source_value.to_type();
    let unit =
        label_of(&source).or_else(|| units_of(&source_value).ok().filter(|unit| !unit.is_empty()));
    match unit {
        None => plain(tv!(Type::Float)),
        Some(units) => {
            for (name, exp) in units.0.iter() {
                if exp % 2 != 0 {
                    return Err(format!(
                        "the square root of `{units}` has no whole exponent for `{name}`"
                    ));
                }
            }
            let halved: Vec<(Box<str>, i32)> = units
                .0
                .iter()
                .map(|(name, exp)| (name.clone(), exp / 2))
                .collect();
            let mut base = TypeValue::Float;
            base.modifiers.push_mark(TypeMark::Label(Label::Unit(Unit(
                halved.into_boxed_slice(),
            ))));
            plain(base)
        }
    }
}

fn unit_table(units: &Unit, mt: Option<Box<TypeValue>>) -> TypeValue {
    DukaType::TypeTable(
        units
            .0
            .iter()
            .map(|(name, exp)| {
                (
                    ConstValue::String(name.as_bytes().to_vec().into_boxed_slice()),
                    Box::new(tv!(Type::Literal(ConstValue::Int(*exp as i64)))),
                )
            })
            .collect(),
        mt,
    )
}

fn unit_algebra(
    left: &TypeValue,
    right: &TypeValue,
    op: BinOp,
    combine: fn(&Unit, &Unit) -> Unit,
    not_closed: bool, // division is not closed
) -> TypeResult {
    // A standalone unit userdata has its own algebra, the same one the
    // evaluator uses for `*` and `/` written between unit values.
    if let Some(value) = userdata_binary(left, op, right) {
        return plain(value);
    }

    // Numeric values carrying a label keep being numbers; their units combine
    // the way the evaluator combines them for `*` and `/`.
    let left_ty = left.to_type();
    let right_ty = right.to_type();
    let left_numeric = matches!(
        left_ty.structural_base().kind,
        TypeKind::Int | TypeKind::Float
    );
    let right_numeric = matches!(
        right_ty.structural_base().kind,
        TypeKind::Int | TypeKind::Float
    );
    if left_numeric && right_numeric {
        let unit = match (left_ty.unit_mark(), right_ty.unit_mark()) {
            (None, None) => None,
            (Some(unit), None) => Some(unit),
            (None, Some(unit)) => Some(if not_closed { unit.pow(-1) } else { unit }),
            (Some(a), Some(b)) => Some(if not_closed { a.div(&b) } else { a.mul(&b) }),
        };
        let float = not_closed
            || matches!(left_ty.structural_base().kind, TypeKind::Float)
            || matches!(right_ty.structural_base().kind, TypeKind::Float);
        let mut value = if float {
            TypeValue::Float
        } else {
            TypeValue::Int
        };
        if let Some(unit) = unit
            && !unit.is_empty()
        {
            value
                .modifiers
                .push_mark(TypeMark::Label(Label::Unit(unit)));
        }
        return plain(value);
    }

    // Otherwise read the unit off whatever the operands are: a unit table, or
    // a mixed pair of a table and a number.
    let a = units_of(left)?;
    let b = units_of(right)?;
    let carried = match &(left.to_type()).kind {
        TypeKind::Record(_, Some(mt)) => Some(Box::new(tv!((**mt).clone()))),
        _ => match &(right.to_type()).kind {
            TypeKind::Record(_, Some(mt)) => Some(Box::new(tv!((**mt).clone()))),
            _ => None,
        },
    };
    plain(unit_table(&combine(&a, &b), carried))
}

duka_builtin_type_def! {
    type mod Units
    name "Units"
    doc "Units module"

    fn {
        #[duka_builtin(doc = "Parse unit text into its normalized exponent table", count = 1)]
        fn New(v: Box<[TypeValue]>) -> TypeResult {
            let text = string_arg(&v[0])?;
            let units = Unit::parse(&text)?;
            plain(unit_value(units))
        },

        #[duka_builtin(doc = "Give a number the unit a unit name stands for", count = 2)]
        fn With(v: Box<[TypeValue]>) -> TypeResult {
            let base = v[0].to_type();
            if !matches!(base.structural_base().kind, TypeKind::Int | TypeKind::Float) {
                return Err(format!("Units.With needs a number, got {base}"));
            }
            let units = units_of(&v[1])?;
            if units.is_empty() {
                return plain(tv!(base));
            }
            let mut modified = DukaType::from_type(&base);
            modified.modifiers.push_mark(TypeMark::Label(Label::Unit(units)));
            plain(tv!(Type::Modified(modified)))
        },

        #[duka_builtin(doc = "The unit A·B", count = 2)]
        fn Mul(v: Box<[TypeValue]>) -> TypeResult {
            unit_algebra(&v[0], &v[1], BinOp::Multiply, Unit::mul, false)
        },

        #[duka_builtin(doc = "The unit A/B", count = 2)]
        fn Div(v: Box<[TypeValue]>) -> TypeResult {
            unit_algebra(&v[0], &v[1], BinOp::Divide, Unit::div, true)
        },

        #[duka_builtin(doc = "The unit A^n, n a whole constant", count = 2)]
        fn Pow(v: Box<[TypeValue]>) -> TypeResult {
            // A standalone unit value has its own `^` algebra; keep the result
            // in the same shape.
            if let Some(value) = userdata_binary(&v[0], BinOp::Pow, &v[1]) {
                return plain(value);
            }
            let units = units_of(&v[0])?;
            let power = v[1].to_type();
            let n = match &power.kind {
                TypeKind::Literal(ConstValue::Int(n)) => *n,
                other => return Err(format!("a unit power needs a whole constant, got {other}")),
            };
            let Ok(n) = i32::try_from(n) else {
                return Err("a unit exponent is out of range".to_owned());
            };
            let carried = match &(v[0].to_type()).kind {
                TypeKind::Record(_, mt) => mt.as_deref().map(|m| Box::new(tv!(m.clone()))),
                _ => None,
            };
            plain(unit_table(&units.pow(n), carried))
        },

        #[duka_builtin(doc = "The one unit a pack of numbers shares, on their widened type", count = 1)]
        fn Keep(v: Box<[TypeValue]>) -> TypeResult { same_unit(v) },

        #[duka_builtin(doc = "The unit T carries, worn by B", count = 2)]
        fn Of(v: Box<[TypeValue]>) -> TypeResult { unit_of(v) },

        #[duka_builtin(doc = "The square root of T, halving its exponents", count = 1)]
        fn Sqrt(v: Box<[TypeValue]>) -> TypeResult { sqrt_of(v) },

    }

    init {
        Meter: new_unit_ud("m").expect("Ensured").into(),
        Kilogram: new_unit_ud("kg").expect("Ensured").into(),
        Second: new_unit_ud("s").expect("Checked").into(),
        Ampere: new_unit_ud("A").expect("Checked").into(),
        Kelvin: new_unit_ud("K").expect("Checked").into(),
        Candela: new_unit_ud("cd").expect("Checked").into(),
        Mole: new_unit_ud("mol").expect("Checked").into(),
    }
}
