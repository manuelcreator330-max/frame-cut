// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! Compound clips: made of clips, opened up for whatever draws them, and
//! taken apart into what they were made of.

use concat_doc::commands::compound::unfold;
use concat_doc::commands::{Command, CommandError, LaneFlag, made};
use concat_doc::model::{
    Content, Item, ItemId, LaneId, Media, MediaId, MediaKind, Model, SequenceId, Size, Title,
};
use concat_doc::{Document, TICKS_PER_SECOND, Tick, TickLen};

struct Bench(Document<Model>);

/// A clip as it plays: its file or `None`, its lane from the bottom, its
/// start, length and place in the source, in hundredths of a second.
type Plays = (Option<MediaId>, usize, i64, i64, i64);

fn hundredths(ticks: i64) -> i64 {
    (ticks as f64 * 100.0 / TICKS_PER_SECOND as f64).round() as i64
}

fn secs(s: f64) -> Tick {
    Tick::new((s * TICKS_PER_SECOND as f64).round() as i64)
}

fn len(s: f64) -> TickLen {
    TickLen::new(secs(s).get()).unwrap()
}

fn plays(m: &Model, sequence: SequenceId) -> Vec<Plays> {
    let mut out = Vec::new();
    for (row, (lane, _)) in m.lanes.index().of(sequence).enumerate() {
        for (id, _, _) in m.items.index().on_lane(lane) {
            let item = m.items.get(id).unwrap();
            let (media, source) = match &item.content {
                Content::Media(cut) => (
                    Some(cut.media),
                    cut.time.source_of(item.offset).unwrap().get(),
                ),
                _ => (None, item.offset.get()),
            };
            out.push((
                media,
                row,
                hundredths(item.start.get()),
                hundredths(item.len.get()),
                hundredths(source),
            ));
        }
    }
    out
}

impl Bench {
    fn new() -> Bench {
        let mut bench = Bench(Document::new());
        bench.run(Command::AddTimeline);
        bench
    }

    fn run(&mut self, command: Command) -> Option<concat_doc::AnyId> {
        self.attempt(command).unwrap()
    }

    fn attempt(&mut self, command: Command) -> Result<Option<concat_doc::AnyId>, CommandError> {
        let (after, applied) = made(&self.0, &command)?;
        self.0 = after;
        Ok(applied.created)
    }

    fn m(&self) -> &Model {
        self.0.tables()
    }

    fn showing(&self) -> SequenceId {
        self.m().view.showing.unwrap()
    }

    fn lane(&self, row: usize) -> LaneId {
        let (id, _) = self.m().lanes.index().of(self.showing()).nth(row).unwrap();
        id
    }

    fn video(&mut self, name: &str) -> MediaId {
        let media = Media {
            path: name.to_owned(),
            name: name.to_owned(),
            kind: MediaKind::Video,
            length: Some(len(60.0)),
            size: Size::new(1920, 1080),
            has_sound: true,
            ..Media::default()
        };
        self.run(Command::AddMedia { media })
            .unwrap()
            .typed()
            .unwrap()
    }

    /// A clip of `media` on a lane, showing it from `from`.
    fn put(&mut self, media: MediaId, row: usize, start: f64, long: f64, from: f64) -> ItemId {
        let lane = self.lane(row);
        let mut item = Item::new(
            lane,
            secs(start),
            len(long),
            Content::Media(concat_doc::model::MediaCut::whole(media)),
        );
        item.offset = secs(from);
        self.insert(item)
    }

    fn insert(&mut self, item: Item) -> ItemId {
        let mut draft = self.0.begin("Put", concat_doc::Origin(0));
        let id = draft.mint().unwrap();
        draft.items.insert(id, item).unwrap();
        self.0 = draft.commit().unwrap().into_document();
        id
    }

    fn compound(&mut self, items: &[ItemId]) -> ItemId {
        self.run(Command::CompoundClips {
            items: items.to_vec(),
            name: "Intro".into(),
        })
        .unwrap()
        .typed()
        .unwrap()
    }

    fn drawn(&self) -> Vec<Plays> {
        let open = unfold(self.m());
        plays(&open.model, self.showing())
    }

    fn on_timeline(&self) -> Vec<Plays> {
        plays(self.m(), self.showing())
    }
}

/// Two clips after one another and a third over their cut, two seconds in.
fn three() -> (Bench, [ItemId; 3]) {
    let mut b = Bench::new();
    let (one, two) = (b.video("one"), b.video("two"));
    let clips = [
        b.put(one, 0, 2.0, 4.0, 1.0),
        b.put(two, 0, 6.0, 4.0, 0.0),
        b.put(one, 1, 5.0, 2.0, 10.0),
    ];
    (b, clips)
}

#[test]
fn a_compound_clip_plays_what_its_clips_did() {
    let (mut b, clips) = three();
    let before = b.on_timeline();
    let made = b.compound(&clips);
    let compound = b.m().items.get(made).unwrap().clone();
    assert_eq!(compound.name, "Intro");
    assert_eq!((compound.start, compound.len), (secs(2.0), len(8.0)));
    assert_eq!(b.on_timeline().len(), 1);
    assert_eq!(b.drawn(), before);
    let open = unfold(b.m());
    assert_eq!(open.from.len(), 3);
    assert!(open.from.values().all(|from| *from == made));
}

#[test]
fn a_model_with_no_compound_clip_is_handed_back_as_it_is() {
    let (b, _) = three();
    let open = unfold(b.m());
    assert!(matches!(open.model, std::borrow::Cow::Borrowed(_)));
    assert!(open.from.is_empty());
}

