use duka_macros::duka_builtin_type_def;
use duka_shared::{
    dtype::{Type, TypeKind},
    effects::{EFFECT_ATOMS, Effect, EffectSet},
    value::ConstValue,
};

use crate::analyzer::{
    TypeValue,
    builtin::arg::{TypeResult, plain, string_arg},
    typevalue::TypeValueExt,
};

fn effect_atom(name: &str) -> Result<Effect, String> {
    Effect::parse(name).ok_or_else(|| format!("`{name}` is not an effect name"))
}

fn effects_table(effects: Option<&EffectSet>) -> Type {
    let mut fields: Vec<(ConstValue, Box<Type>)> = vec![];
    if let Some(es) = effects {
        for atom in EFFECT_ATOMS {
            if es.yes_has(*atom) {
                fields.push((
                    ConstValue::String(atom.name().as_bytes().into()),
                    Box::new(Type::Literal(ConstValue::Bool(true))),
                ));
            } else if es.no_has(*atom) {
                fields.push((
                    ConstValue::String(atom.name().as_bytes().into()),
                    Box::new(Type::Literal(ConstValue::Bool(false))),
                ));
            }
        }
    }
    Type::TypeTable(fields, None)
}

fn effects_of(v: &TypeValue) -> Result<Option<EffectSet>, String> {
    let mut set = EffectSet::default();
    let ty = v.to_type();
    let fields = match &ty.kind {
        TypeKind::Nil => return Ok(None),
        TypeKind::Record(fields, _) => fields,
        other => return Err(format!("expected an effects table, got {other}")),
    };
    for (key, value) in fields.iter() {
        let ConstValue::String(name) = key else {
            return Err("an effects table is keyed by effect names".to_owned());
        };
        let text = String::from_utf8_lossy(name);
        let Some(atom) = Effect::parse(&text) else {
            return Err(format!("`{text}` is not an effect name"));
        };
        let TypeKind::Literal(ConstValue::Bool(on)) = &(**value).kind else {
            return Err(format!("the effect `{text}` wants a bool, got {}", **value));
        };
        if *on {
            let _ = set.with(atom);
        } else {
            let _ = set.deny(atom);
        }
    }
    Ok((set != EffectSet::default()).then_some(set))
}

fn effects_meet(actual: Option<&EffectSet>, want: Option<&EffectSet>) -> bool {
    let (Some(actual), Some(want)) = (actual, want) else {
        return want.is_none();
    };
    EFFECT_ATOMS
        .iter()
        .all(|atom| match (want.yes_has(*atom), want.no_has(*atom)) {
            (true, _) => actual.yes_has(*atom),
            (_, true) => actual.no_has(*atom),
            _ => true,
        })
}

duka_builtin_type_def! {
    type mod Effects
    name "Effects"
    doc "Effects module"

    fn {
        #[duka_builtin(doc = "The effects a function type carries, as a table of `true` for held and `false` for denied", flags(@feature(effects)), params(F: function))]
        fn Get(v: Box<[TypeValue]>) -> TypeResult {
            let v = v.into_iter().next().expect("Checked");
            plain(tv!(
                match &(v.to_type()).kind {
                    TypeKind::Function(Some(f)) => effects_table(f.effects.as_ref()),
                    _ => Type::Nil
                }
            ))
        },

        #[duka_builtin(doc = "Fold an effects table into a function type's own effects", flags(@feature(effects)), params(F: function, policy: type))]
        fn Merge(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let f = v.next().expect("Checked");
            let es = effects_of(&v.next().expect("Checked"))?;
            let mut ty = f.to_type();
            if let TypeKind::Function(Some(ft)) = &mut ty.kind {
                let mut written = ft.effects.unwrap_or_default();
                written.merge(&es.unwrap_or_default());
                ft.effects = (written != EffectSet::default()).then_some(written);
                plain(tv!(ty))
            } else {
                plain(tv!(Type::Nil))
            }
        },

        #[duka_builtin(doc = "Give a function type exactly the effects a table describes, nil or an empty table takes them off", flags(@feature(effects)), params(F: function, policy: type))]
        fn Set(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let f = v.next().expect("Checked");
            let es = effects_of(&v.next().expect("Checked"))?;
            let mut ty = f.to_type();
            if let TypeKind::Function(Some(ft)) = &mut ty.kind {
                ft.effects = es;
                plain(tv!(ty))
            } else {
                plain(tv!(Type::Nil))
            }
        },

        #[duka_builtin(doc = "Whether a function type has the effects a policy asks for: `true` one it must hold, `false` one it must not hold, one left out is not looked at", flags(@feature(effects)), params(F: function, policy: type))]
        fn Has(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let f = v.next().expect("Checked");
            let policy = effects_of(&v.next().expect("Checked"))?;
            plain(tv!(
                match &(f.to_type()).kind {
                    TypeKind::Function(Some(f)) => Type::Literal(ConstValue::Bool(effects_meet(
                        f.effects.as_ref(),
                        policy.as_ref()
                    ))),
                    _ => Type::Nil
                }
            ))
        },

        #[duka_builtin(doc = "Give a function type one effect, taking it off the ones it denies", flags(@feature(effects)), params(F: function, effect: string))]
        fn With(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let f = v.next().expect("Checked");
            let atom = effect_atom(&string_arg(&v.next().expect("Checked"))?)?;
            let mut ty = f.to_type();
            if let TypeKind::Function(Some(ft)) = &mut ty.kind {
                let mut es = ft.effects.unwrap_or_default();
                es.yes.insert(atom);
                es.no.remove(atom);
                ft.effects = Some(es);
                plain(tv!(ty))
            } else {
                plain(tv!(Type::Nil))
            }
        },

        #[duka_builtin(doc = "Deny a function type one effect, taking it off the ones it holds", flags(@feature(effects)), params(F: function, effect: string))]
        fn Without(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let f = v.next().expect("Checked");
            let atom = effect_atom(&string_arg(&v.next().expect("Checked"))?)?;
            let mut ty = f.to_type();
            if let TypeKind::Function(Some(ft)) = &mut ty.kind {
                let mut es = ft.effects.unwrap_or_default();
                es.yes.remove(atom);
                es.no.insert(atom);
                ft.effects = Some(es);
                plain(tv!(ty))
            } else {
                plain(tv!(Type::Nil))
            }
        },
    }
}
