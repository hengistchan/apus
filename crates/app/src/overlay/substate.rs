//! Cohesive internal sub-state structs extracted from [`super::CaptureOverlayView`].
//!
//! Grouping the overlay's 58 flat fields into focused sub-states enforces
//! Metal texture eviction (`#[must_use]` handoffs into [`TextureCache::evict_all`])
//! and monotonic async generation counters (`seq.wrapping_add(1)`) across pooled
//! capture sessions.

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::Instant;

use captr_core::annotation::{
    AnnotationHandle, AnnotationShape, AnnotationStack, AnnotationStyle, AnnotationTool,
    MosaicStyle,
};
use captr_core::coords::{LogicalPoint, LogicalRect, PhysicalPoint};
use captr_core::ocr::OcrLayerState;
use gpui_kit::{RenderImage, Window};

use super::text_edit::ActiveTextEdit;

/// Counters and timers for diagnosing live Mosaic / Blur preview stalls.
///
/// Enable with `RUST_LOG=captr::blur=debug` (per-job lines + 1s summaries);
/// slow jobs (>16 ms) always log at `warn` under the same target.
pub(super) struct BlurPreviewStats {
    pub(super) window_start: Instant,
    pub(super) last_request_at: Option<Instant>,
    pub(super) requested: u32,
    pub(super) throttled: u32,
    pub(super) spawned: u32,
    pub(super) applied: u32,
    pub(super) stale: u32,
    /// Background preview jobs currently running or queued.
    pub(super) in_flight: Arc<AtomicUsize>,
}

impl Default for BlurPreviewStats {
    fn default() -> Self {
        Self {
            window_start: Instant::now(),
            last_request_at: None,
            requested: 0,
            throttled: 0,
            spawned: 0,
            applied: 0,
            stale: 0,
            in_flight: Arc::default(),
        }
    }
}

/// Active drag state when moving a selected annotation or one of its endpoints.
#[derive(Debug, Clone, Copy)]
pub(super) struct AnnotationDrag {
    pub(super) index: usize,
    pub(super) handle: AnnotationHandle,
    pub(super) last_pos: LogicalPoint,
    pub(super) snapshot_taken: bool,
}

/// GPU/Metal texture cache and explicit eviction queue for a single overlay window.
pub(super) struct TextureCache {
    /// Single full-display lossless BGRA8 pixel buffer shared between Metal
    /// rendering, pixel sampling, loupe extraction, and selection export.
    /// Set to `None` while the window is hidden in the reusable overlay pool.
    pub(super) render_image: Option<Arc<RenderImage>>,
    /// Optional GPU-bounded backdrop (`<= 3840px` per edge) used only on 5K/6K
    /// displays so GPUI's Metal Texture Atlas never overflows while `render_image`
    /// keeps 100% lossless full-resolution BGRA8 pixels for export/loupe/OCR.
    pub(super) display_backdrop: Option<Arc<RenderImage>>,
    /// Cached circular loupe texture keyed by `cursor_physical` so identical
    /// pixel positions reuse the texture, and replaced textures are explicitly
    /// evicted via `window.drop_image` (zero Metal Texture Atlas growth).
    pub(super) cached_loupe: Option<(PhysicalPoint, Arc<RenderImage>)>,
    /// Replaced textures queued for explicit `window.drop_image` eviction on
    /// the next paint/clear pass so Metal Texture Atlas memory stays bounded.
    pub(super) retired_images: Vec<Arc<RenderImage>>,
}

impl TextureCache {
    pub(super) fn new(render_image: Arc<RenderImage>) -> Self {
        Self {
            render_image: Some(render_image),
            display_backdrop: None,
            cached_loupe: None,
            retired_images: Vec::new(),
        }
    }

    pub(super) fn frame_bgra_bytes(&self) -> Option<&[u8]> {
        self.render_image.as_ref().and_then(|img| img.as_bytes(0))
    }

