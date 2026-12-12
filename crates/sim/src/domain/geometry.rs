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

/// Loose jettisoned resource pile lying on a 1x1 build-grid tile on the ground.
/// Can be picked up later by worker-type units when storage/consumers have space.
#[derive(Component, Clone, Copy, Debug)]
pub struct ResourcePile {
    pub kind: ResourceKind,
    pub amount: f32,
    pub cell: (i32, i32),
}
