//! Structurally shared, bounded undo/redo history for committed annotations.

use std::collections::VecDeque;
use std::sync::Arc;

use super::model::{AnnotationHandle, AnnotationShape};
use crate::coords::LogicalPoint;

/// Maximum number of undo states retained in memory per capture session.
pub const MAX_UNDO_HISTORY: usize = 100;

/// Structurally shared, bounded undo/redo stack for committed vector & blur
/// annotations.
///
/// Each committed shape is wrapped in an [`Arc`], so taking a snapshot only
/// clones pointer handles (`O(M)` refcount bumps) instead of deep-cloning
/// untouched polylines or text buffers. In-place edits via [`Self::get_mut`]
/// use [`Arc::make_mut`] to copy only the single modified shape.
#[derive(Debug, Clone, Default)]
pub struct AnnotationStack {
    committed: Vec<Arc<AnnotationShape>>,
    undo_stack: VecDeque<Vec<Arc<AnnotationShape>>>,
    redo_stack: Vec<Vec<Arc<AnnotationShape>>>,
}

impl AnnotationStack {
    /// Creates an empty annotation stack.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Saves a structurally shared snapshot of the current annotations prior
    /// to an in-place edit, evicting the oldest snapshot if the undo limit is
    /// reached.
    pub fn snapshot_for_edit(&mut self) {
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(self.committed.clone());
        self.redo_stack.clear();
    }

    /// Commits a new annotation and clears any redo history.
    pub fn push(&mut self, shape: AnnotationShape) {
        self.snapshot_for_edit();
        self.committed.push(Arc::new(shape));
    }

    /// Returns a reference to the annotation at `index`, if present.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&AnnotationShape> {
        self.committed.get(index).map(Arc::as_ref)
    }

    /// Returns a mutable reference to the annotation at `index`, cloning only
    /// that single shape if it is shared with an undo snapshot.
    #[must_use]
    pub fn get_mut(&mut self, index: usize) -> Option<&mut AnnotationShape> {
        self.committed.get_mut(index).map(Arc::make_mut)
    }

    /// Updates `dim_opacity` on all committed [`AnnotationShape::Spotlight`]
    /// shapes, recording an undo snapshot if any spotlight exists.
    pub fn set_all_spotlight_dim(&mut self, dim: f64) -> bool {
        let clamped = dim.clamp(0.15, 0.85);
        let has_spotlight = self
            .committed
            .iter()
            .any(|s| matches!(s.as_ref(), AnnotationShape::Spotlight { .. }));
        if !has_spotlight {
            return false;
        }
        self.snapshot_for_edit();
        for shape in &mut self.committed {
            if matches!(shape.as_ref(), AnnotationShape::Spotlight { .. }) {
                Arc::make_mut(shape).set_spotlight_dim(clamped);
            }
        }
        true
    }

    /// Removes the annotation at `index`, recording an undo snapshot.
    pub fn remove(&mut self, index: usize) -> Option<AnnotationShape> {
        if index >= self.committed.len() {
            return None;
        }
        self.snapshot_for_edit();
        let removed = self.committed.remove(index);
        Some(Arc::unwrap_or_clone(removed))
    }

    /// Hit-tests committed annotations from top-most (last drawn) to bottom-most.
    #[must_use]
    pub fn hit_test(&self, pt: LogicalPoint, tolerance: f64) -> Option<(usize, AnnotationHandle)> {
        for (idx, shape) in self.committed.iter().enumerate().rev() {
            if let Some(handle) = shape.hit_test(pt, tolerance) {
                return Some((idx, handle));
            }
        }
        None
    }

    /// Undoes the most recent annotation or edit, returning `true` if state changed.
    pub fn undo(&mut self) -> bool {
        if let Some(prev) = self.undo_stack.pop_back() {
            let current = std::mem::replace(&mut self.committed, prev);
            self.redo_stack.push(current);
            true
        } else {
            false
        }
    }

    /// Redoes the most recently undone annotation or edit, returning `true` if state changed.
    pub fn redo(&mut self) -> bool {
        if let Some(next) = self.redo_stack.pop() {
            let current = std::mem::replace(&mut self.committed, next);
            if self.undo_stack.len() >= MAX_UNDO_HISTORY {
                self.undo_stack.pop_front();
            }
            self.undo_stack.push_back(current);
            true
        } else {
            false
        }
    }

    /// Returns `true` if at least one annotation or edit can be undone.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    /// Returns `true` if at least one undone annotation or edit can be redone.
    #[must_use]
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Returns a structurally shared snapshot of active annotations for
    /// background export/OCR (cloning only `Arc` handles, zero deep copies).
    #[must_use]
    pub fn shared_items(&self) -> Vec<Arc<AnnotationShape>> {
        self.committed.clone()
    }

    /// Returns all currently active annotations as shared handles in draw order.
    #[must_use]
    pub fn items(&self) -> &[Arc<AnnotationShape>] {
        &self.committed
    }

    /// Iterates over all currently active annotations in draw order.
    pub fn iter(&self) -> impl Iterator<Item = &AnnotationShape> {
        self.committed.iter().map(Arc::as_ref)
    }

    /// Clears all annotations and undo/redo history.
    pub fn clear(&mut self) {
        self.committed.clear();
        self.undo_stack.clear();
        self.redo_stack.clear();
    }

    /// Returns the next auto-incrementing step number (`1 + max existing`).
    #[must_use]
    pub fn next_number(&self) -> u32 {
        self.committed
            .iter()
            .filter_map(|shape| match shape.as_ref() {
                AnnotationShape::Numbered { number, .. } => Some(*number),
                _ => None,
            })
            .max()
            .map_or(1, |n| n.saturating_add(1))
    }
}
