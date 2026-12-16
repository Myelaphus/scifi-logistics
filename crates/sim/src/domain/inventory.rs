use bevy::prelude::*;

use crate::domain::health::sanitize_non_neg;
use crate::domain::resources::{ResourceKind, ResourceMask};

/// Stack-allocated, zero-heap-allocation resource inventory with optional whitelist filter,
/// optional split input/output capacity for production buildings, and optional per-resource
/// dedicated storage bays.
#[derive(Component, Clone, Copy, Debug)]
pub struct Inventory {
    pub capacity: f32,
    amounts: [f32; ResourceKind::COUNT],
    /// Intrinsic universe of resource types this inventory can ever accept
    /// (e.g. `ResourceMask::ALL` for Warehouses/Transports, `AMMO_TYPES` for Ammo Depots).
    pub domain_mask: ResourceMask,
    /// Optional user/AI whitelist filter (`None` = whitelist off, accepts full `domain_mask`;
    /// `Some(mask)` = whitelist on, accepts `domain_mask.intersection(mask)`).
    pub allowed_mask: Option<ResourceMask>,
    /// Resource types manually marked by the player for removal from this building or drone.
    /// Blocks incoming deliveries of marked types and auto-clears once drained.
    pub removal_marks: ResourceMask,
    /// For resource-producing buildings: input resource kinds sharing `input_cap` and separate `output_cap`.
    pub input_mask: ResourceMask,
    pub input_cap: Option<f32>,
    pub output_cap: Option<f32>,
    /// Optional per-resource dedicated storage capacities. Resources with a positive entry
    /// occupy their own isolated bay and never compete with general cargo space.
    dedicated_caps: [f32; ResourceKind::COUNT],
    /// When true, `take()` returns the requested amount (clamped to current stock) without
    /// depleting stored inventory (used by spawner-test infinite Ammo Depots).
    pub infinite_supply: bool,
}

impl Inventory {
    pub fn new(capacity: f32) -> Self {
        Self {
            capacity: sanitize_non_neg(capacity),
            amounts: [0.0; ResourceKind::COUNT],
            domain_mask: ResourceMask::ALL,
            allowed_mask: None,
            removal_marks: ResourceMask::EMPTY,
            input_mask: ResourceMask::EMPTY,
            input_cap: None,
            output_cap: None,
            dedicated_caps: [0.0; ResourceKind::COUNT],
            infinite_supply: false,
        }
    }

    pub fn new_with_dedicated(general_cap: f32, dedicated: &[(ResourceKind, f32)]) -> Self {
        let mut dedicated_caps = [0.0; ResourceKind::COUNT];
        for &(kind, cap) in dedicated {
            dedicated_caps[kind.index()] = sanitize_non_neg(cap);
        }
        let ded_total: f32 = dedicated_caps.iter().copied().sum();
        let gc = sanitize_non_neg(general_cap);
        Self {
            capacity: gc + ded_total,
            amounts: [0.0; ResourceKind::COUNT],
            domain_mask: ResourceMask::ALL,
            allowed_mask: None,
            removal_marks: ResourceMask::EMPTY,
            input_mask: ResourceMask::EMPTY,
            input_cap: None,
            output_cap: None,
            dedicated_caps,
            infinite_supply: false,
        }
    }

    pub fn new_producer(input_kind: ResourceKind, input_cap: f32, output_cap: f32) -> Self {
        Self::new_multi_input_producer(&[input_kind], input_cap, output_cap)
    }

    pub fn new_multi_input_producer(
        input_kinds: &[ResourceKind],
        input_cap: f32,
        output_cap: f32,
    ) -> Self {
        let ic = sanitize_non_neg(input_cap);
        let oc = sanitize_non_neg(output_cap);
        Self {
            capacity: ic + oc,
            amounts: [0.0; ResourceKind::COUNT],
            domain_mask: ResourceMask::ALL,
            allowed_mask: None,
            removal_marks: ResourceMask::EMPTY,
            input_mask: ResourceMask::from_slice(input_kinds),
            input_cap: Some(ic),
            output_cap: Some(oc),
            dedicated_caps: [0.0; ResourceKind::COUNT],
            infinite_supply: false,
        }
    }