    /// Assigns an off-thread pre-bounded GPU backdrop (`<= 3840px`), retiring any
    /// previously installed backdrop so it is dropped from Metal's sprite atlas.
    pub(super) fn set_display_backdrop(&mut self, backdrop: Option<Arc<RenderImage>>) {
        if let Some(old) = std::mem::replace(&mut self.display_backdrop, backdrop) {
            self.retired_images.push(old);
        }
    }

    pub(super) fn retire(&mut self, image: Arc<RenderImage>) {
        self.retired_images.push(image);
    }

    pub(super) fn flush_retired(&mut self, window: &mut Window) {
        for image in self.retired_images.drain(..) {
            let _ = window.drop_image(image);
        }
    }

    /// Drops every active and retired Metal texture owned by this session,
    /// including an optional blur preview image handed off from [`BlurPreviewState::reset`].
    pub(super) fn evict_all(
        &mut self,
        blur_preview: Option<Arc<RenderImage>>,
        window: &mut Window,
    ) {
        if let Some(old) = self.render_image.take() {
            let _ = window.drop_image(old);
        }
        if let Some(old_disp) = self.display_backdrop.take() {
            let _ = window.drop_image(old_disp);
        }
        if let Some(old_blur) = blur_preview {
            let _ = window.drop_image(old_blur);
        }
        if let Some((_, old_loupe)) = self.cached_loupe.take() {
            let _ = window.drop_image(old_loupe);
        }
        self.flush_retired(window);
    }
}

/// Annotation tool, committed stack, cached vector snapshot, draft stroke, and selection state.
pub(super) struct AnnotationState {
    pub(super) active_tool: AnnotationTool,
    pub(super) style: AnnotationStyle,
    pub(super) stack: AnnotationStack,
    /// Cached non-mosaic committed vector shapes (`Arc` pointer-shared with
    /// `AnnotationStack`, zero deep clones when dragging a live draft stroke).
    pub(super) cached_vector_shapes: Arc<[Arc<AnnotationShape>]>,
    pub(super) draft_origin: Option<LogicalPoint>,
    pub(super) draft_brush_points: Vec<LogicalPoint>,
    pub(super) draft_shape: Option<AnnotationShape>,
    pub(super) selected: Option<usize>,
    pub(super) drag: Option<AnnotationDrag>,
    pub(super) hovered_hit: Option<(usize, AnnotationHandle)>,
    pub(super) last_draft_cursor: Option<LogicalPoint>,
    /// True when the most recent tool switch was initiated via single-key shortcut
    /// (`V`/`A`/`R`/...), suppressing subbar entrance animation (`emil-design-eng`).
    pub(super) last_tool_switch_keyboard: bool,
}

impl AnnotationState {
    pub(super) fn new(style: AnnotationStyle) -> Self {
        Self {
            active_tool: AnnotationTool::Select,
            style,
            stack: AnnotationStack::new(),
            cached_vector_shapes: Arc::from([]),
            draft_origin: None,
            draft_brush_points: Vec::new(),
            draft_shape: None,
            selected: None,
            drag: None,
            hovered_hit: None,
            last_draft_cursor: None,
            last_tool_switch_keyboard: false,
        }
    }

    /// Resets per-session annotation data while preserving the user's persisted `style`.
    pub(super) fn reset_session(&mut self) {
        self.active_tool = AnnotationTool::Select;
        self.stack = AnnotationStack::new();
        self.cached_vector_shapes = Arc::from([]);
        self.draft_origin = None;
        self.draft_brush_points.clear();
        self.draft_shape = None;
        self.selected = None;
        self.drag = None;
        self.hovered_hit = None;
        self.last_draft_cursor = None;
        self.last_tool_switch_keyboard = false;
    }

    pub(super) fn is_mosaic_or_blur(shape: &AnnotationShape) -> bool {
        matches!(
            shape,
            AnnotationShape::Mosaic { .. }
                | AnnotationShape::MosaicBrush { .. }
                | AnnotationShape::BlurRect { .. }
                | AnnotationShape::BlurBrush { .. }
        )
    }

