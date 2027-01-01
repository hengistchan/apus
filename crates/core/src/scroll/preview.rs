//! Streaming Lanczos-3 / nearest-neighbor viewport previews and final image
//! materialization over `ScrollStitcher` strip spans.

use crate::coords::PhysicalSize;
use crate::image::{RgbaImageData, resample_rgba_lanczos3_rows};

use super::stitcher::{ScrollStitcher, StitchEdge};

impl ScrollStitcher {
    /// Nearest-neighbor preview of the stitched image so far, aspect-fit inside
    /// a `max_edge` × `max_edge` square.
    ///
    /// Samples strip rows in place (including a sticky footer). Does not clone
    /// the full-resolution buffer, so a live HUD can refresh without copying a
    /// multi-megabyte scroll capture on every frame.
    #[must_use]
    pub fn preview(&self, max_edge: u32) -> RgbaImageData {
        self.preview_with_filter(max_edge, max_edge, false)
    }

    /// Renders a viewport-fitted preview bounded independently by `max_width`
    /// and `max_height` while strictly preserving aspect ratio.
    ///
    /// Unlike square `max_edge` thumbnails, tall scroll captures retain crisp
    /// horizontal detail (e.g. `max_width = 744px`, `max_height = 4096px`) and
    /// use 2×2–4×4 area box filtering so long pages stay sharp rather than
    /// aliasing into vertical slivers.
    #[must_use]
    pub fn preview_for_viewport(&self, max_width: u32, max_height: u32) -> RgbaImageData {
        self.preview_with_filter(max_width, max_height, true)
    }

    /// Generates a fast, `O(1)` live preview of the most recently extended
    /// `tail_src_height` physical rows (bottom when scrolling down, top when
    /// scrolling up) scaled to fit `max_width` with Lanczos-3 resampling.
    ///
    /// Used during active Scroll Capture so preview updates stay constant-time,
    /// constant-memory, and Retina-sharp regardless of total stitched height.
    #[must_use]
    pub fn tail_preview_for_viewport(&self, max_width: u32, tail_src_height: u32) -> RgbaImageData {
        let max_width = max_width.max(1);
        let tail_src_height = tail_src_height.max(1);
        let src_w = self.width;
        let total_h = self.total_height;
        if src_w == 0 || total_h == 0 {
            return RgbaImageData {
                size: PhysicalSize::new(0, 0),
                rgba: Vec::new(),
            };
        }

        let crop_h = tail_src_height.min(total_h);
        let start_y = match self.last_stitch_edge {
            StitchEdge::Top => 0,
            StitchEdge::Bottom => total_h - crop_h,
        };
        let scale = (f64::from(max_width) / f64::from(src_w)).min(1.0);
        let dst_w = ((f64::from(src_w) * scale).round() as u32).clamp(1, max_width);
        let dst_h = ((f64::from(crop_h) * scale).round() as u32).max(1);

        let spans = self.strip_spans();
        let row_bytes = src_w as usize * 4;
        if spans.is_empty() || row_bytes == 0 {
            return RgbaImageData {
                size: PhysicalSize::new(dst_w, dst_h),
                rgba: vec![0_u8; dst_w as usize * dst_h as usize * 4],
            };
        }

        if dst_w == src_w && dst_h == crop_h {
            let mut crop_rgba = vec![0_u8; row_bytes * crop_h as usize];
            for dy in 0..crop_h {
                let src_y = start_y + dy;
                let Some((span_start, bytes)) = span_at(&spans, src_y) else {
                    continue;
                };
                let local = (src_y - span_start) as usize;
                let rows = bytes.len() / row_bytes;
                if local >= rows {
                    continue;
                }
                let src_row = &bytes[local * row_bytes..(local + 1) * row_bytes];
                let dst_off = dy as usize * row_bytes;
                crop_rgba[dst_off..dst_off + row_bytes].copy_from_slice(src_row);
            }
            return RgbaImageData {
                size: PhysicalSize::new(dst_w, dst_h),
                rgba: crop_rgba,
            };
        }

        // Downsample the live tail directly from stitch spans so a 5K-wide
        // capture never materializes a full-resolution O(width²) crop.
        self.preview_with_filter_window(start_y, crop_h, dst_w, dst_h)
    }