    #[inline]
    pub fn amounts_array(&self) -> [f32; ResourceKind::COUNT] {
        self.amounts
    }

    #[inline]
    pub fn effective_allowed_mask(&self) -> ResourceMask {
        match self.allowed_mask {
            None => self.domain_mask,
            Some(wl) => self.domain_mask.intersection(wl),
        }
    }

    /// Sets the intrinsic resource domain accepted when the opt-in whitelist is disabled.
    pub fn set_domain_slice(&mut self, kinds: &[ResourceKind]) {
        self.domain_mask = ResourceMask::from_slice(kinds);
    }

    pub fn set_allowed_slice(&mut self, kinds: &[ResourceKind]) {
        self.allowed_mask = Some(ResourceMask::from_slice(kinds));
    }

    #[inline]
    pub fn is_input_kind(&self, kind: ResourceKind) -> bool {
        self.input_mask.contains(kind)
    }

    pub fn input_kind_count(&self) -> usize {
        self.input_mask.count() as usize
    }

    pub fn input_kinds_iter(&self) -> impl Iterator<Item = ResourceKind> {
        self.input_mask.iter()
    }

    pub fn total(&self) -> f32 {
        let mut sum = 0.0_f32;
        for &v in &self.amounts {
            if v > 0.0 {
                sum += v;
            }
        }
        sanitize_non_neg(sum)
    }

    pub fn free_space(&self) -> f32 {
        sanitize_non_neg(self.capacity - self.total())
    }

    #[inline]
    pub fn amount(&self, kind: ResourceKind) -> f32 {
        sanitize_non_neg(self.amounts[kind.index()])
    }

    #[inline]
    pub fn dedicated_capacity(&self, kind: ResourceKind) -> f32 {
        sanitize_non_neg(self.dedicated_caps[kind.index()])
    }

    #[inline]
    pub fn has_dedicated_storage(&self) -> bool {
        self.dedicated_caps.iter().any(|&c| c > 0.0)
    }

    pub fn dedicated_total_capacity(&self) -> f32 {
        let mut sum = 0.0_f32;
        for &c in &self.dedicated_caps {
            if c > 0.0 {
                sum += c;
            }
        }
        sanitize_non_neg(sum)
    }

    pub fn general_capacity(&self) -> f32 {
        sanitize_non_neg(self.capacity - self.dedicated_total_capacity())
    }

    pub fn general_used(&self) -> f32 {
        let mut sum = 0.0_f32;
        for k in ResourceKind::ALL {
            if self.dedicated_caps[k.index()] <= 0.0 {
                sum += self.amount(k);
            }
        }
        sanitize_non_neg(sum)
    }

    pub fn general_free_space(&self) -> f32 {
        sanitize_non_neg(self.general_capacity() - self.general_used())
    }

    pub fn input_used(&self) -> f32 {
        if self.input_cap.is_some() {
            let mut sum = 0.0_f32;
            for k in ResourceKind::ALL {
                if self.dedicated_caps[k.index()] <= 0.0 && self.input_mask.contains(k) {
                    sum += self.amount(k);
                }
            }
            sanitize_non_neg(sum)
        } else {
            self.general_used()
        }
    }

    pub fn output_used(&self) -> f32 {
        if self.input_cap.is_some() {
            let mut sum = 0.0_f32;
            for k in ResourceKind::ALL {
                if self.dedicated_caps[k.index()] <= 0.0 && !self.input_mask.contains(k) {
                    sum += self.amount(k);
                }
            }
            sanitize_non_neg(sum)
        } else {
            0.0
        }
    }

    pub fn free_space_for(&self, kind: ResourceKind) -> f32 {
        let dcap = self.dedicated_capacity(kind);
        if dcap > 0.0 {
            sanitize_non_neg(dcap - self.amount(kind))
        } else if let Some(icap) = self.input_cap {
            if self.input_mask.contains(kind) {
                sanitize_non_neg(icap - self.input_used())
            } else {
                let ocap = self.output_cap.unwrap_or(self.general_capacity());
                sanitize_non_neg(ocap - self.output_used())
            }
        } else {
            self.general_free_space()
        }
    }