    pub(super) fn refresh_vector_shapes_cache(&mut self, editing_index: Option<usize>) {
        let shapes: Vec<Arc<AnnotationShape>> = self
            .stack
            .items()
            .iter()
            .enumerate()
            .filter(|(idx, s)| !Self::is_mosaic_or_blur(s) && editing_index != Some(*idx))
            .map(|(_, s)| Arc::clone(s))
            .collect();
        self.cached_vector_shapes = Arc::from(shapes);
    }

    pub(super) fn numbered_badge_radius(&self) -> f64 {
        if self.style.stroke_width < 2.5 {
            11.0
        } else if self.style.stroke_width < 4.5 {
            13.0
        } else {
            16.0
        }
    }

    pub(super) fn build_brush_shape(&self, points: Vec<LogicalPoint>) -> Option<AnnotationShape> {
        match self.active_tool {
            AnnotationTool::Pen => Some(AnnotationShape::Freehand {
                points,
                color: self.style.color,
                stroke_width: self.style.stroke_width,
            }),
            AnnotationTool::Highlighter => Some(AnnotationShape::Highlighter {
                points,
                color: self.style.color,
                stroke_width: self.style.highlighter_width,
            }),
            AnnotationTool::Mosaic => Some(match self.style.mosaic_style {
                MosaicStyle::Pixelate => AnnotationShape::MosaicBrush {
                    points,
                    block_size: self.style.mosaic_block_size,
                    radius: self.style.brush_radius,
                },
                MosaicStyle::GaussianBlur => AnnotationShape::BlurBrush {
                    points,
                    radius: self.style.brush_radius,
                },
            }),
            _ => None,
        }
    }

    pub(super) fn build_draft(
        &self,
        start: LogicalPoint,
        end: LogicalPoint,
    ) -> Option<AnnotationShape> {
        match self.active_tool {
            AnnotationTool::Select
            | AnnotationTool::Pen
            | AnnotationTool::Highlighter
            | AnnotationTool::Text => None,
            AnnotationTool::Spotlight => {
                let rect = LogicalRect::from_points(start, end);
                (!rect.is_empty()).then_some(AnnotationShape::Spotlight {
                    rect,
                    dim_opacity: self.style.spotlight_dim,
                })
            }
            AnnotationTool::Arrow => Some(AnnotationShape::Arrow {
                start,
                end,
                color: self.style.color,
                stroke_width: self.style.stroke_width,
            }),
            AnnotationTool::Line => Some(AnnotationShape::Line {
                start,
                end,
                color: self.style.color,
                stroke_width: self.style.stroke_width,
            }),
            AnnotationTool::Rectangle => {
                let rect = LogicalRect::from_points(start, end);
                (!rect.is_empty()).then_some(AnnotationShape::Rectangle {
                    rect,
                    color: self.style.color,
                    stroke_width: self.style.stroke_width,
                    fill_mode: self.style.fill_mode,
                })
            }
            AnnotationTool::Ellipse => {
                let rect = LogicalRect::from_points(start, end);
                (!rect.is_empty()).then_some(AnnotationShape::Ellipse {
                    rect,
                    color: self.style.color,
                    stroke_width: self.style.stroke_width,
                    fill_mode: self.style.fill_mode,
                })
            }
            AnnotationTool::Numbered => {
                let radius = self.numbered_badge_radius();
                let dist = ((end.x - start.x).powi(2) + (end.y - start.y).powi(2)).sqrt();
                let target = (dist >= radius + 6.0).then_some(end);
                Some(AnnotationShape::Numbered {
                    center: start,
                    target,
                    number: self.stack.next_number(),
                    color: self.style.color,
                    radius,
                })
            }
            AnnotationTool::Mosaic => {
                let rect = LogicalRect::from_points(start, end);
                if rect.is_empty() {
                    None
                } else {
                    match self.style.mosaic_style {
                        MosaicStyle::Pixelate => Some(AnnotationShape::Mosaic {
                            rect,
                            block_size: self.style.mosaic_block_size,
                        }),
                        MosaicStyle::GaussianBlur => Some(AnnotationShape::BlurRect {
                            rect,
                            blur_radius: self.style.mosaic_block_size,
                        }),
                    }
                }
            }
        }
    }
}

