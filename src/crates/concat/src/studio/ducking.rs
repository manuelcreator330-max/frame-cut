// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! The music that makes way for a voice: the other sounds under the
//! selected clip heard on a worker, and the clip's level keyed down where
//! somebody speaks in them. The line it follows is
//! `concat_footage::duck`'s.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use concat_core::Halt;
use concat_doc::commands::compound::unfold;
use concat_footage::duck::{Duck, full_level, spoken};
use concat_footage::sound::Sound;
use concat_footage::transcript::{self, Source};

use super::*;

/// Decibels down, by the strength chosen: light, medium, strong.
const DOWN: [f64; 3] = [6.0, 12.0, 18.0];

/// The hearing at work: what stops it, and how far it has got.
pub(super) struct Ducking {
    cancel: Arc<AtomicBool>,
    progress: f32,
}

/// Where somebody speaks in each file, in its own seconds.
type Heard = BTreeMap<Source, Vec<(f64, f64)>>;

/// The clips heard together with `music`, each with the file it plays:
/// not the music itself, nothing silent, and the clips inside a compound
/// clip one by one.
fn heard_with(doc: &Doc, music: &[ItemId]) -> Vec<(Source, Item)> {
    let Some(sequence) = doc_view::showing(doc) else {
        return Vec::new();
    };
    let open = unfold(doc);
    let model = &open.model;
    let over = |clip: &Item| {
        music
            .iter()
            .filter_map(|id| doc.items.get(*id))
            .any(|own| own.start < clip.start + clip.len && clip.start < own.start + own.len)
    };
    transcript::clips(model, sequence)
        .into_iter()
        .filter(|(id, _)| !music.contains(&open.origin(*id)))
        .filter_map(|(id, source)| {
            let clip: &Item = model.items.get(id)?;
            let sounds = !clip.sound.muted
                && full_level(clip) > 0.0
                && model.lanes.get(clip.lane).is_some_and(|lane| !lane.muted);
            (sounds && over(clip)).then(|| (source, clip.clone()))
        })
        .collect()
}

impl Studio {
    /// The selected clips whose level can be brought down: those with sound,
    /// on lanes that are not locked.
    fn duck_targets(&self) -> Vec<ItemId> {
        self.edit_targets()
            .iter()
            .filter(|id| {
                self.clip(id)
                    .is_some_and(|clip| self.clip_has_sound(clip) && !self.lane_locked(clip.lane))
            })
            .filter_map(|id| doc_view::parse(id))
            .collect()
    }

    /// What the panel shows: whether it is offered, whether the clip's level
    /// rides keys, and how far the hearing has got, below 0 with none.
    pub(super) fn duck_readout(&self) -> (bool, bool, f32) {
        let targets = self.duck_targets();
        let keyed = targets
            .iter()
            .filter_map(|id| self.doc().items.get(*id))
            .any(|clip| clip.sound.volume.is_keyed());
        let progress = self.ducking.as_ref().map_or(-1.0, |work| work.progress);
        (!targets.is_empty(), keyed, progress)
    }

    /// Brings the selected clips down while somebody speaks in what plays
    /// with them. Pressed while it listens, it stops that instead.
    pub fn duck(&mut self, strength: i32) {
        if let Some(work) = &self.ducking {
            work.cancel.store(true, Ordering::Relaxed);
            return;
        }
        self.flush_commit();
        let music = self.duck_targets();
        if music.is_empty() {
            return;
        }
        let doc = self.committed();
        let files: BTreeMap<Source, String> = heard_with(doc, &music)
            .into_iter()
            .filter_map(|(source, _)| Some((source, doc.media.get(source.0)?.path.clone())))
            .collect();
        if files.is_empty() {
            self.notify(&t("duck.nobody"), true);
            return;
        }
        let row = usize::try_from(strength).unwrap_or(0).min(DOWN.len() - 1);
        let duck = Duck {
            down: DOWN[row],
            ..Duck::default()
        };
        let cancel: Arc<AtomicBool> = Arc::default();
        self.ducking = Some(Ducking {
            cancel: Arc::clone(&cancel),
            progress: 0.0,
        });
        let dirs = self.host.dirs.clone();
        let epoch = crate::host::project_epoch();
        spawn_long_in_project(
            move || {
                let share = 1.0 / files.len() as f32;
                let mut heard = Heard::new();
                let mut failed = None;
                let mut told = 0.0f32;
                for (index, (source, path)) in files.into_iter().enumerate() {
                    let mut report = |part: f32| {
                        let done = share * (index as f32 + part);
                        if done - told >= 0.01 {
                            told = done;
                            on_ui_in_project(epoch, move |studio, _, _| {
                                if let Some(work) = studio.ducking.as_mut() {
                                    work.progress = done;
                                }
                            });
                        }
                    };
                    match Sound::of(&dirs, Path::new(&path), source.1, &cancel, &mut report) {
                        Ok(sound) => {
                            heard.insert(source, sound.speech);
                        }
                        Err(Halt::Cancelled) => return Err(Halt::Cancelled),
                        Err(Halt::Failed(error)) => {
                            log::warn!("duck: a file's sound was not read: {error}");
                            failed = Some(error);
                        }
                    }
                }
                match failed {
                    Some(error) if heard.is_empty() => Err(Halt::Failed(error)),
                    _ => Ok(heard),
                }
            },
            move |studio, _, _, heard| studio.duck_heard(duck, &music, heard),
        );
    }

