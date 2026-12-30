// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! Compound clips: several clips made one, opened to be edited and taken
//! apart again.
//!
//! A compound clip is an item that nests a sequence. The clips it was made
//! of are on that sequence, on lanes like those they came from, so what is
//! edited inside shows wherever the compound clip is placed.
//!
//! Nothing downstream needs to know: [`unfold`] gives a model in which the
//! compound clips showing are the clips inside them, on lanes of their own
//! just above the one the compound clip is on. The renderer, the mixer and
//! the title painter read that.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use crate::id::{RawId, TypedId, Writer};
use crate::model::{
    Animated, Content, Item, ItemId, Lane, LaneId, Model, Nest, OrderKey, Sequence, SequenceId,
    TimeMap,
};
use crate::time::{Tick, TickLen, rescale};

use super::excerpt::cut_to;
use super::place::{Stack, is_free, lanes};
use super::speed::{map_of, rescale_keys, source_at, speed_from_decimal, with_in_point};
use super::{CommandError, Ed, refuse};

/// The writer of the ids [`unfold`] gives: one no document mints under.
const UNFOLDED: Writer = Writer(u16::MAX);

/// A clip inside a compound clip, as the compound clip's own lane shows it.
struct Inside {
    /// The place of its lane in the nested sequence, from the bottom.
    row: usize,
    /// The clip it is.
    was: ItemId,
    /// The clip, cut to what the compound clip shows and placed where that
    /// is. Its lane is still the nested one.
    item: Item,
}

/// What a compound clip shows, clip by clip, from the lowest lane.
fn inside(m: &Model, compound: &Item) -> Vec<Inside> {
    let Content::Nest(nest) = &compound.content else {
        return Vec::new();
    };
    let ends = (
        nest.time.source_of(compound.offset),
        nest.time.source_of(compound.offset + compound.len),
    );
    let (Some(a), Some(b)) = ends else {
        return Vec::new();
    };
    let (from, to) = (a.min(b), a.max(b));
    let (source, shown) = ((to - from).get(), compound.len.get());
    if source <= 0 {
        return Vec::new();
    }
    let place = |t: Tick| {
        let into = (t - from).get();
        let into = rescale(into, shown, source).unwrap_or(into);
        Tick::new(compound.start.get() + into)
    };
    let mut out = Vec::new();
    for (row, lane) in lanes(m, nest.sequence).into_iter().enumerate() {
        for (was, start, end) in m.items.index().on_lane(lane) {
            if start >= to || end <= from {
                continue;
            }
            let Some(mut item) = m.items.get(was).map(|item| (**item).clone()) else {
                continue;
            };
            // The transition it comes in with stays when it opens the whole
            // sequence: what it comes out of is before the compound clip.
            let opening = start == from && from == Tick::ZERO;
            let cut_in = item.cut_in.clone().filter(|_| opening);
            if !cut_to(&mut item, from, to) {
                continue;
            }
            item.cut_in = item.cut_in.or(cut_in);
            if start <= from && row == 0 && compound.cut_in.is_some() {
                item.cut_in.clone_from(&compound.cut_in);
            }
            let (start, end) = (place(item.start), place(item.start + item.len));
            let Some(len) = (end - start).to_len() else {
                continue;
            };
            if len != item.len {
                pace(&mut item, len, source as f64 / shown as f64);
            }
            item.start = start;
            let volume = &compound.sound.volume;
            if !volume.is_keyed() {
                louder(&mut item.sound.volume, volume.value);
            }
            item.sound.muted |= compound.sound.muted;
            out.push(Inside { row, was, item });
        }
    }
    out
}

/// Plays an item `by` times as fast, over `len`.
fn pace(item: &mut Item, len: TickLen, by: f64) {
    let quicker = map_of(item).and_then(|map| {
        let source = source_at(map, item.offset)?;
        let own = match map {
            TimeMap::Linear { speed, .. } => speed.display(),
            _ => {
                let end = source_at(map, item.offset + item.len)?;
                (end - source).get() as f64 / item.len.get() as f64
            }
        };
        let map = TimeMap::Linear {
            src_in: source,
            speed: speed_from_decimal(own * by)?,
        };
        with_in_point(&map, item.offset, source)
    });
    if let Some(map) = quicker {
        match &mut item.content {
            Content::Media(cut) => cut.time = map,
            Content::Nest(nest) => nest.time = map,
            _ => {}
        }
    }
    rescale_keys(item, item.len, len);
    item.len = len;
}

