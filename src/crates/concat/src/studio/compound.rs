// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! Compound clips in the window: several clips made one, the one opened to
//! be edited, and taken apart again. What each does to the project is
//! `concat_doc::commands::compound`'s.

use super::*;

impl Studio {
    /// The clip under `id`, or the selection when it is one of it, made one
    /// compound clip. Clips on locked lanes stay as they are.
    pub(super) fn compound_make(&mut self, id: &str) {
        self.flush_commit();
        let ids = if self.selection.iter().any(|held| held == id) {
            self.selection.clone()
        } else {
            vec![id.to_owned()]
        };
        let items: Vec<ItemId> = ids
            .iter()
            .filter(|id| {
                self.clip(id)
                    .is_some_and(|clip| !self.lane_locked(clip.lane))
            })
            .filter_map(|id| doc_view::parse(id))
            .collect();
        if items.is_empty() {
            return;
        }
        let name = tf("compound.name", &[&self.doc().sequences.len()]);
        self.transition_selected = None;
        self.apply(Command::CompoundClips { items, name });
    }

    /// The clips inside the compound clip under `id`, shown on a tab of
    /// their own. Nothing for any other clip.
    pub fn compound_open(&mut self, id: &str) {
        let Some(sequence) = self.clip(id).and_then(|clip| match &clip.content {
            model::Content::Nest(nest) => Some(nest.sequence),
            _ => None,
        }) else {
            return;
        };
        self.flush_commit();
        self.selection.clear();
        self.transition_selected = None;
        self.apply(Command::SelectTimeline { sequence });
    }

    /// The compound clip under `id` replaced by the clips in it.
    pub fn compound_separate(&mut self, id: &str) {
        let Some(item) = doc_view::parse::<ItemId>(id) else {
            return;
        };
        let open = self
            .clip(id)
            .is_some_and(|clip| self.kind(clip) == Kind::Compound && !self.lane_locked(clip.lane));
        if open {
            self.apply(Command::SeparateCompound { item });
        }
    }
}
