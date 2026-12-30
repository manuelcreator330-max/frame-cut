// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! Music brought down while somebody speaks and back up when they stop.
//!
//! What comes out is keys on the music's volume, no more: they are seen on
//! the clip, moved and taken off like keys a person put there, and nothing
//! has to be worked out again to play or export the edit.

use concat_doc::commands::{Command, KeyProperty, plays};
use concat_doc::model::{Ease, Item, ItemId};
use concat_doc::{TICKS_PER_SECOND, Tick, TickDur};

/// How the music makes way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Duck {
    /// Decibels the music comes down by while somebody speaks.
    pub down: f64,
    /// Seconds it takes to come down, ending as the first word begins.
    pub fall: f64,
    /// Seconds it takes to come back up, from the end of the last word.
    pub rise: f64,
    /// A pause no longer than this is spoken through: music that comes up
    /// between two sentences pumps.
    pub bridge: f64,
}

impl Default for Duck {
    fn default() -> Self {
        Duck {
            down: 12.0,
            fall: 0.3,
            rise: 0.8,
            bridge: 1.5,
        }
    }
}

/// Where on the timeline a clip speaks, in seconds, given where its file
/// does; none of it outside the clip.
pub fn spoken(clip: &Item, speech: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let tick = |seconds: f64| Tick::new((seconds * TICKS_PER_SECOND as f64).round() as i64);
    speech
        .iter()
        .filter_map(|(from, to)| plays(clip, tick(*from), tick(*to)))
        .map(|(from, to)| (from.display_seconds(), to.display_seconds()))
        .collect()
}

impl Duck {
    /// The stretches of speech the music stays down through, of those heard
    /// in every clip together.
    fn held(&self, mut spoken: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
        // Never less than the ramps take, or one would begin inside another.
        let bridge = self.bridge.max(self.fall + self.rise);
        spoken.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut out: Vec<(f64, f64)> = Vec::new();
        for (from, to) in spoken {
            match out.last_mut() {
                Some(last) if from - last.1 <= bridge => last.1 = last.1.max(to),
                _ => out.push((from, to)),
            }
        }
        out
    }

    /// The music's level along the timeline: the corners of a line that is
    /// 1 where nobody speaks, second by second.
    fn line(&self, spoken: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
        let low = 10f64.powf(-self.down.abs() / 20.0);
        self.held(spoken)
            .into_iter()
            .flat_map(|(from, to)| {
                [
                    (from - self.fall, 1.0),
                    (from, low),
                    (to, low),
                    (to + self.rise, 1.0),
                ]
            })
            .collect()
    }

    /// The edit that brings the clip `music` down under `spoken`, stretches
    /// of the timeline in seconds. Its level where nobody speaks is the one
    /// it has, or the loudest of its keys. `None` when nobody speaks over it.
    pub fn command(&self, id: ItemId, music: &Item, spoken: &[(f64, f64)]) -> Option<Command> {
        let start = music.start.display_seconds();
        let end = start + music.len.get() as f64 / TICKS_PER_SECOND as f64;
        let line = self.line(spoken.to_vec());
        let inside = |at: f64| at > start && at < end;
        let mut corners = vec![(start, level_at(&line, start))];
        corners.extend(line.iter().copied().filter(|(at, _)| inside(*at)));
        corners.push((end, level_at(&line, end)));
        if corners.iter().all(|(_, level)| *level >= 1.0) {
            return None;
        }
        let full = full_level(music);
        let mut commands = vec![Command::ClearClipKeys {
            item: id,
            property: KeyProperty::Volume,
        }];
        commands.extend(corners.into_iter().map(|(at, level)| {
            let into = ((at - start) * TICKS_PER_SECOND as f64).round() as i64;
            Command::SetClipKey {
                item: id,
                property: KeyProperty::Volume,
                at: content(music, into),
                value: full * level,
                ease: Ease::LINEAR,
            }
        }));
        Some(Command::Batch { commands })
    }
}

/// The level a clip plays at where it is not brought down.
pub fn full_level(music: &Item) -> f64 {
    let volume = &music.sound.volume;
    if volume.is_keyed() {
        volume.keys.iter().map(|key| key.value).fold(0.0, f64::max)
    } else {
        volume.value
    }
}

/// A clip's content tick so many ticks into it.
fn content(clip: &Item, into: i64) -> Tick {
    clip.offset + TickDur::new(into.clamp(0, clip.len.get()))
}

/// The level of a line of corners at a second; 1 before the first and
/// after the last.
fn level_at(line: &[(f64, f64)], at: f64) -> f64 {
    let after = line.partition_point(|(corner, _)| *corner <= at);
    match (after.checked_sub(1).map(|i| line[i]), line.get(after)) {
        (Some((a, from)), Some((b, to))) if *b > a => from + (to - from) * (at - a) / (b - a),
        _ => 1.0,
    }
}