    fn preview_with_filter_window(
        &self,
        start_y: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
    ) -> RgbaImageData {
        let src_w = self.width;
        let spans = self.strip_spans();
        let row_bytes = src_w as usize * 4;
        if src_w == 0 || src_h == 0 || spans.is_empty() || row_bytes == 0 {
            return RgbaImageData {
                size: PhysicalSize::new(dst_w, dst_h),
                rgba: vec![0_u8; dst_w as usize * dst_h as usize * 4],
            };
        }

        resample_rgba_lanczos3_rows(
            PhysicalSize::new(src_w, src_h),
            PhysicalSize::new(dst_w, dst_h),
            |sy| span_row(&spans, start_y.checked_add(sy)?, row_bytes),
        )
        .unwrap_or_else(|| RgbaImageData {
            size: PhysicalSize::new(dst_w, dst_h),
            rgba: vec![0_u8; dst_w as usize * dst_h as usize * 4],
        })
    }

    fn preview_with_filter(
        &self,
        max_width: u32,
        max_height: u32,
        area_filter: bool,
    ) -> RgbaImageData {
        let max_width = max_width.max(1);
        let max_height = max_height.max(1);
        let src_w = self.width;
        let src_h = self.total_height;
        if src_w == 0 || src_h == 0 {
            return RgbaImageData {
                size: PhysicalSize::new(0, 0),
                rgba: Vec::new(),
            };
        }

        let scale = (f64::from(max_width) / f64::from(src_w))
            .min(f64::from(max_height) / f64::from(src_h))
            .min(1.0);
        let dst_w = ((f64::from(src_w) * scale).round() as u32).clamp(1, max_width);
        let dst_h = ((f64::from(src_h) * scale).round() as u32).clamp(1, max_height);

        let spans = self.strip_spans();
        let row_bytes = src_w as usize * 4;
        if spans.is_empty() || row_bytes == 0 {
            return RgbaImageData {
                size: PhysicalSize::new(dst_w, dst_h),
                rgba: vec![0_u8; dst_w as usize * dst_h as usize * 4],
            };
        }

        if !area_filter || (dst_w == src_w && dst_h == src_h) {
            let mut rgba = vec![0_u8; dst_w as usize * dst_h as usize * 4];
            for dy in 0..dst_h {
                let src_y = sample_index(dy, dst_h, src_h);
                let Some(src_row) = span_row(&spans, src_y, row_bytes) else {
                    continue;
                };
                let dst_row = dy as usize * dst_w as usize * 4;
                for dx in 0..dst_w {
                    let src_x = sample_index(dx, dst_w, src_w) as usize;
                    let src_off = src_x * 4;
                    let dst_off = dst_row + dx as usize * 4;
                    rgba[dst_off..dst_off + 4].copy_from_slice(&src_row[src_off..src_off + 4]);
                }
            }
            return RgbaImageData {
                size: PhysicalSize::new(dst_w, dst_h),
                rgba,
            };
        }

        // Streaming separable Lanczos-3 directly across `spans` so tall
        // completed previews stay sharp without cloning the full canvas.
        resample_rgba_lanczos3_rows(
            PhysicalSize::new(src_w, src_h),
            PhysicalSize::new(dst_w, dst_h),
            |sy| span_row(&spans, sy, row_bytes),
        )
        .unwrap_or_else(|| RgbaImageData {
            size: PhysicalSize::new(dst_w, dst_h),
            rgba: vec![0_u8; dst_w as usize * dst_h as usize * 4],
        })
    }

