use duka_macros::duka_builtin_type_def;
use duka_shared::{
    constants::ctype,
    dtype::{Brand, DukaType, Label, Type, TypeKind, TypeMark, Units},
    value::ConstValue,
};

use crate::analyzer::{
    TypeValue,
    builtin::arg::{TypeResult, plain, string_arg, units_of},
    tyval::{TypeLeaf, TypeValueExt, brand_value, unit_value},
};

fn collect_label(t: &Type, found: &mut Option<Label>) -> Result<(), String> {
    if let Some(label) = t.brand_mark() {
        match found {
            Some(seen) if *seen != label => {
                return Err(format!("`{seen}` and `{label}` are different units"));
            }
            _ => *found = Some(label),
        }
        let mut base = t.clone();
        base.modifiers
            .marks
            .retain(|mark| !matches!(mark, TypeMark::Brand(_)));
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

/// The label a single type carries, if it carries one.
#[inline]
fn label_of(t: &Type) -> Option<Label> {
    t.brand_mark()
}

fn widen_of(pack: &Type) -> Option<Type> {
    let mut wide = None;
    collect_numbers(pack, &mut wide)?;
    Some(wide.unwrap_or(Type::Any))
}

fn with_label(base: Type, label: Option<Label>) -> Type {
    match label {
        Some(label) => Type::Brand(Box::new(Brand { base, label })),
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
    let source = v.next().expect("Checked").to_type();
    let base = v.next().expect("Checked").to_type();
    let mut label = None;
    collect_label(&source, &mut label)?;
    plain(tv!(with_label(base, label)))
}

fn sqrt_of(v: Box<[TypeValue]>) -> TypeResult {
    let source = v.into_iter().next().expect("Checked").to_type();
    match label_of(&source) {
        None => plain(tv!(Type::Float)),
        Some(Label::Nominal(name)) => Err(format!(
            "the square root of `{name}` has no meaning: a name is not a quantity"
        )),
        Some(Label::Unit(units)) => {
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
            plain(brand_value(Brand {
                base: Type::Float,
                label: Label::Unit(Units(halved.into_boxed_slice())),
            }))
        }
    }
}

fn unit_table(units: &Units, mt: Option<Box<TypeValue>>) -> TypeValue {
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

fn unit_brand(value: &TypeValue) -> Option<Brand> {
    let ty = value.to_type();
    if let Some(label) = ty.brand_mark() {
        let mut base = ty.clone();
        base.modifiers
            .marks
            .retain(|mark| !matches!(mark, TypeMark::Brand(_)));
        return Some(Brand { base, label });
    }
    match &(value.untag()).kind {
        TypeKind::Ext(TypeLeaf::UserData(d)) if &*d.name == ctype::UNIT_UD => {
            d.payload.as_any().downcast_ref::<Brand>().cloned()
        }
        _ => None,
    }
}

fn unit_algebra(
    left: &TypeValue,
    right: &TypeValue,
    op: fn(&Units, &Units) -> Units,
    not_closed: bool, // division is not closed
) -> TypeResult {
    if let Some(Brand {
        base,
        label: Label::Unit(unit),
    }) = unit_brand(left)
        && let Some(Brand {
            base: base2,
            label: Label::Unit(unit2),
        }) = unit_brand(right)
        && base.is_numeric()
        && base2.is_numeric()
    {
        let float = not_closed
            || matches!(&(base).kind, TypeKind::Float)
            || matches!(&(base2).kind, TypeKind::Float);
        let unit = op(&unit, &unit2);
        return plain(brand_value(Brand {
            base: if float {
                DukaType::Float
            } else {
                DukaType::Int
            },
            label: Label::Unit(unit),
        }));
    }

    let a = units_of(left)?;
    let b = units_of(right)?;
    let carried = match &(left.to_type()).kind {
        TypeKind::Record(_, Some(mt)) => Some(Box::new(tv!((**mt).clone()))),
        _ => match &(right.to_type()).kind {
            TypeKind::Record(_, Some(mt)) => Some(Box::new(tv!((**mt).clone()))),
            _ => None,
        },
    };
    plain(unit_table(&op(&a, &b), carried))
}

duka_builtin_type_def! {
    type mod Units
    name "Units"
    doc "Units module"

    fn {
        #[duka_builtin(doc = "Parse unit text into its normalized exponent table", count = 1)]
        fn New(v: Box<[TypeValue]>) -> TypeResult {
            let text = string_arg(&v[0])?;
            let units = Units::parse(&text)?;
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
            modified.modifiers.push_mark(TypeMark::Brand(Label::Unit(units)));
            plain(tv!(Type::Modified(Box::new(modified))))
        },

        #[duka_builtin(doc = "The unit A·B", count = 2)]
        fn Mul(v: Box<[TypeValue]>) -> TypeResult {
            unit_algebra(&v[0], &v[1], Units::mul, false)
        },

        #[duka_builtin(doc = "The unit A/B", count = 2)]
        fn Div(v: Box<[TypeValue]>) -> TypeResult {
            unit_algebra(&v[0], &v[1], Units::div, true)
        },

        #[duka_builtin(doc = "The unit A^n, n a whole constant", count = 2)]
        fn Pow(v: Box<[TypeValue]>) -> TypeResult {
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
        fn Same(v: Box<[TypeValue]>) -> TypeResult { same_unit(v) },

        #[duka_builtin(doc = "The unit T carries, worn by B", count = 2)]
        fn Of(v: Box<[TypeValue]>) -> TypeResult { unit_of(v) },

        #[duka_builtin(doc = "The square root of T, halving its exponents", count = 1)]
        fn Sqrt(v: Box<[TypeValue]>) -> TypeResult { sqrt_of(v) },

    }
}