/// Turns a volume and its keys up by `by`.
fn louder(volume: &mut Animated<f64>, by: f64) {
    volume.value *= by;
    for key in &mut volume.keys {
        key.value *= by;
    }
}

/// Gives an item what the lane it was on did to it, for a lane it shares.
/// Whether anything of it is left.
fn as_on(item: &mut Item, lane: &Lane) -> bool {
    item.sound.muted |= lane.muted;
    if lane.visible {
        return true;
    }
    match &item.content {
        Content::Layer | Content::Transition(_) => return false,
        Content::SoundLayer => {}
        _ => item.picture.opacity = Animated::fixed(0.0),
    }
    true
}

/// A model with the compound clips of the sequence showing opened up.
pub struct Unfolded<'a> {
    /// The model: the one given, when it shows no compound clip.
    pub model: Cow<'a, Model>,
    /// The compound clip of the model given each clip in it came from.
    pub from: BTreeMap<ItemId, ItemId>,
}

impl Unfolded<'_> {
    /// The item of the model given that an item of this one is, or is
    /// inside of.
    pub fn origin(&self, item: ItemId) -> ItemId {
        self.from.get(&item).copied().unwrap_or(item)
    }
}

/// The model with every compound clip of the sequence showing replaced by
/// the clips inside it, however deep: for whatever draws or plays it. It is
/// not a document to edit, and the ids of the clips it opens up are its own.
pub fn unfold(model: &Model) -> Unfolded<'_> {
    match model.view.showing {
        Some(sequence) => unfold_sequence(model, sequence),
        None => Unfolded {
            model: Cow::Borrowed(model),
            from: BTreeMap::new(),
        },
    }
}

/// [`unfold`], of a sequence that may not be the one showing.
pub fn unfold_sequence(model: &Model, sequence: SequenceId) -> Unfolded<'_> {
    let mut out = Unfolded {
        model: Cow::Borrowed(model),
        from: BTreeMap::new(),
    };
    let mut ids = 0;
    // The clips inside a compound clip land above it, so one pass over the
    // lanes, those it adds included, opens the ones inside others too.
    let mut at = 0;
    while let Some(lane) = lanes(&out.model, sequence).get(at).copied() {
        let found: Vec<(ItemId, Item)> = compounds_on(&out.model, lane);
        if found.is_empty() {
            at += 1;
            continue;
        }
        let model = out.model.to_mut();
        // The lanes this one opens up into, itself first.
        let mut rows = vec![lane];
        for (id, compound) in found {
            let origin = out.from.remove(&id).unwrap_or(id);
            let clips = inside(model, &compound);
            if model.items.remove(id).is_err() {
                continue;
            }
            for Inside { row, mut item, .. } in clips {
                let Some(was) = model.lanes.get(item.lane).cloned() else {
                    continue;
                };
                if !as_on(&mut item, &was) {
                    continue;
                }
                while rows.len() <= row {
                    let below = rows[rows.len() - 1];
                    let Some(lane) = lane_above(model, sequence, below, &mut ids) else {
                        return out;
                    };
                    rows.push(lane);
                }
                item.lane = rows[row];
                item.link = None;
                item.heard = None;
                item.unheard.clear();
                let Some(new) = next_id::<ItemId>(&mut ids) else {
                    return out;
                };
                if model.items.insert(new, item).is_ok() {
                    out.from.insert(new, origin);
                }
            }
        }
    }
    out
}

/// The compound clips on a lane.
fn compounds_on(m: &Model, lane: LaneId) -> Vec<(ItemId, Item)> {
    m.items
        .index()
        .on_lane(lane)
        .filter_map(|(id, _, _)| Some((id, m.items.get(id)?)))
        .filter(|(_, item)| item.nests().is_some())
        .map(|(id, item)| (id, (**item).clone()))
        .collect()
}

/// An id no document has.
fn next_id<I: TypedId>(ids: &mut u64) -> Option<I> {
    *ids += 1;
    RawId::from_parts(UNFOLDED, *ids).map(I::from_raw)
}

