use bevy::prelude::*;

use crate::config::HealthConfig;

/// Clamps negative values, `-0.0`, and NaN/inf to positive `0.0`.
#[inline]
pub fn sanitize_non_neg(v: f32) -> f32 {
    if !v.is_finite() || v <= 0.0 { 0.0 } else { v }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DamageTier {
    Nominal,
    Minor,
    Moderate,
    Heavy,
    Catastrophic,
}

impl DamageTier {
    pub fn label(self) -> &'static str {
        match self {
            DamageTier::Nominal => "Nominal",
            DamageTier::Minor => "Minor Dmg",
            DamageTier::Moderate => "Moderate Dmg",
            DamageTier::Heavy => "DISABLED",
            DamageTier::Catastrophic => "Destroyed",
        }
    }
}

#[derive(Component, Clone, Debug)]
pub struct Health {
    pub current: f32,
    pub max: f32,
}

impl Health {
    pub fn new(max: f32) -> Self {
        Self { current: max, max }
    }

    pub fn fraction(&self) -> f32 {
        if self.max <= 0.0 {
            0.0
        } else {
            (self.current / self.max).clamp(0.0, 1.0)
        }
    }

    pub fn tier(&self, cfg: &HealthConfig) -> DamageTier {
        let f = self.fraction();
        if self.current <= 0.0 {
            DamageTier::Catastrophic
        } else if f <= cfg.heavy_threshold {
            DamageTier::Heavy
        } else if f <= cfg.moderate_threshold {
            DamageTier::Moderate
        } else if f <= cfg.minor_threshold {
            DamageTier::Minor
        } else {
            DamageTier::Nominal
        }
    }

    pub fn combat_multiplier(&self, cfg: &HealthConfig) -> f32 {
        match self.tier(cfg) {
            DamageTier::Nominal => 1.0,
            DamageTier::Minor => cfg.minor_combat_mult,
            DamageTier::Moderate => cfg.moderate_combat_mult,
            DamageTier::Heavy | DamageTier::Catastrophic => 0.0,
        }
    }

    pub fn mobility_multiplier(&self, cfg: &HealthConfig) -> f32 {
        match self.tier(cfg) {
            DamageTier::Nominal => 1.0,
            DamageTier::Minor => cfg.minor_mobility_mult,
            DamageTier::Moderate => cfg.moderate_mobility_mult,
            DamageTier::Heavy | DamageTier::Catastrophic => 0.0,
        }
    }

    pub fn is_disabled(&self, cfg: &HealthConfig) -> bool {
        self.tier(cfg) == DamageTier::Heavy
    }

    pub fn is_destroyed(&self) -> bool {
        self.current <= 0.0
    }
}

#[derive(Component, Clone, Debug)]
pub struct Power {
    pub current: f32,
    pub max: f32,
}

impl Power {
    pub fn new(max: f32) -> Self {
        Self { current: max, max }
    }

    pub fn fraction(&self) -> f32 {
        if self.max <= 0.0 {
            0.0
        } else {
            (self.current / self.max).clamp(0.0, 1.0)
        }
    }

    pub fn is_offline(&self) -> bool {
        self.current <= 0.01
    }
}

/// Diesel fuel reservoir for non-light combat drones (`HeavyCombat`, `Artillery`) and
/// support units (`Repair`, `Supply`, `Hauler`, `Tanker`).
#[derive(Component, Clone, Debug)]
pub struct Fuel {
    pub current: f32,
    pub max: f32,
}

impl Fuel {
    pub fn new(max: f32) -> Self {
        Self { current: max, max }
    }

    pub fn fraction(&self) -> f32 {
        if self.max <= 0.0 {
            0.0
        } else {
            (self.current / self.max).clamp(0.0, 1.0)
        }
    }

    pub fn is_offline(&self) -> bool {
        self.current <= 0.01
    }
}

/// Read `(current, max)` from whichever energy component (`Power` or `Fuel`) an entity carries.
#[inline]
pub fn drone_energy(power: Option<&Power>, fuel: Option<&Fuel>) -> (f32, f32) {
    if let Some(p) = power {
        (p.current, p.max)
    } else if let Some(f) = fuel {
        (f.current, f.max)
    } else {
        (0.0, 0.0)
    }
}

/// Read normalized `0.0..=1.0` level from whichever energy component (`Power` or `Fuel`) an entity carries.
#[inline]
pub fn drone_energy_fraction(power: Option<&Power>, fuel: Option<&Fuel>) -> f32 {
    if let Some(p) = power {
        p.fraction()
    } else if let Some(f) = fuel {
        f.fraction()
    } else {
        0.0
    }
}

/// Returns `true` if the entity carries a `Power` or `Fuel` component that is depleted.
#[inline]
pub fn drone_is_offline(power: Option<&Power>, fuel: Option<&Fuel>) -> bool {
    if let Some(p) = power {
        p.is_offline()
    } else if let Some(f) = fuel {
        f.is_offline()
    } else {
        false
    }
}