#[test]
fn moved_and_split_it_shows_the_right_part() {
    let (mut b, clips) = three();
    let made = b.compound(&clips);
    b.run(Command::SplitClips {
        items: vec![made],
        at: secs(5.5),
    });
    let first: Vec<_> = b.drawn();
    let whole = [
        (0, 200, 350, 100),
        (0, 550, 50, 450),
        (0, 600, 400, 0),
        (1, 500, 50, 1000),
        (1, 550, 150, 1050),
    ];
    let mut got: Vec<_> = first.iter().map(|p| (p.1, p.2, p.3, p.4)).collect();
    got.sort_unstable();
    assert_eq!(got, whole);
}

#[test]
fn what_is_above_it_stays_above_what_is_in_it() {
    let (mut b, clips) = three();
    let three = b.video("three");
    let over = b.put(three, 1, 2.0, 2.0, 0.0);
    b.compound(&clips);
    assert_eq!(b.m().items.get(over).unwrap().start, secs(2.0));
    let drawn = b.drawn();
    let row = |media| {
        drawn
            .iter()
            .filter(move |p| p.0 == media)
            .map(|p| p.1)
            .max()
    };
    let inside = drawn.iter().filter(|p| p.0 != Some(three)).map(|p| p.1);
    assert!(row(Some(three)) > inside.max());
}

#[test]
fn one_inside_another_opens_all_the_way() {
    let (mut b, clips) = three();
    let before = b.on_timeline();
    let inner = b.compound(&clips[1..]);
    b.compound(&[clips[0], inner]);
    assert_eq!(b.m().sequences.len(), 3);
    let (mut drawn, mut was) = (b.drawn(), before);
    for plays in [&mut drawn, &mut was] {
        plays.sort_unstable_by_key(|p| (p.2, p.4));
        plays.iter_mut().for_each(|p| p.1 = 0);
    }
    assert_eq!(drawn, was);
}

#[test]
fn taken_apart_the_clips_are_back_and_its_timeline_is_gone() {
    let (mut b, clips) = three();
    let before = b.on_timeline();
    let made = b.compound(&clips);
    b.run(Command::SeparateCompound { item: made });
    assert_eq!(b.on_timeline(), before);
    assert_eq!(b.m().sequences.len(), 1);
    assert_eq!(b.m().items.iter().count(), 3);
}

#[test]
fn deleted_it_leaves_nothing_behind_but_a_copy_keeps_its_clips() {
    let (mut b, clips) = three();
    let made = b.compound(&clips);
    b.run(Command::SplitClips {
        items: vec![made],
        at: secs(5.0),
    });
    let halves: Vec<ItemId> = b
        .m()
        .items
        .iter()
        .filter(|(_, item)| item.nests().is_some())
        .map(|(id, _)| id)
        .collect();
    let delete = |id| Command::RemoveClips {
        items: vec![id],
        ripple: false,
    };
    b.run(delete(halves[0]));
    assert_eq!(b.m().sequences.len(), 2);
    b.run(delete(halves[1]));
    assert_eq!(b.m().sequences.len(), 1);
    assert_eq!(b.m().items.iter().count(), 0);
}

#[test]
fn opened_in_a_tab_closing_it_goes_back_and_keeps_the_clip() {
    let (mut b, clips) = three();
    let home = b.showing();
    let made = b.compound(&clips);
    let nested = b.m().items.get(made).unwrap().nests().unwrap();
    b.run(Command::SelectTimeline { sequence: nested });
    assert_eq!(b.showing(), nested);
    b.run(Command::RemoveTimeline { sequence: nested });
    assert_eq!(b.showing(), home);
    assert!(b.m().sequences.contains(nested));
    assert_eq!(b.m().view.tabs, vec![home]);
}

#[test]
fn a_hidden_or_muted_lane_is_so_inside() {
    let (mut b, clips) = three();
    let lane = b.lane(1);
    for (flag, value) in [(LaneFlag::Visible, false), (LaneFlag::Muted, true)] {
        b.run(Command::SetTrackFlag { lane, flag, value });
    }
    b.compound(&clips);
    let open = unfold(b.m());
    let quiet: Vec<bool> = open
        .model
        .items
        .iter()
        .filter(|(id, _)| open.from.contains_key(id))
        .map(|(_, item)| item.sound.muted && item.picture.opacity.value == 0.0)
        .collect();
    assert_eq!(quiet.iter().filter(|q| **q).count(), 1);
}

#[test]
fn a_sound_taken_off_its_picture_goes_with_it() {
    let (mut b, clips) = three();
    let sound = b.run(Command::DetachAudio { item: clips[0] }).unwrap();
    let sound: ItemId = sound.typed().unwrap();
    let made = b.compound(&clips[..1]);
    let nested = b.m().items.get(made).unwrap().nests().unwrap();
    let inside = b.m().items.get(sound).unwrap();
    assert_eq!(b.m().lanes.get(inside.lane).unwrap().sequence, nested);
    assert_eq!(inside.link.as_ref().unwrap().to, clips[0]);
    b.run(Command::SeparateCompound { item: made });
    let tied = b.m().items.iter().filter(|(_, item)| item.link.is_some());
    assert_eq!(tied.count(), 1);
}

#[test]
fn a_title_can_be_in_one_and_nothing_cannot() {
    let mut b = Bench::new();
    let lane = b.lane(0);
    let title = b.insert(Item::new(
        lane,
        secs(1.0),
        len(2.0),
        Content::Title(Title::default()),
    ));
    b.compound(&[title]);
    assert_eq!(b.drawn(), vec![(None, 0, 100, 200, 0)]);
    let nothing = Command::CompoundClips {
        items: Vec::new(),
        name: String::new(),
    };
    assert!(matches!(b.attempt(nothing), Err(CommandError::Refused(_))));
}
