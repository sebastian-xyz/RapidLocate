//! What the user changed in step 2, as undoable edits.
//!
//! Every edit stores the values before and after, so undo and redo restore exactly what was
//! there – including "no manual position" – without re-running anything.

use std::collections::BTreeMap;

use crate::clock::{ClockShifts, ShiftScope};
use crate::model::{Assignment, PhotoId};

/// The editable state: positions set by hand and the camera clock shifts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Document {
    pub overrides: BTreeMap<PhotoId, Assignment>,
    pub clock: ClockShifts,
}

#[derive(Debug, Clone, PartialEq)]
enum Edit {
    Positions(Vec<(PhotoId, Option<Assignment>, Option<Assignment>)>),
    Shift {
        scope: ShiftScope,
        before: Option<i32>,
        after: Option<i32>,
    },
}

/// Undo and redo stacks. A new edit clears the redo stack.
#[derive(Debug, Clone, Default)]
pub struct History {
    undo: Vec<Edit>,
    redo: Vec<Edit>,
}

/// How many steps can be undone; older ones are dropped.
const LIMIT: usize = 200;

impl History {
    /// Sets (or with `None` removes) the manual position of `ids`. Unchanged photos are left
    /// out; an edit that changes nothing is not recorded.
    pub fn set_positions(&mut self, doc: &mut Document, ids: &[PhotoId], to: Option<Assignment>) {
        let changes: Vec<_> = ids
            .iter()
            .filter_map(|id| {
                let before = doc.overrides.get(id).copied();
                (before != to).then(|| (id.clone(), before, to))
            })
            .collect();
        if !changes.is_empty() {
            self.push(doc, Edit::Positions(changes));
        }
    }

    /// Sets the clock shift of `scope`; `None` lets it follow its parent scope again.
    pub fn set_shift(&mut self, doc: &mut Document, scope: ShiftScope, shift_s: Option<i32>) {
        let before = doc.clock.get(&scope);
        let mut after = doc.clock.clone();
        after.set(scope.clone(), shift_s);
        let after = after.get(&scope);
        if before != after {
            self.push(
                doc,
                Edit::Shift {
                    scope,
                    before,
                    after,
                },
            );
        }
    }

    pub fn undo(&mut self, doc: &mut Document) -> bool {
        let Some(edit) = self.undo.pop() else {
            return false;
        };
        apply(doc, &edit, false);
        self.redo.push(edit);
        true
    }

    pub fn redo(&mut self, doc: &mut Document) -> bool {
        let Some(edit) = self.redo.pop() else {
            return false;
        };
        apply(doc, &edit, true);
        self.undo.push(edit);
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    fn push(&mut self, doc: &mut Document, edit: Edit) {
        apply(doc, &edit, true);
        self.undo.push(edit);
        if self.undo.len() > LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
    }
}

fn apply(doc: &mut Document, edit: &Edit, forward: bool) {
    match edit {
        Edit::Positions(changes) => {
            for (id, before, after) in changes {
                match if forward { after } else { before } {
                    Some(a) => doc.overrides.insert(id.clone(), *a),
                    None => doc.overrides.remove(id),
                };
            }
        }
        Edit::Shift {
            scope,
            before,
            after,
        } => doc
            .clock
            .set(scope.clone(), if forward { *after } else { *before }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Confidence, GeoPoint, Origin};

    fn at(lat: f64) -> Assignment {
        Assignment {
            pos: GeoPoint::new(lat, 1.0, None).unwrap(),
            origin: Origin::Manual,
            confidence: Confidence::High,
        }
    }

    fn ids(names: &[&str]) -> Vec<PhotoId> {
        names.iter().map(|n| PhotoId((*n).into())).collect()
    }

    #[test]
    fn undo_and_redo_restore_exactly() {
        let (mut doc, mut h) = (Document::default(), History::default());
        h.set_positions(&mut doc, &ids(&["a", "b"]), Some(at(10.0)));
        h.set_positions(&mut doc, &ids(&["b"]), Some(at(20.0)));
        h.set_shift(&mut doc, ShiftScope::All, Some(37));
        assert_eq!(doc.overrides[&PhotoId("b".into())].pos.lat, 20.0);

        assert!(h.undo(&mut doc));
        assert_eq!(doc.clock.effective(&ShiftScope::All), 0);
        assert!(h.undo(&mut doc));
        assert_eq!(doc.overrides[&PhotoId("b".into())].pos.lat, 10.0);
        assert!(h.undo(&mut doc));
        assert!(
            doc.overrides.is_empty(),
            "back to no manual position at all"
        );
        assert!(!h.undo(&mut doc));

        assert!(h.redo(&mut doc) && h.redo(&mut doc) && h.redo(&mut doc));
        assert_eq!(
            (
                doc.overrides[&PhotoId("b".into())].pos.lat,
                doc.clock.effective(&ShiftScope::All)
            ),
            (20.0, 37)
        );
        assert!(!h.can_redo());
    }

    #[test]
    fn a_new_edit_drops_redo_and_no_ops_are_not_recorded() {
        let (mut doc, mut h) = (Document::default(), History::default());
        h.set_positions(&mut doc, &ids(&["a"]), Some(at(10.0)));
        h.undo(&mut doc);
        h.set_shift(&mut doc, ShiftScope::All, Some(5));
        assert!(!h.can_redo());
        h.set_shift(&mut doc, ShiftScope::All, Some(5));
        h.set_positions(&mut doc, &ids(&["x"]), None);
        h.undo(&mut doc);
        assert!(!h.can_undo(), "only the real change was recorded");
    }

    #[test]
    fn a_scoped_shift_undoes_back_to_following_its_parent() {
        let camera = crate::model::CameraId::new(Some("Make"), Some("A"), None).unwrap();
        let scope = ShiftScope::Camera { camera };
        let (mut doc, mut h) = (Document::default(), History::default());
        h.set_shift(&mut doc, ShiftScope::All, Some(20));
        h.set_shift(&mut doc, scope.clone(), Some(-40));
        h.set_shift(&mut doc, scope.clone(), None);
        assert_eq!(doc.clock.effective(&scope), 20);
        h.undo(&mut doc);
        assert_eq!(doc.clock.effective(&scope), -40);
        h.undo(&mut doc);
        assert_eq!(doc.clock.get(&scope), None);
        assert_eq!(doc.clock.effective(&scope), 20);
        h.set_shift(&mut doc, scope.clone(), None);
        assert!(h.can_redo(), "clearing what is not set is no edit");
    }
}