    /// The hearing come back, on the window. The clips are read again, since
    /// they may have moved while it listened.
    fn duck_heard(&mut self, duck: Duck, music: &[ItemId], heard: Result<Heard, Halt>) {
        self.ducking = None;
        let heard = match heard {
            Ok(heard) => heard,
            Err(Halt::Cancelled) => return,
            Err(Halt::Failed(error)) => {
                self.notify(&tf("duck.failed", &[&error]), true);
                return;
            }
        };
        self.flush_commit();
        let doc = self.committed();
        let said: Vec<(f64, f64)> = heard_with(doc, music)
            .iter()
            .filter_map(|(source, clip)| Some(spoken(clip, heard.get(source)?)))
            .flatten()
            .collect();
        let commands: Vec<Command> = music
            .iter()
            .filter_map(|id| duck.command(*id, doc.items.get(*id)?, &said))
            .collect();
        if commands.is_empty() {
            self.notify(&t("duck.nobody"), true);
            return;
        }
        self.apply(Command::Batch { commands });
        self.notify(&t("duck.done"), false);
    }

    /// The selected clips' level back to one all through, the one it has
    /// where nobody speaks.
    pub fn duck_clear(&mut self) {
        self.flush_commit();
        let doc = self.committed();
        let commands: Vec<Command> = self
            .duck_targets()
            .into_iter()
            .filter_map(|item| {
                let clip: &Item = doc.items.get(item)?;
                clip.sound.volume.is_keyed().then(|| {
                    [
                        Command::ClearClipKeys {
                            item,
                            property: KeyProperty::Volume,
                        },
                        Command::UpdateClip {
                            item,
                            patch: ItemPatch {
                                volume: Some(full_level(clip)),
                                ..ItemPatch::default()
                            },
                        },
                    ]
                })
            })
            .flatten()
            .collect();
        if !commands.is_empty() {
            self.apply(Command::Batch { commands });
        }
    }

    /// Stops a hearing in progress, for a project closing.
    pub(super) fn cancel_ducking(&mut self) {
        if let Some(work) = self.ducking.take() {
            work.cancel.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc_view::bench::Bench;
    use concat_doc::model::MediaKind;

    /// The voice counts wherever it plays: on a lane of its own or inside a
    /// compound clip. The music never hears itself, nor what plays when it
    /// does not, nor a lane that is muted.
    #[test]
    fn the_music_hears_what_plays_with_it() {
        let mut bench = Bench::new();
        let song = bench.add_media("song.mp3", MediaKind::Audio, 10.0);
        let talk = bench.add_media("talk.mp4", MediaKind::Video, 5.0);
        let (top, under) = (bench.lane(0), bench.lane(1));
        let music = bench.add_clip(song, top, 0.0);
        let near = bench.add_clip(talk, under, 2.0);
        bench.add_clip(talk, under, 20.0);
        let heard = |bench: &Bench| -> Vec<Source> {
            heard_with(bench.doc(), &[music])
                .into_iter()
                .map(|(source, _)| source)
                .collect()
        };
        assert_eq!(heard(&bench), [(talk, None)]);
        bench.apply(&Command::CompoundClips {
            items: vec![near],
            name: String::new(),
        });
        assert_eq!(heard(&bench), [(talk, None)], "inside a compound clip");
        bench.apply(&Command::SetTrackFlag {
            lane: under,
            flag: LaneFlag::Muted,
            value: true,
        });
        assert!(heard(&bench).is_empty(), "on a muted lane");
    }
}
