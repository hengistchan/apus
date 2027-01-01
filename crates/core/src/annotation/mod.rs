//! Vector annotation models (Rectangle, Ellipse, Line, Arrow, Freehand Pen,
//! Highlighter, Numbered Step, Blur/Mosaic), undo/redo command stack, inline
//! toolbar placement math, and physical-pixel RGBA8 export compositing.

mod geometry;
mod history;
mod layout;
mod model;
mod raster;

pub use geometry::{
    arrow_head_wings, constrain_shape_end, normalize_logical_rect, nudge_shape,
    point_to_segment_dist_sq, simplify_polyline,
};
pub use history::{AnnotationStack, MAX_UNDO_HISTORY};
pub use layout::{
    LoupeLayout, LoupeQuadrant, ToolbarLayout, ToolbarPlacement, compute_loupe_layout,
    compute_loupe_layout_with_insets, compute_toolbar_layout, compute_toolbar_layout_with_insets,
    compute_toolbar_origin,
};
pub use model::{
    AnnotationHandle, AnnotationShape, AnnotationStyle, AnnotationTool, MosaicDrawMode,
    MosaicStyle, ShapeFillMode, contrasting_ink,
};
pub use raster::{composite_annotations, physical_blur_radius};

#[cfg(test)]
mod tests;