    /// `(start_row, tightly packed RGBA)` for the sticky header (if present),
    /// each non-empty body strip, then the sticky footer if present. Ordered
    /// top to bottom.
    fn strip_spans(&self) -> Vec<(u32, &[u8])> {
        let row_bytes = self.width as usize * 4;
        let mut spans = Vec::with_capacity(self.strips.len() + 2);
        if row_bytes == 0 {
            return spans;
        }
        let mut row = 0_u32;
        let header_rows = (self.leading_header.len() / row_bytes) as u32;
        if header_rows > 0 {
            spans.push((row, self.leading_header.as_slice()));
            row = row.saturating_add(header_rows);
        }
        for strip in &self.strips {
            let rows = (strip.len() / row_bytes) as u32;
            if rows == 0 {
                continue;
            }
            spans.push((row, strip.as_slice()));
            row = row.saturating_add(rows);
        }
        let footer_rows = (self.trailing_footer.len() / row_bytes) as u32;
        if footer_rows > 0 {
            spans.push((row, self.trailing_footer.as_slice()));
        }
        spans
    }

    /// Returns a cloned [`RgbaImageData`] of the stitched result so far.
    #[must_use]
    pub fn to_image(&self) -> RgbaImageData {
        let total_bytes = (self.width as usize) * (self.total_height as usize) * 4;
        let mut rgba = Vec::with_capacity(total_bytes);
        if !self.leading_header.is_empty() {
            rgba.extend_from_slice(&self.leading_header);
        }
        for strip in &self.strips {
            rgba.extend_from_slice(strip);
        }
        if !self.trailing_footer.is_empty() {
            rgba.extend_from_slice(&self.trailing_footer);
        }
        RgbaImageData {
            size: self.size(),
            rgba,
        }
    }

    /// Consumes the stitcher and returns the final [`RgbaImageData`].
    #[must_use]
    pub fn into_image(mut self) -> RgbaImageData {
        let size = self.size();
        // Release the 3 full-viewport history frames before allocating the
        // contiguous stitched buffer.
        drop(std::mem::take(&mut self.last_frame));
        drop(std::mem::take(&mut self.top_frame));
        drop(std::mem::take(&mut self.bottom_frame));

        if self.leading_header.is_empty()
            && self.strips.len() == 1
            && self.trailing_footer.is_empty()
            && let Some(only) = self.strips.pop_front()
        {
            return RgbaImageData { size, rgba: only };
        }
        let total_bytes = (self.width as usize) * (self.total_height as usize) * 4;
        let mut rgba = if !self.leading_header.is_empty() {
            std::mem::take(&mut self.leading_header)
        } else {
            self.strips.pop_front().unwrap_or_default()
        };
        if let Some(extra) = total_bytes.checked_sub(rgba.len()) {
            rgba.reserve_exact(extra);
        }
        while let Some(strip) = self.strips.pop_front() {
            rgba.extend_from_slice(&strip);
        }
        if !self.trailing_footer.is_empty() {
            rgba.extend_from_slice(&self.trailing_footer);
            drop(std::mem::take(&mut self.trailing_footer));
        }
        RgbaImageData { size, rgba }
    }
}

/// Maps destination pixel `dst` onto a source pixel in `[0, src)`.
#[inline]
pub(super) fn sample_index(dst: u32, dst_len: u32, src_len: u32) -> u32 {
    if dst_len <= 1 || src_len <= 1 {
        return 0;
    }
    let src = u64::from(dst) * u64::from(src_len) + u64::from(dst_len) / 2;
    (src / u64::from(dst_len)).min(u64::from(src_len - 1)) as u32
}

/// Last span whose start row is `<= src_y`.
fn span_at<'a>(spans: &[(u32, &'a [u8])], src_y: u32) -> Option<(u32, &'a [u8])> {
    let idx = spans.partition_point(|(start, _)| *start <= src_y);
    if idx == 0 { None } else { Some(spans[idx - 1]) }
}

/// Tightly packed RGBA8 row slice for `src_y` within `spans`, if in bounds.
fn span_row<'a>(spans: &[(u32, &'a [u8])], src_y: u32, row_bytes: usize) -> Option<&'a [u8]> {
    let (span_start, bytes) = span_at(spans, src_y)?;
    let local = (src_y - span_start) as usize;
    let rows = bytes.len() / row_bytes;
    (local < rows).then(|| &bytes[local * row_bytes..(local + 1) * row_bytes])
}