/// Inline text annotation editing state and macOS IME activation flag.
#[derive(Default)]
pub(super) struct TextEditState {
    pub(super) active: Option<ActiveTextEdit>,
    pub(super) input_mode_active: bool,
}

impl TextEditState {
    pub(super) fn editing_index(&self) -> Option<usize> {
        self.active.as_ref().and_then(|e| e.editing_index)
    }
}

/// Asynchronous Mosaic / Gaussian Blur preview cache, coalescing flags, and diagnostics.
#[derive(Default)]
pub(super) struct BlurPreviewState {
    pub(super) preview: Option<(LogicalRect, Arc<RenderImage>)>,
    pub(super) seq: u64,
    pub(super) last_at: Option<Instant>,
    pub(super) running: bool,
    pub(super) pending: bool,
    pub(super) pending_force: bool,
    /// Diagnostics for live Mosaic / Blur preview (see `captr::blur` log target).
    pub(super) stats: BlurPreviewStats,
}

impl BlurPreviewState {
    /// Invalidates in-flight blur jobs and returns any currently painted preview
    /// texture so the caller can retire it via [`TextureCache::retire`].
    #[must_use]
    pub(super) fn retire(&mut self) -> Option<Arc<RenderImage>> {
        self.seq = self.seq.wrapping_add(1);
        self.pending = false;
        self.pending_force = false;
        self.preview.take().map(|(_, img)| img)
    }

    /// Resets per-session blur preview state while monotonically advancing `seq`
    /// and preserving `stats.in_flight` (cloned into background tasks).
    #[must_use]
    pub(super) fn reset(&mut self) -> Option<Arc<RenderImage>> {
        self.seq = self.seq.wrapping_add(1);
        self.last_at = None;
        self.running = false;
        self.pending = false;
        self.pending_force = false;
        self.preview.take().map(|(_, img)| img)
    }
}

/// Live Text / OCR overlay state and monotonic async cancellation sequence.
#[derive(Default)]
pub(super) struct OcrOverlayState {
    pub(super) active: bool,
    pub(super) loading: bool,
    pub(super) seq: u64,
    pub(super) layer: Option<Arc<OcrLayerState>>,
}

impl OcrOverlayState {
    /// Resets OCR state for a fresh pooled session while monotonically advancing `seq`.
    pub(super) fn reset(&mut self) {
        self.active = false;
        self.loading = false;
        self.seq = self.seq.wrapping_add(1);
        self.layer = None;
    }
}

/// Background Accessibility (AX) UI-element hover probe throttling and cache state.
pub(super) struct UiProbeState {
    pub(super) enabled: bool,
    pub(super) last_probe: Option<Instant>,
    pub(super) last_window_id: Option<u32>,
    pub(super) last_pos: Option<LogicalPoint>,
    pub(super) cached_rect: Option<LogicalRect>,
    pub(super) in_flight: bool,
    pub(super) seq: u64,
}

impl UiProbeState {
    pub(super) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            last_probe: None,
            last_window_id: None,
            last_pos: None,
            cached_rect: None,
            in_flight: false,
            seq: 0,
        }
    }

    /// Resets per-session probe caches while preserving `enabled` and advancing `seq`.
    pub(super) fn reset(&mut self) {
        self.last_probe = None;
        self.last_window_id = None;
        self.last_pos = None;
        self.cached_rect = None;
        self.in_flight = false;
        self.seq = self.seq.wrapping_add(1);
    }
}