/// A lane like `below`, just above it.
fn lane_above(
    m: &mut Model,
    sequence: SequenceId,
    below: LaneId,
    ids: &mut u64,
) -> Option<LaneId> {
    let keys: Vec<(LaneId, OrderKey)> = m
        .lanes
        .index()
        .of(sequence)
        .map(|(id, key)| (id, key.clone()))
        .collect();
    let at = keys.iter().position(|(id, _)| *id == below)?;
    let order = OrderKey::between(Some(&keys[at].1), keys.get(at + 1).map(|(_, key)| key))?;
    let mut lane = (**m.lanes.get(below)?).clone();
    lane.order = order;
    lane.captions = None;
    let id = next_id(ids)?;
    m.lanes.insert(id, lane).ok()?;
    Some(id)
}

impl Ed<'_> {
    /// `compoundClips`.
    pub(crate) fn compound(&mut self, items: &[ItemId], name: &str) -> Result<(), CommandError> {
        let mut taken: BTreeSet<ItemId> = BTreeSet::new();
        for id in items {
            self.item(*id)?;
            taken.insert(*id);
        }
        // A picture and the sound taken off it go together.
        let mut next: Vec<ItemId> = taken.iter().copied().collect();
        while let Some(id) = next.pop() {
            let to = self.item(id)?.link.as_ref().map(|link| link.to);
            let tied: Vec<ItemId> = self.d.items.index().tied_to(id).chain(to).collect();
            next.extend(tied.into_iter().filter(|id| taken.insert(*id)));
        }
        let taken: Vec<ItemId> = taken.into_iter().collect();
        let mut homes = self.sequences_of(&taken).into_iter();
        let (Some(home), None) = (homes.next(), homes.next()) else {
            return refuse("A compound clip is made of clips on one timeline.");
        };
        let mut held = Vec::with_capacity(taken.len());
        for id in &taken {
            held.push(self.item(*id)?);
        }
        let from = held.iter().map(|item| item.start).min();
        let to = held.iter().map(|item| item.start + item.len).max();
        let Some((from, len)) = from.zip(to).and_then(|(a, b)| Some((a, (b - a).to_len()?))) else {
            return refuse("There is nothing to make a compound clip of.");
        };
        let Some(parent) = self.d.sequences.get(home).cloned() else {
            return refuse("That timeline is not there any more.");
        };

        let name = match name.trim() {
            "" => "Compound clip",
            name => name,
        };
        let mut sequence = Sequence::new(name, parent.frame.clone());
        sequence.background = parent.background.clone();
        sequence.linkage = parent.linkage;
        let new: SequenceId = self.mint()?;
        self.d.sequences.insert(new, sequence)?;

        // A lane inside for each one a clip was on, as it was.
        let used: Vec<LaneId> = lanes(self.d, home)
            .into_iter()
            .filter(|lane| held.iter().any(|item| item.lane == *lane))
            .collect();
        let mut to_lane: BTreeMap<LaneId, LaneId> = BTreeMap::new();
        for lane in &used {
            let into = self.new_lane(new, Stack::Top)?;
            if let Some(was) = self.d.lanes.get(*lane).cloned() {
                self.d.lanes.update(into, |lane| {
                    lane.visible = was.visible;
                    lane.muted = was.muted;
                    lane.captions.clone_from(&was.captions);
                })?;
            }
            to_lane.insert(*lane, into);
        }
        // A caption stays tied to the clip it was heard in only beside it.
        for id in &taken {
            let left: Vec<ItemId> = self
                .d
                .items
                .index()
                .heard_in(*id)
                .filter(|caption| taken.binary_search(caption).is_err())
                .collect();
            for caption in left {
                self.update(caption, |item| item.heard = None)?;
            }
        }
        for (id, item) in taken.iter().zip(&held) {
            let Some(lane) = to_lane.get(&item.lane).copied() else {
                continue;
            };
            let apart = item
                .heard
                .as_ref()
                .is_some_and(|heard| taken.binary_search(&heard.clip).is_err());
            self.update(*id, |item| {
                item.lane = lane;
                item.start = Tick::ZERO + (item.start - from);
                if apart {
                    item.heard = None;
                }
            })?;
        }

        let lane = self.free_from(used[0], from, len, &[])?;
        // What its lanes did is done inside: on a lane hidden or muted, the
        // compound clip is once more.
        let mut compound = Item::new(
            lane,
            from,
            len,
            Content::Nest(Nest {
                sequence: new,
                time: TimeMap::default(),
            }),
        );
        name.clone_into(&mut compound.name);
        let made = self.insert_item(compound)?;
        self.sweep_transitions(home)?;
        self.sweep_transitions(new)?;
        self.out.created = Some(made.any());
        self.out.selection = Some(vec![made]);
        Ok(())
    }

    /// `separateCompound`.
    pub(crate) fn separate_compound(&mut self, id: ItemId) -> Result<(), CommandError> {
        let compound = self.item(id)?;
        let Some(nested) = compound.nests() else {
            return refuse("Only a compound clip can be taken apart.");
        };
        let home = self.sequence_of(compound.lane)?;
        let clips = inside(self.d, &compound);
        self.take_out(id)?;

        let mut copies: BTreeMap<ItemId, ItemId> = BTreeMap::new();
        let mut below: Option<LaneId> = None;
        let mut clips = clips.into_iter().peekable();
        while let Some(row) = clips.peek().map(|clip| clip.row) {
            let mut on = Vec::new();
            while let Some(clip) = clips.next_if(|clip| clip.row == row) {
                on.push(clip);
            }
            let lane = self.lane_free_of(home, compound.lane, below, &on)?;
            below = Some(lane);
            for Inside { was, item, .. } in on {
                let mut piece = self.copy_of(&item)?;
                piece.lane = lane;
                piece.link = None;
                copies.insert(was, self.insert_item(piece)?);
            }
        }
        for (was, now) in &copies {
            let item = self.item(*was)?;
            let link = item.link.clone().and_then(|mut link| {
                link.to = *copies.get(&link.to)?;
                Some(link)
            });
            let heard = item.heard.and_then(|mut heard| {
                heard.clip = *copies.get(&heard.clip)?;
                Some(heard)
            });
            if link.is_some() || heard.is_some() {
                self.update(*now, |item| {
                    item.link = link;
                    item.heard = heard;
                })?;
            }
        }
        self.drop_compound(nested)?;
        self.sweep_transitions(home)?;
        self.out.selection = Some(copies.into_values().collect());
        Ok(())
    }

    /// The first lane above `below` free for all of `clips`, or a new one
    /// just above it. With none below, `first`, where they fit.
    fn lane_free_of(
        &mut self,
        home: SequenceId,
        first: LaneId,
        below: Option<LaneId>,
        clips: &[Inside],
    ) -> Result<LaneId, CommandError> {
        let all = lanes(self.d, home);
        let from = match below {
            Some(below) => all.iter().position(|lane| *lane == below).map(|at| at + 1),
            None => all.iter().position(|lane| *lane == first),
        };
        let free = all.iter().skip(from.unwrap_or(0)).find(|lane| {
            clips
                .iter()
                .all(|clip| is_free(self.d, **lane, clip.item.start, clip.item.len, &[]))
        });
        match free {
            Some(lane) => Ok(*lane),
            None => self.new_lane(home, Stack::Above(below.unwrap_or(first))),
        }
    }

    /// Takes the sequence of a compound clip out of the project once no
    /// clip places it and no tab shows it, and those only it placed.
    fn drop_compound(&mut self, sequence: SequenceId) -> Result<(), CommandError> {
        let mut next = vec![sequence];
        while let Some(sequence) = next.pop() {
            if !self.d.sequences.contains(sequence)
                || self.d.sequences.len() <= 1
                || self.d.view.tabs.contains(&sequence)
                || self.d.view.showing == Some(sequence)
                || self.d.items.index().nesting(sequence).next().is_some()
            {
                continue;
            }
            for lane in lanes(self.d, sequence) {
                next.extend(
                    compounds_on(self.d, lane)
                        .iter()
                        .filter_map(|(_, item)| item.nests()),
                );
            }
            self.remove_timeline(sequence)?;
        }
        Ok(())
    }

    /// Takes out the sequences of the compound clips this command removed,
    /// the last of each.
    pub(crate) fn sweep_compounds(&mut self) -> Result<(), CommandError> {
        let gone: BTreeSet<SequenceId> = self
            .d
            .changes()
            .items
            .removed
            .iter()
            .filter_map(|(_, item)| item.nests())
            .collect();
        for sequence in gone {
            self.drop_compound(sequence)?;
        }
        Ok(())
    }
}
