use bevy::prelude::*;

use crate::domain::resources::ResourceKind;

#[derive(Component, Clone, Copy, Debug)]
pub struct VisionRadius(pub f32);

#[derive(Component, Clone, Copy, Debug)]
pub struct BodyRadius(pub f32);

/// Axis-aligned rectangular footprint half-extents `(half_w, half_h)` for grid-aligned buildings.
#[derive(Component, Clone, Copy, Debug)]
pub struct BodyHalfExtents(pub Vec2);

/// Exact signed distance from `point` to an axis-aligned box centered at `center` with `half` extents.
/// Negative when inside the box, zero on the boundary, positive outside.
#[inline]
pub fn box_signed_distance(point: Vec2, center: Vec2, half: Vec2) -> f32 {
    let q = (point - center).abs() - half;
    q.max(Vec2::ZERO).length() + q.x.max(q.y).min(0.0)
}

#[derive(Component, Clone, Debug)]
pub struct OreDeposit {
    pub remaining: f32,
    pub max_ore: f32,
    pub patch_id: u32,
}

#[derive(Component, Clone, Debug)]
pub struct ScrapHeap {
    pub remaining: f32,
    pub max_scrap: f32,
    pub patch_id: u32,
}

#[derive(Component, Clone, Debug)]
pub struct ForestTile {
    pub remaining: f32,
    pub max_wood: f32,
    pub patch_id: u32,
}

/// Loose ground resource pile (jettisoned cargo or wreckage scrap pile from a destroyed drone/building).
/// Supports multiple resource types; Workers and Harvesters can gather resources from it.
#[derive(Component, Clone, Copy, Debug)]
pub struct ResourcePile {
    /// Primary display resource kind (auto-updated as resources are taken).
    pub kind: ResourceKind,
    /// Total remaining resource volume across all resource kinds in this pile.
    pub amount: f32,
    /// Per-resource amounts stored in this pile.
    pub amounts: [f32; ResourceKind::COUNT],
    /// True if spawned as wreckage when a drone or building was destroyed.
    pub is_wreckage: bool,
    /// Number of individual wreckage piles consolidated into this pile (`1` for a single wreck).
    pub merged_count: u32,
    pub cell: (i32, i32),
}

impl ResourcePile {
    pub fn from_single(kind: ResourceKind, amount: f32, cell: (i32, i32)) -> Self {
        let mut amounts = [0.0; ResourceKind::COUNT];
        let a = amount.max(0.0);
        amounts[kind.index()] = a;
        Self {
            kind,
            amount: a,
            amounts,
            is_wreckage: false,
            merged_count: 1,
            cell,
        }
    }

    pub fn from_amounts(
        amounts: [f32; ResourceKind::COUNT],
        cell: (i32, i32),
        is_wreckage: bool,
    ) -> Self {
        let mut pile = Self {
            kind: ResourceKind::Metal,
            amount: 0.0,
            amounts,
            is_wreckage,
            merged_count: 1,
            cell,
        };
        pile.recompute_summary();
        pile
    }

    #[inline]
    pub fn amount_of(&self, kind: ResourceKind) -> f32 {
        self.amounts[kind.index()]
    }

    pub fn add(&mut self, kind: ResourceKind, amt: f32) {
        if amt <= 0.0 {
            return;
        }
        self.amounts[kind.index()] += amt;
        self.recompute_summary();
    }

    /// Merges all resource amounts and consolidated count from `other` into `self`.
    pub fn merge_from(&mut self, other: &Self) {
        for &rk in &ResourceKind::ALL {
            let a = other.amounts[rk.index()];
            if a > 0.0 {
                self.amounts[rk.index()] += a;
            }
        }
        self.merged_count = self.merged_count.saturating_add(other.merged_count.max(1));
        self.recompute_summary();
    }

    pub fn take(&mut self, kind: ResourceKind, max_amt: f32) -> f32 {
        if max_amt <= 0.0 {
            return 0.0;
        }
        let slot = &mut self.amounts[kind.index()];
        let taken = max_amt.min(*slot);
        *slot = (*slot - taken).max(0.0);
        self.recompute_summary();
        taken
    }

    pub fn recompute_summary(&mut self) {
        let mut total = 0.0f32;
        let mut best_kind = self.kind;
        let mut best_amt = 0.0f32;
        for &rk in &ResourceKind::ALL {
            let a = self.amounts[rk.index()].max(0.0);
            self.amounts[rk.index()] = a;
            total += a;
            if a > best_amt {
                best_amt = a;
                best_kind = rk;
            }
        }
        self.amount = total;
        if best_amt > 0.0 {
            self.kind = best_kind;
        }
    }
}
