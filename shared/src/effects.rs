use std::fmt::Display;

use duka_macros::bitflags;
use serde::{Deserialize, Serialize};

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
    pub enum Effect: u8 {
        Mutable,
        External,
        Throw,
        Diverge,
        Nondet,
        Control,
    }
}

pub const EFFECT_ATOMS: &[Effect] = Effect::ALL_VARIANTS;

bitflags! {
    /// A refinement of an effect atom: a concrete sub-category or a boolean flag.
    /// The six atoms stay fixed; parameters only subdivide them. Stored as a bit
    /// set so `EffectSet` keeps `Copy` and `Hash`; the enum and methods are the
    /// typed surface, so callers never touch the raw bits.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
    pub enum EffectParam: u32 {
        Io,
        Net,
        Process,
        Clock,
        #[name("env")]
        Environment,
        Bounded,
    }
}

pub const EFFECT_PARAMS: &[EffectParam] = EffectParam::ALL_VARIANTS;

impl EffectParam {
    /// The atom this parameter refines, used to render it under that atom.
    pub const fn owner(self) -> Effect {
        match self {
            EffectParam::Io
            | EffectParam::Net
            | EffectParam::Process
            | EffectParam::Clock
            | EffectParam::Environment => Effect::External,
            EffectParam::Bounded => Effect::Nondet,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct EffectSet {
    pub yes: EffectFlags,
    pub no: EffectFlags,
    pub params: EffectParamFlags,
}

impl EffectSet {
    #[inline(always)]
    pub const fn pure() -> Self {
        Self {
            yes: EffectFlags::empty(),
            no: EffectFlags::all(),
            params: EffectParamFlags::empty(),
        }
    }
    #[inline]
    pub const fn is_pure(&self) -> bool {
        self.no.bits() == Effect::ALL
    }
    #[inline]
    pub const fn yes_has(&self, e: Effect) -> bool {
        self.yes.contains(e)
    }
    #[inline]
    pub const fn no_has(&self, e: Effect) -> bool {
        self.no.contains(e)
    }
    #[inline]
    pub const fn knows(&self, e: Effect) -> bool {
        self.yes.contains(e) || self.no.contains(e)
    }

    /// The effects a policy leaves no room for: everything it did not enable,
    /// plus everything it denied outright. An effect that is both enabled and
    /// denied is denied.
    ///
    /// A project config uses this to say what the whole file may do: `yes` is
    /// what is enabled, and an effect it never mentions was not enabled.
    #[inline]
    pub const fn denied_mask(&self) -> EffectFlags {
        EffectFlags::from_bits((Effect::ALL & !self.yes.bits()) | self.no.bits())
    }

    pub fn with(&mut self, e: Effect) -> Result<(), Effect> {
        if self.no.contains(e) {
            return Err(e);
        }
        self.yes.insert(e);
        Ok(())
    }

    pub fn deny(&mut self, e: Effect) -> Result<(), Effect> {
        if self.yes.contains(e) {
            return Err(e);
        }
        self.no.insert(e);
        Ok(())
    }

    /// Attach a parameter to its owning atom. The atom is added to `yes` too,
    /// so a parameter cannot describe an effect the set does not carry.
    pub fn with_param(&mut self, param: EffectParam) {
        self.params.insert(param);
        let _ = self.with(param.owner());
    }

    pub fn has_param(&self, param: EffectParam) -> bool {
        self.params.contains(param)
    }

    /// The parameters refining a given atom, in declaration order.
    pub fn params_for(&self, atom: Effect) -> impl Iterator<Item = EffectParam> + '_ {
        EFFECT_PARAMS
            .iter()
            .copied()
            .filter(move |p| p.owner() == atom && self.params.contains(*p))
    }

    pub fn merge(&mut self, other: &Self) {
        self.yes = EffectFlags::from_bits(self.yes.bits() | other.yes.bits());
        self.no = EffectFlags::from_bits(self.no.bits() | other.no.bits());
        self.no = EffectFlags::from_bits(self.no.bits() & !self.yes.bits());
        self.params = EffectParamFlags::from_bits(self.params.bits() | other.params.bits());
    }

    pub fn accepts(&self, other: &Self) -> bool {
        let other_yes = other.yes.bits();
        let self_yes = self.yes.bits();
        let other_no = other.no.bits();
        other_yes & !self_yes == 0 && self.no.bits() & (Effect::ALL & !(other_yes | other_no)) == 0
    }
}

impl Display for EffectSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.yes.is_empty() && self.no.is_empty() {
            return Ok(());
        }
        if self.is_pure() {
            return write!(f, "@effects(pure)");
        }
        let held = EFFECT_ATOMS
            .iter()
            .filter(|e| self.yes_has(**e))
            .map(|e| {
                let params: Vec<&str> = self.params_for(*e).map(EffectParam::name).collect();
                if params.is_empty() {
                    e.name().to_owned()
                } else {
                    format!("{}({})", e.name(), params.join(", "))
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let denied = EFFECT_ATOMS
            .iter()
            .filter(|e| self.no_has(**e))
            .map(|e| e.name())
            .collect::<Vec<_>>()
            .join(", ");
        let body = if held.is_empty() {
            format!("deny({denied})")
        } else if denied.is_empty() {
            held
        } else {
            format!("{held}, deny({denied})")
        };
        write!(f, "@effects({body})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discriminants_are_generated_and_all_is_every_bit() {
        assert_eq!(Effect::Mutable.bit(), 1);
        assert_eq!(Effect::External.bit(), 1 << 1);
        assert_eq!(Effect::Control.bit(), 1 << 5);
        assert_eq!(Effect::ALL, 0b111111);
        assert_eq!(EffectParam::Bounded.bit(), 1 << 5);
        assert_eq!(EffectParam::ALL_VARIANTS.len(), 6);
    }

    #[test]
    fn names_round_trip_and_name_override_works() {
        for e in Effect::ALL_VARIANTS.iter().copied() {
            assert_eq!(Effect::parse(e.name()), Some(e));
        }
        assert_eq!(EffectParam::Environment.name(), "env");
        assert_eq!(EffectParam::parse("env"), Some(EffectParam::Environment));
    }

    #[test]
    fn a_flag_can_be_assigned_to_its_set_and_mutated() {
        let mut flags = EffectFlags::from(Effect::Mutable);
        assert!(flags.contains(Effect::Mutable));
        assert!(!flags.contains(Effect::Throw));
        flags.insert(Effect::Throw);
        assert!(flags.contains(Effect::Throw));
        assert!(flags.intersects(EffectFlags::from(Effect::Mutable)));
        flags.remove(Effect::Mutable);
        assert!(!flags.contains(Effect::Mutable));
        assert_eq!(flags.bits(), Effect::Throw.bit());
    }
}