#[cfg(test)]
mod tests {
    use concat_doc::TickLen;
    use concat_doc::model::{Content, LaneId, MediaCut};

    use super::*;

    fn ticks(seconds: f64) -> i64 {
        (seconds * TICKS_PER_SECOND as f64).round() as i64
    }

    /// A clip at `start` for `long`, from `from` seconds into its file.
    fn clip(start: f64, long: f64, from: f64) -> Item {
        let lane: LaneId = "t1".parse().expect("a lane");
        let media = "m1".parse().expect("a file");
        let mut item = Item::new(
            lane,
            Tick::new(ticks(start)),
            TickLen::new(ticks(long)).expect("a length"),
            Content::Media(MediaCut::whole(media)),
        );
        item.offset = Tick::new(ticks(from));
        item
    }

    /// The keys an edit puts down: seconds of the clip's content, level.
    fn keys(command: Option<Command>) -> Vec<(f64, f64)> {
        let Some(Command::Batch { commands }) = command else {
            return Vec::new();
        };
        assert!(matches!(commands[0], Command::ClearClipKeys { .. }));
        commands[1..]
            .iter()
            .map(|command| match command {
                Command::SetClipKey { at, value, .. } => (at.display_seconds(), *value),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    fn near(got: &[(f64, f64)], want: &[(f64, f64)]) {
        assert_eq!(got.len(), want.len(), "{got:?}");
        for (g, w) in got.iter().zip(want) {
            assert!(
                (g.0 - w.0).abs() < 1e-3 && (g.1 - w.1).abs() < 1e-3,
                "{got:?} is not {want:?}"
            );
        }
    }

    fn id() -> ItemId {
        "c1".parse().expect("a clip")
    }

    const LOW: f64 = 0.251_188_6;

    #[test]
    fn it_is_down_by_the_first_word_and_comes_back_after_the_last() {
        let music = clip(0.0, 20.0, 0.0);
        let got = keys(Duck::default().command(id(), &music, &[(5.0, 8.0)]));
        near(
            &got,
            &[
                (0.0, 1.0),
                (4.7, 1.0),
                (5.0, LOW),
                (8.0, LOW),
                (8.8, 1.0),
                (20.0, 1.0),
            ],
        );
    }

    #[test]
    fn a_breath_between_sentences_does_not_bring_it_up_and_a_long_pause_does() {
        let music = clip(0.0, 30.0, 0.0);
        let spoken = [(2.0, 4.0), (5.0, 7.0), (12.0, 14.0)];
        let got = keys(Duck::default().command(id(), &music, &spoken));
        let downs: Vec<f64> = got.iter().filter(|k| k.1 < 0.5).map(|k| k.0).collect();
        assert_eq!(downs, vec![2.0, 7.0, 12.0, 14.0]);
    }

    #[test]
    fn two_people_at_once_are_one_stretch() {
        let music = clip(0.0, 30.0, 0.0);
        let got = keys(Duck::default().command(id(), &music, &[(6.0, 9.0), (5.0, 12.0)]));
        let downs: Vec<f64> = got.iter().filter(|k| k.1 < 0.5).map(|k| k.0).collect();
        assert_eq!(downs, vec![5.0, 12.0]);
    }

    #[test]
    fn music_that_starts_in_the_middle_of_a_sentence_starts_down() {
        let mut music = clip(6.0, 10.0, 40.0);
        music.sound.volume.value = 0.5;
        let got = keys(Duck::default().command(id(), &music, &[(5.0, 8.0)]));
        near(
            &got,
            &[
                (40.0, LOW / 2.0),
                (42.0, LOW / 2.0),
                (42.8, 0.5),
                (50.0, 0.5),
            ],
        );
    }

    #[test]
    fn it_is_left_alone_where_nobody_speaks() {
        let music = clip(20.0, 10.0, 0.0);
        assert_eq!(Duck::default().command(id(), &music, &[(5.0, 8.0)]), None);
        assert_eq!(Duck::default().command(id(), &music, &[]), None);
    }

    #[test]
    fn done_twice_it_is_no_quieter() {
        let mut music = clip(0.0, 20.0, 0.0);
        let first = keys(Duck::default().command(id(), &music, &[(5.0, 8.0)]));
        music.sound.volume.keys = first
            .iter()
            .map(|(at, value)| concat_doc::model::Key::linear(Tick::new(ticks(*at)), *value))
            .collect();
        let again = keys(Duck::default().command(id(), &music, &[(5.0, 8.0)]));
        near(&again, &first);
    }

    #[test]
    fn speech_is_placed_where_the_clip_shows_it() {
        let voice = clip(10.0, 5.0, 3.0);
        let got = spoken(&voice, &[(0.0, 1.0), (2.0, 4.0), (7.0, 20.0)]);
        near(&got, &[(10.0, 11.0), (14.0, 15.0)]);
    }
}
