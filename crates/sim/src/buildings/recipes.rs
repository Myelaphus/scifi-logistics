use rand::RngExt;

use crate::core::SimRng;
use crate::types::{Inventory, ResourceKind};

/// A single input slot required by a `ProductionRecipe`.
/// Supports either a single resource or a prioritized list of substitute inputs (e.g. ScrapMetal before Ore).
#[derive(Clone, Debug)]
pub enum RecipeInput {
    Exact(ResourceKind, f32),
    /// Consumes `amount` total across `alternatives` in priority order.
    AnyOf(&'static [ResourceKind], f32),
}

impl RecipeInput {
    pub fn is_satisfied(&self, inv: &Inventory) -> bool {
        match *self {
            RecipeInput::Exact(kind, amt) => inv.amount(kind) >= amt,
            RecipeInput::AnyOf(kinds, amt) => {
                let avail: f32 = kinds.iter().map(|&k| inv.amount(k)).sum();
                avail >= amt
            }
        }
    }

    pub fn consume(&self, inv: &mut Inventory) {
        match *self {
            RecipeInput::Exact(kind, amt) => {
                inv.take(kind, amt);
            }
            RecipeInput::AnyOf(kinds, amt) => {
                let mut rem = amt;
                for &k in kinds {
                    if rem <= 0.001 {
                        break;
                    }
                    let taken = inv.take(k, rem);
                    rem = (rem - taken).max(0.0);
                }
            }
        }
    }
}

/// A single output entry produced by a `ProductionRecipe`.
#[derive(Clone, Copy, Debug)]
pub struct RecipeOutput {
    pub kind: ResourceKind,
    /// Quantity produced per roll (or total batch quantity when `rolls == 1`).
    pub amount: f32,
    /// Number of independent rolls per batch (e.g. per-unit Scrap recycling).
    pub rolls: u32,
    /// Probability in `0.0..=1.0` per roll (`>= 1.0` is deterministic).
    pub chance: f32,
}

impl RecipeOutput {
    pub const fn fixed(kind: ResourceKind, amount: f32) -> Self {
        Self {
            kind,
            amount,
            rolls: 1,
            chance: 1.0,
        }
    }

    pub const fn per_unit_chance(kind: ResourceKind, rolls: u32, chance: f32) -> Self {
        Self {
            kind,
            amount: 1.0,
            rolls,
            chance,
        }
    }

    pub fn max_output_amount(&self) -> f32 {
        if self.chance > 0.0 {
            self.amount * self.rolls as f32
        } else {
            0.0
        }
    }
}

/// Data-driven production recipe shared across Smelters, Recycling Plants, Factories,
/// and future multi-step chemical/refinery buildings.
#[derive(Clone, Debug)]
pub struct ProductionRecipe<'a> {
    pub inputs: &'a [RecipeInput],
    pub outputs: &'a [RecipeOutput],
    pub duration: f32,
}

impl<'a> ProductionRecipe<'a> {
    pub fn can_run(&self, inv: &Inventory) -> bool {
        if !self.inputs.iter().all(|i| i.is_satisfied(inv)) {
            return false;
        }
        // Check worst-case output space across all non-zero-chance outputs
        let mut required_output_space = 0.0_f32;
        for out in self.outputs {
            let max_amt = out.max_output_amount();
            if max_amt > 0.0 {
                if inv.free_space_for(out.kind) < max_amt {
                    return false;
                }
                required_output_space += max_amt;
            }
        }
        if let Some(first_out) = self.outputs.iter().find(|o| o.max_output_amount() > 0.0)
            && inv.free_space_for(first_out.kind) < required_output_space
        {
            return false;
        }
        true
    }

    /// Advances recipe `progress` by `dt * speed_mult`, executing as many batches as complete.
    pub fn tick(
        &self,
        progress: &mut f32,
        inv: &mut Inventory,
        dt: f32,
        speed_mult: f32,
        sim_rng: &mut SimRng,
    ) -> u32 {
        if speed_mult <= 0.0 || !self.can_run(inv) {
            return 0;
        }
        let dur = self.duration.max(0.05);
        *progress += dt * speed_mult;
        let mut completed = 0u32;
        while *progress >= dur {
            if !self.can_run(inv) {
                *progress = 0.0;
                break;
            }
            *progress -= dur;
            for input in self.inputs {
                input.consume(inv);
            }
            for out in self.outputs {
                if out.chance <= 0.0 || out.amount <= 0.0 || out.rolls == 0 {
                    continue;
                }
                if out.chance >= 1.0 {
                    inv.add_unfiltered(out.kind, out.amount * out.rolls as f32);
                } else {
                    for _ in 0..out.rolls {
                        if sim_rng.rng.random::<f32>() < out.chance {
                            inv.add_unfiltered(out.kind, out.amount);
                        }
                    }
                }
            }
            completed += 1;
        }
        if completed > 0 && !self.can_run(inv) {
            *progress = 0.0;
        }
        completed
    }
}
