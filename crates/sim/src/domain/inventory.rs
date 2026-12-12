use bevy::prelude::*;

use crate::domain::health::sanitize_non_neg;
use crate::domain::resources::{ResourceKind, ResourceMask};

/// Stack-allocated, zero-heap-allocation resource inventory with optional whitelist filter
/// and optional split input/output capacity for production buildings.
#[derive(Component, Clone, Copy, Debug)]
pub struct Inventory {
    pub capacity: f32,
    amounts: [f32; ResourceKind::COUNT],
    /// If `Some`, only resources whose bit is set in this mask are accepted.
    pub allowed_mask: Option<ResourceMask>,
    /// For resource-producing buildings: input resource kinds sharing `input_cap` and separate `output_cap`.
    pub input_mask: ResourceMask,
    pub input_cap: Option<f32>,
    pub output_cap: Option<f32>,
}

impl Inventory {
    pub fn new(capacity: f32) -> Self {
        Self {
            capacity: sanitize_non_neg(capacity),
            amounts: [0.0; ResourceKind::COUNT],
            allowed_mask: None,
            input_mask: ResourceMask::EMPTY,
            input_cap: None,
            output_cap: None,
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
            allowed_mask: None,
            input_mask: ResourceMask::from_slice(input_kinds),
            input_cap: Some(ic),
            output_cap: Some(oc),
        }
    }

    #[inline]
    pub fn amounts_array(&self) -> [f32; ResourceKind::COUNT] {
        self.amounts
    }

    #[inline]
    pub fn effective_allowed_mask(&self) -> ResourceMask {
        self.allowed_mask.unwrap_or(ResourceMask::ALL)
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

    pub fn input_used(&self) -> f32 {
        if self.input_cap.is_some() {
            let mut sum = 0.0_f32;
            for k in ResourceKind::ALL {
                if self.input_mask.contains(k) {
                    sum += self.amount(k);
                }
            }
            sanitize_non_neg(sum)
        } else {
            self.total()
        }
    }

    pub fn output_used(&self) -> f32 {
        if self.input_cap.is_some() {
            let mut sum = 0.0_f32;
            for k in ResourceKind::ALL {
                if !self.input_mask.contains(k) {
                    sum += self.amount(k);
                }
            }
            sanitize_non_neg(sum)
        } else {
            0.0
        }
    }

    pub fn free_space_for(&self, kind: ResourceKind) -> f32 {
        if let Some(icap) = self.input_cap {
            if self.input_mask.contains(kind) {
                sanitize_non_neg(icap - self.input_used())
            } else {
                let ocap = self.output_cap.unwrap_or(self.capacity);
                sanitize_non_neg(ocap - self.output_used())
            }
        } else {
            self.free_space()
        }
    }

    #[inline]
    pub fn accepts(&self, kind: ResourceKind) -> bool {
        match self.allowed_mask {
            None => true,
            Some(mask) => mask.contains(kind),
        }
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
        if taken > 0.0 {
            let slot = &mut self.amounts[kind.index()];
            *slot = sanitize_non_neg(*slot - taken);
            if *slot <= 0.001 {
                *slot = 0.0;
            }
        }
        taken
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
