use bevy::prelude::*;

use crate::battle_groups::FactionHoldFront;
use crate::nav::grid::NavGrid;

/// Pre-rasterized O(1) cell mask of a faction's `FactionHoldFront` (`0 = open`, `1 = transit_band`,
/// `2 = forbidden`), rebuilt only when `constraint_hash` or grid dimensions change.
#[derive(Clone, Debug, Default)]
pub struct HoldFrontMask {
    hash: u64,
    rear_clearance_q: i32,
    cols: usize,
    rows: usize,
    cell_size: f32,
    hw: f32,
    hh: f32,
    cells: Vec<u8>,
}

impl HoldFrontMask {
    pub fn clear(&mut self) {
        self.hash = 0;
        self.cells.clear();
    }

    pub fn sync(
        &mut self,
        nav: &NavGrid,
        hold_front: &FactionHoldFront,
        hash: u64,
        rear_clearance: f32,
    ) {
        // Coarse 32-40px mask + local AABB transit-band stamping keeps rebuilds < 0.5ms
        // even on wide multi-BG staggered fronts and large maps.
        let mask_cell = (nav.cell_size * 2.0).max(32.0);
        let cols = (nav.map_width / mask_cell).ceil() as usize;
        let rows = (nav.map_height / mask_cell).ceil() as usize;
        let rc_q = (rear_clearance * 2.0).round() as i32;
        if self.hash == hash
            && self.rear_clearance_q == rc_q
            && self.cols == cols
            && self.rows == rows
            && !self.cells.is_empty()
        {
            return;
        }
        self.hash = hash;
        self.rear_clearance_q = rc_q;
        self.cols = cols;
        self.rows = rows;
        self.cell_size = mask_cell;
        self.hw = nav.map_width * 0.5;
        self.hh = nav.map_height * 0.5;
        self.cells.resize(cols * rows, 0);
        self.cells.fill(0);

        let east_front = hold_front.default_front_dir.x >= 0.0;
        let has_reverse_vert = hold_front
            .segments
            .iter()
            .any(|&(_, _, n)| if east_front { n.x < -0.5 } else { n.x > 0.5 });

        // Pass 1: Stamp frontline transit band (`1u8`) strictly inside each segment's local AABB.
        let pad = rear_clearance + 16.0 + mask_cell;
        for &(a, b, _) in &hold_front.segments {
            let min_x = a.x.min(b.x) - pad;
            let max_x = a.x.max(b.x) + pad;
            let min_y = a.y.min(b.y) - pad;
            let max_y = a.y.max(b.y) + pad;
            let cx0 = (((min_x + self.hw) / mask_cell).floor() as isize).clamp(0, cols as isize - 1)
                as usize;
            let cx1 = (((max_x + self.hw) / mask_cell).ceil() as isize).clamp(0, cols as isize - 1)
                as usize;
            let cy0 = (((min_y + self.hh) / mask_cell).floor() as isize).clamp(0, rows as isize - 1)
                as usize;
            let cy1 = (((max_y + self.hh) / mask_cell).ceil() as isize).clamp(0, rows as isize - 1)
                as usize;
            for cy in cy0..=cy1 {
                let wy = (cy as f32 + 0.5) * mask_cell - self.hh;
                let row_off = cy * cols;
                for cx in cx0..=cx1 {
                    let idx = row_off + cx;
                    if self.cells[idx] != 0 {
                        continue;
                    }
                    let wx = (cx as f32 + 0.5) * mask_cell - self.hw;
                    if hold_front.is_in_frontline_transit_band(Vec2::new(wx, wy), rear_clearance) {
                        self.cells[idx] = 1;
                    }
                }
            }
        }

        // Pass 2: Mark hostile cells (`2u8`) with fast column-band slicing when no reverse-facing
        // encirclement line exists.
        let far_forbid_x = if east_front {
            hold_front.max_x + 36.0
        } else {
            hold_front.min_x - 36.0
        };
        let safe_open_x = if east_front {
            hold_front.min_x - 36.0
        } else {
            hold_front.max_x + 36.0
        };

        let (eval_cx0, eval_cx1, fill_cx0, fill_cx1) = if has_reverse_vert {
            (0usize, cols, 0usize, 0usize)
        } else if east_front {
            let open_end = (((safe_open_x + self.hw) / mask_cell).floor() as isize)
                .clamp(0, cols as isize) as usize;
            let forbid_start = (((far_forbid_x + self.hw) / mask_cell).ceil() as isize)
                .clamp(0, cols as isize) as usize;
            (
                open_end,
                forbid_start.min(cols),
                forbid_start.min(cols),
                cols,
            )
        } else {
            let forbid_end = (((far_forbid_x + self.hw) / mask_cell).floor() as isize)
                .clamp(0, cols as isize) as usize;
            let open_start = (((safe_open_x + self.hw) / mask_cell).ceil() as isize)
                .clamp(0, cols as isize) as usize;
            (
                forbid_end.min(cols),
                open_start.min(cols),
                0usize,
                forbid_end.min(cols),
            )
        };

        for cy in 0..rows {
            let wy = (cy as f32 + 0.5) * mask_cell - self.hh;
            let row_off = cy * cols;
            if fill_cx0 < fill_cx1 {
                self.cells[row_off + fill_cx0..row_off + fill_cx1].fill(2);
            }
            for cx in eval_cx0..eval_cx1 {
                let wx = (cx as f32 + 0.5) * mask_cell - self.hw;
                if hold_front.is_beyond(Vec2::new(wx, wy)) {
                    self.cells[row_off + cx] = 2;
                }
            }
        }
    }

    #[inline]
    pub fn cell_center_for(&self, pos: Vec2) -> Vec2 {
        if self.cols == 0 || self.rows == 0 || self.cell_size <= 0.0 {
            return pos;
        }
        let cx = (((pos.x + self.hw) / self.cell_size).floor() as isize)
            .clamp(0, self.cols as isize - 1) as usize;
        let cy = (((pos.y + self.hh) / self.cell_size).floor() as isize)
            .clamp(0, self.rows as isize - 1) as usize;
        Vec2::new(
            (cx as f32 + 0.5) * self.cell_size - self.hw,
            (cy as f32 + 0.5) * self.cell_size - self.hh,
        )
    }

    #[inline]
    fn state_at(&self, pos: Vec2) -> u8 {
        if self.cells.is_empty() || self.cols == 0 || self.rows == 0 {
            return 0;
        }
        let cx = (((pos.x + self.hw) / self.cell_size).floor() as isize)
            .clamp(0, self.cols as isize - 1) as usize;
        let cy = (((pos.y + self.hh) / self.cell_size).floor() as isize)
            .clamp(0, self.rows as isize - 1) as usize;
        self.cells[cy * self.cols + cx]
    }

    #[inline]
    pub fn is_forbidden(&self, pos: Vec2) -> bool {
        self.state_at(pos) == 2
    }

    #[inline]
    pub fn is_transit_band(&self, pos: Vec2) -> bool {
        self.state_at(pos) == 1
    }
}

/// Cached O(1) Hold-front raster masks for Blue and Red factions.
#[derive(Resource, Default)]
pub struct HoldFrontMaskCache {
    pub blue: HoldFrontMask,
    pub red: HoldFrontMask,
}

impl HoldFrontMaskCache {
    pub fn clear(&mut self) {
        self.blue.clear();
        self.red.clear();
    }
}
