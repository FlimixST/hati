//! Per-buffer damage tracking for incremental `ext-image-copy-capture-v1` rings.

use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1;

pub const DAMAGE_RECTS_MAX: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DamageRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl DamageRect {
    pub fn clamp_to_bounds(self, max_w: i32, max_h: i32) -> Option<Self> {
        if max_w <= 0 || max_h <= 0 || self.width <= 0 || self.height <= 0 {
            return None;
        }
        let x0 = self.x.clamp(0, max_w);
        let y0 = self.y.clamp(0, max_h);
        let x1 = self.x.saturating_add(self.width).clamp(0, max_w);
        let y1 = self.y.saturating_add(self.height).clamp(0, max_h);
        let width = x1 - x0;
        let height = y1 - y0;
        if width <= 0 || height <= 0 {
            return None;
        }
        Some(Self {
            x: x0,
            y: y0,
            width,
            height,
        })
    }

    pub fn union(self, other: Self) -> Self {
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = self
            .x
            .saturating_add(self.width)
            .max(other.x.saturating_add(other.width));
        let y1 = self
            .y
            .saturating_add(self.height)
            .max(other.y.saturating_add(other.height));
        Self {
            x: x0,
            y: y0,
            width: x1.saturating_sub(x0),
            height: y1.saturating_sub(y0),
        }
    }
}

/// Accumulated damage rects for one slot in a capture buffer ring.
/// Collapses into a single bounding box once more than [`DAMAGE_RECTS_MAX`] rects are added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferDamage {
    pub full: bool,
    pub len: usize,
    pub rects: [DamageRect; DAMAGE_RECTS_MAX],
}

impl Default for BufferDamage {
    fn default() -> Self {
        Self::full()
    }
}

impl BufferDamage {
    const EMPTY_RECT: DamageRect = DamageRect {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    };

    pub fn full() -> Self {
        Self {
            full: true,
            len: 0,
            rects: [Self::EMPTY_RECT; DAMAGE_RECTS_MAX],
        }
    }

    pub fn clean() -> Self {
        Self {
            full: false,
            len: 0,
            rects: [Self::EMPTY_RECT; DAMAGE_RECTS_MAX],
        }
    }

    pub fn is_empty(&self) -> bool {
        !self.full && self.len == 0
    }

    pub fn add_rect(&mut self, rect: DamageRect) {
        if self.full || rect.width <= 0 || rect.height <= 0 {
            return;
        }
        if self.rects[..self.len].contains(&rect) {
            return;
        }
        if self.len < DAMAGE_RECTS_MAX {
            self.rects[self.len] = rect;
            self.len += 1;
            return;
        }
        let mut bounds = rect;
        for existing in &self.rects[..self.len] {
            bounds = bounds.union(*existing);
        }
        self.rects[0] = bounds;
        self.len = 1;
    }

    pub fn merge_from(&mut self, other: &Self) {
        if self.full {
            return;
        }
        if other.full {
            *self = Self::full();
            return;
        }
        for rect in &other.rects[..other.len] {
            self.add_rect(*rect);
        }
    }

    pub fn apply_to_frame(&self, frame: &ExtImageCopyCaptureFrameV1, width: i32, height: i32) {
        if width <= 0 || height <= 0 {
            return;
        }
        if self.full {
            frame.damage_buffer(0, 0, width, height);
            return;
        }
        for rect in &self.rects[..self.len] {
            if let Some(clamped) = rect.clamp_to_bounds(width, height) {
                frame.damage_buffer(clamped.x, clamped.y, clamped.width, clamped.height);
            }
        }
    }
}

/// Resolves compositor-reported frame damage: an empty damage list on the first
/// ready frame of a session is treated as full damage.
pub fn resolve_frame_damage(session_has_ready_frame: bool, pending: BufferDamage) -> BufferDamage {
    if !session_has_ready_frame && pending.is_empty() {
        BufferDamage::full()
    } else {
        pending
    }
}

/// Clears damage on the freshly captured ring slot and merges `frame_damage` into all other slots.
pub fn record_ready_damage(
    ring_damage: &mut [BufferDamage],
    captured_idx: usize,
    frame_damage: &BufferDamage,
) {
    assert!(captured_idx < ring_damage.len());
    for (idx, entry) in ring_damage.iter_mut().enumerate() {
        if idx == captured_idx {
            *entry = BufferDamage::clean();
        } else {
            entry.merge_from(frame_damage);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damage_rect_clamps_to_buffer_bounds() {
        let clipped = DamageRect {
            x: -10,
            y: 5,
            width: 30,
            height: 200,
        }
        .clamp_to_bounds(100, 50);
        assert_eq!(
            clipped,
            Some(DamageRect {
                x: 0,
                y: 5,
                width: 20,
                height: 45,
            })
        );

        let outside = DamageRect {
            x: 100,
            y: 0,
            width: 10,
            height: 10,
        }
        .clamp_to_bounds(100, 50);
        assert_eq!(outside, None);
    }

    #[test]
    fn buffer_damage_collapses_past_capacity_into_bounding_box() {
        let mut dmg = BufferDamage::clean();
        for i in 0..=DAMAGE_RECTS_MAX {
            let offset = (i as i32) * 10;
            dmg.add_rect(DamageRect {
                x: offset,
                y: offset,
                width: 5,
                height: 5,
            });
        }
        assert!(!dmg.full);
        assert_eq!(dmg.len, 1);
        assert_eq!(
            dmg.rects[0],
            DamageRect {
                x: 0,
                y: 0,
                width: (DAMAGE_RECTS_MAX as i32) * 10 + 5,
                height: (DAMAGE_RECTS_MAX as i32) * 10 + 5,
            }
        );
    }

    #[test]
    fn empty_damage_on_first_frame_is_full_and_accumulates_across_ring() {
        let first = resolve_frame_damage(false, BufferDamage::clean());
        assert!(first.full);

        let mut ring = [BufferDamage::full(); 3];
        let r1 = DamageRect {
            x: 10,
            y: 20,
            width: 30,
            height: 40,
        };
        let mut frame1 = BufferDamage::clean();
        frame1.add_rect(r1);

        record_ready_damage(&mut ring, 0, &frame1);
        assert!(ring[0].is_empty());
        assert!(ring[1].full);
        assert!(ring[2].full);

        let r2 = DamageRect {
            x: 50,
            y: 60,
            width: 12,
            height: 16,
        };
        let mut frame2 = BufferDamage::clean();
        frame2.add_rect(r2);

        record_ready_damage(&mut ring, 1, &frame2);
        assert_eq!(ring[0].len, 1);
        assert_eq!(ring[0].rects[0], r2);
        assert!(ring[1].is_empty());
        assert!(ring[2].full);

        let subsequent_empty = resolve_frame_damage(true, BufferDamage::clean());
        assert!(subsequent_empty.is_empty());
        record_ready_damage(&mut ring, 2, &subsequent_empty);
        assert_eq!(ring[0].len, 1);
        assert!(ring[1].is_empty());
        assert!(ring[2].is_empty());
    }
}