    #[inline]
    pub fn accepts(&self, kind: ResourceKind) -> bool {
        self.effective_allowed_mask().contains(kind)
    }

    pub fn add(&mut self, kind: ResourceKind, amount: f32) -> f32 {
        let amt = sanitize_non_neg(amount);
        if amt <= 0.0 || !self.accepts(kind) {
            return 0.0;
        }
        let added = sanitize_non_neg(amt.min(self.free_space_for(kind)));
        if added > 0.0 {
            let slot = &mut self.amounts[kind.index()];
            *slot = sanitize_non_neg(*slot + added);
        }
        added
    }

    /// Force add ignoring whitelist (e.g., building outputs or starting resources),
    /// still respecting input/output/total capacity limits.
    pub fn add_unfiltered(&mut self, kind: ResourceKind, amount: f32) -> f32 {
        let amt = sanitize_non_neg(amount);
        if amt <= 0.0 {
            return 0.0;
        }
        let added = sanitize_non_neg(amt.min(self.free_space_for(kind)));
        if added > 0.0 {
            let slot = &mut self.amounts[kind.index()];
            *slot = sanitize_non_neg(*slot + added);
        }
        added
    }

    pub fn take(&mut self, kind: ResourceKind, amount: f32) -> f32 {
        let amt = sanitize_non_neg(amount);
        if amt <= 0.0 {
            return 0.0;
        }
        let avail = self.amount(kind);
        let taken = sanitize_non_neg(amt.min(avail));
        if taken > 0.0 && !self.infinite_supply {
            let slot = &mut self.amounts[kind.index()];
            *slot = sanitize_non_neg(*slot - taken);
            if *slot <= 0.001 {
                *slot = 0.0;
            }
            if *slot <= 0.05 {
                self.removal_marks.remove(kind);
            }
        }
        taken
    }

    #[inline]
    pub fn is_whitelist_enabled(&self) -> bool {
        self.allowed_mask.is_some()
    }

    pub fn set_whitelist_enabled(&mut self, enabled: bool) {
        if enabled {
            if self.allowed_mask.is_none() {
                self.allowed_mask = Some(ResourceMask::EMPTY);
            }
        } else {
            self.allowed_mask = None;
        }
    }

    pub fn toggle_whitelist(&mut self) {
        self.set_whitelist_enabled(!self.is_whitelist_enabled());
    }

    pub fn toggle_whitelist_item(&mut self, kind: ResourceKind) {
        if !self.domain_mask.contains(kind) {
            return;
        }
        let mask = self.allowed_mask.get_or_insert(ResourceMask::EMPTY);
        if mask.contains(kind) {
            mask.remove(kind);
        } else {
            mask.insert(kind);
        }
    }

    #[inline]
    pub fn is_marked_for_removal(&self, kind: ResourceKind) -> bool {
        self.removal_marks.contains(kind)
    }

    #[inline]
    pub fn has_any_removal_mark(&self) -> bool {
        !self.removal_marks.is_empty()
    }

    pub fn toggle_removal_mark(&mut self, kind: ResourceKind) {
        if self.removal_marks.contains(kind) {
            self.removal_marks.remove(kind);
        } else {
            self.removal_marks.insert(kind);
        }
    }

    pub fn clear_removal_mark(&mut self, kind: ResourceKind) {
        self.removal_marks.remove(kind);
    }

    /// Clears removal marks for any resource whose stored quantity has been drained.
    pub fn clear_empty_removal_marks(&mut self) {
        if self.removal_marks.is_empty() {
            return;
        }
        for &rk in &ResourceKind::ALL {
            if self.removal_marks.contains(rk) && self.amount(rk) <= 0.05 {
                self.removal_marks.remove(rk);
            }
        }
    }

    pub fn toggle_filter(&mut self, kind: ResourceKind, universe: &[ResourceKind]) {
        let mask = self
            .allowed_mask
            .get_or_insert_with(|| ResourceMask::from_slice(universe));
        if mask.contains(kind) {
            mask.remove(kind);
        } else {
            mask.insert(kind);
        }
    }
}
