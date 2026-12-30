// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! A script laid over the voice that read it: the words as they were
//! written, at the times they were heard.
//!
//! A recogniser spells a name, a brand or a word of slang as it can. Whoever
//! has the script knows how it is spelled, and only needs to know when each
//! word was said. [`follow`] lines the two up word against word: where they
//! agree the script's word takes the time of the one heard, and where they
//! do not the script's words share the time the voice took over them. Lines
//! of the script that were never read are left out.

use concat_doc::model::word_spans;

use crate::words::Word;

/// The most words a script, or what was heard, is lined up with: about an
/// hour of speech. The table grows with one times the other.
const MOST_WORDS: usize = 10_000;

/// Characters a second no voice reads faster than: words with less time
/// than this were not said there.
const FASTEST: f64 = 28.0;
/// Characters a second of an unhurried voice: words put into a silence take
/// this long, and not the whole of it.
const UNHURRIED: f64 = 9.0;

/// What a word on one side alone costs.
const ALONE: u32 = 10;
/// What two words that are nothing alike cost as a pair: less than leaving
/// both alone, so a word misheard keeps its place.
const UNLIKE: u32 = 15;
/// What two words nearly alike cost as a pair.
const ALIKE: u32 = 4;
/// What a pair that agrees costs when the pair before it does not: runs of
/// words are kept together, and a stray "de" is not matched far away.
const STARTS: u32 = 2;

/// Why a script could not be laid over what was heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Astray {
    /// The voice says something else.
    Different,
    /// More words than can be lined up at once.
    TooLong,
}

/// The words of `script` at the times of `heard`, which is what was heard in
/// each clip in the order they play, each timed in its own clip. The answer
/// has a list for every one of `heard`, timed the same way: the words of the
/// script said in that clip.
///
/// Directions in square brackets ("[pause 1s]") are for the voice, and are
/// left out.
pub fn follow(script: &str, heard: &[Vec<Word>]) -> Result<Vec<Vec<Word>>, Astray> {
    let written = written(script);
    let said: Vec<Said> = heard
        .iter()
        .enumerate()
        .flat_map(|(clip, words)| {
            words.iter().filter_map(move |word| {
                let key = key(&word.text);
                (!key.is_empty() && word.start.is_finite() && word.end.is_finite()).then(|| Said {
                    key,
                    span: Span {
                        clip,
                        start: word.start,
                        end: word.end.max(word.start),
                    },
                })
            })
        })
        .collect();
    if written.len() > MOST_WORDS || said.len() > MOST_WORDS {
        return Err(Astray::TooLong);
    }
    let agreed = agreed(&written, &said);
    if !same_words(&agreed, written.len(), said.len()) {
        return Err(Astray::Different);
    }

    let mut out: Vec<(usize, Span)> = Vec::with_capacity(written.len());
    let (mut from, mut heard_from) = (0_usize, 0_usize);
    let ends = std::iter::once((written.len(), said.len()));
    for (to, heard_to) in agreed.iter().copied().chain(ends) {
        let before = heard_from.checked_sub(1).map(|at| said[at].span);
        let after = said.get(heard_to).map(|word| word.span);
        between(
            &written,
            from..to,
            &said[heard_from..heard_to],
            before,
            after,
            &mut out,
        );
        if to < written.len() {
            out.push((to, whole(&written[to], &said, heard_from, heard_to)));
        }
        (from, heard_from) = (to + 1, heard_to + 1);
    }

    let mut clips: Vec<Vec<Word>> = heard.iter().map(|_| Vec::new()).collect();
    for (at, span) in out {
        clips[span.clip].push(Word {
            start: span.start,
            end: span.end,
            text: written[at].text.clone(),
            confidence: 1.0,
            keyword: false,
        });
    }
    Ok(clips)
}

/// When the script's `word` was said, heard as `said[at]`: with the word
/// heard before it or after it too, where the recogniser cut it in two
/// ("que lamba" for "Kilamba"): joined, they are nearer its length and no
/// further from its spelling than a letter. `free` is the first word heard
/// that nothing before this one took.
fn whole(word: &Written, said: &[Said], free: usize, at: usize) -> Span {
    let letters: Vec<char> = word.key.chars().collect();
    let apart = |parts: &[Said]| {
        let joined: Vec<char> = parts.iter().flat_map(|part| part.key.chars()).collect();
        (
            differ(&letters, &joined),
            letters.len().abs_diff(joined.len()),
        )
    };
    let mut span = said[at].span;
    let alone = apart(&said[at..=at]);
    let nearer = |parts: &[Said]| {
        let joined = apart(parts);
        joined.0 <= alone.0 + 1 && joined.1 < alone.1
    };
    let near = |other: &Said| other.span.clip == span.clip;
    if at > free && near(&said[at - 1]) && nearer(&said[at - 1..=at]) {
        span.start = said[at - 1].span.start.min(span.start);
    } else if said.get(at + 1).is_some_and(near) && nearer(&said[at..=at + 1]) {
        span.end = said[at + 1].span.end.max(span.end);
    }
    span
}

/// A word of the script.
struct Written {
    /// As written, with its punctuation.
    text: String,
    /// As it is compared; see [`key`].
    key: String,
}

/// A word heard.
struct Said {
    key: String,
    span: Span,
}

/// When something was said, and in which clip.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    clip: usize,
    start: f64,
    end: f64,
}

/// The script's words. A dash or another mark standing alone stays with the
/// word before it, or with the one after at the start of a line.
fn written(script: &str) -> Vec<Written> {
    let mut out: Vec<Written> = Vec::new();
    for line in undirected(script).lines() {
        let first = out.len();
        let mut opening = String::new();
        for (text, _, _) in word_spans(line) {
            let key = key(&text);
            if !key.is_empty() {
                let text = std::mem::take(&mut opening) + &text;
                out.push(Written { text, key });
            } else if out.len() > first {
                if let Some(last) = out.last_mut() {
                    last.text.push(' ');
                    last.text.push_str(&text);
                }
            } else {
                opening.push_str(&text);
                opening.push(' ');
            }
        }
    }
    out
}

/// `script` with a space for everything in square brackets. A bracket never
/// closed on its line is only a bracket.
fn undirected(script: &str) -> String {
    let mut out = String::with_capacity(script.len());
    let mut rest = script;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let inside = &rest[open + 1..];
        match inside.find([']', '\n']) {
            Some(close) if inside[close..].starts_with(']') => {
                out.push(' ');
                rest = &inside[close + 1..];
            }
            _ => {
                out.push('[');
                rest = inside;
            }
        }
    }
    out.push_str(rest);
    out
}

/// A word as it is compared: its letters and digits in lower case, without
/// the accents a recogniser may leave out.
fn key(word: &str) -> String {
    word.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .map(plain)
        .collect()
}

/// A Latin letter without its accent.
fn plain(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
        'ç' => 'c',
        'è' | 'é' | 'ê' | 'ë' => 'e',
        'ì' | 'í' | 'î' | 'ï' => 'i',
        'ñ' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
        'ù' | 'ú' | 'û' | 'ü' => 'u',
        'ý' | 'ÿ' => 'y',
        _ => c,
    }
}

/// How two words compare.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Likeness {
    Same,
    Alike,
    Unlike,
}

/// Whether `a` and `b` are one word, or nearly: a third of the longer one's
/// letters may differ, in words long enough for that to say something.
fn likeness(a: &[char], b: &[char]) -> Likeness {
    if a == b {
        return Likeness::Same;
    }
    let longer = a.len().max(b.len());
    let most = longer / 3;
    if longer < 4 || a.len().abs_diff(b.len()) > most {
        return Likeness::Unlike;
    }
    if differ(a, b) <= most {
        Likeness::Alike
    } else {
        Likeness::Unlike
    }
}

/// How many letters are to be put in, left out or changed to make `b` of `a`.
fn differ(a: &[char], b: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let swapped = corner + usize::from(x != y);
            corner = row[j + 1];
            row[j + 1] = swapped.min(corner + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

/// The words of each side by number, one number a word however often it is
/// said, and how each pair of them compares: speech says few words often.
struct Compared {
    written: Vec<usize>,
    said: Vec<usize>,
    /// By written word, then said word.
    table: Vec<Likeness>,
    width: usize,
}

impl Compared {
    fn of(written: &[Written], said: &[Said]) -> Compared {
        let (written, ours) = numbered(written.iter().map(|word| word.key.as_str()));
        let (said, theirs) = numbered(said.iter().map(|word| word.key.as_str()));
        let table = ours
            .iter()
            .flat_map(|a| theirs.iter().map(move |b| likeness(a, b)))
            .collect();
        Compared {
            written,
            said,
            table,
            width: theirs.len(),
        }
    }

    fn at(&self, i: usize, j: usize) -> Likeness {
        self.table[self.written[i] * self.width + self.said[j]]
    }
}

/// Each word's number, and the letters of the word every number stands for.
fn numbered<'a>(words: impl Iterator<Item = &'a str>) -> (Vec<usize>, Vec<Vec<char>>) {
    let mut numbers = std::collections::HashMap::new();
    let mut letters: Vec<Vec<char>> = Vec::new();
    let order = words
        .map(|word| {
            *numbers.entry(word).or_insert_with(|| {
                letters.push(word.chars().collect());
                letters.len() - 1
            })
        })
        .collect();
    (order, letters)
}

/// The words the two sides agree on, as pairs of their places, in order:
/// the cheapest way to lay all of one beside all of the other.
fn agreed(written: &[Written], said: &[Said]) -> Vec<(usize, usize)> {
    #[derive(Clone, Copy)]
    enum Step {
        Pair,
        Written,
        Said,
    }
    let (n, m) = (written.len(), said.len());
    if n == 0 || m == 0 {
        return Vec::new();
    }
    let compared = Compared::of(written, said);
    let mut steps = vec![Step::Said; (n + 1) * (m + 1)];
    let mut row: Vec<u32> = (0..=m as u32).map(|j| j * ALONE).collect();
    for i in 1..=n {
        let mut corner = row[0];
        row[0] = i as u32 * ALONE;
        steps[i * (m + 1)] = Step::Written;
        for j in 1..=m {
            let pair = match compared.at(i - 1, j - 1) {
                Likeness::Unlike => UNLIKE,
                like => {
                    let runs_on =
                        i > 1 && j > 1 && !matches!(compared.at(i - 2, j - 2), Likeness::Unlike);
                    let cost = if like == Likeness::Same { 0 } else { ALIKE };
                    cost + if runs_on { 0 } else { STARTS }
                }
            };
            let paired = corner + pair;
            let (above, left) = (row[j] + ALONE, row[j - 1] + ALONE);
            corner = row[j];
            let (cost, step) = if paired <= above && paired <= left {
                (paired, Step::Pair)
            } else if above <= left {
                (above, Step::Written)
            } else {
                (left, Step::Said)
            };
            row[j] = cost;
            steps[i * (m + 1) + j] = step;
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (n, m);
    while i > 0 && j > 0 {
        match steps[i * (m + 1) + j] {
            Step::Pair => {
                (i, j) = (i - 1, j - 1);
                if compared.at(i, j) != Likeness::Unlike {
                    out.push((i, j));
                }
            }
            Step::Written => i -= 1,
            Step::Said => j -= 1,
        }
    }
    out.reverse();
    out
}

/// Whether enough was agreed for the voice to be reading the script. Any two
/// texts in a language share its small words, scattered; only words agreed
/// next to others that were are counted, against the shorter side - a clip
/// may be some of the script, and a script some of what was said.
fn same_words(agreed: &[(usize, usize)], written: usize, said: usize) -> bool {
    let shorter = written.min(said);
    if shorter == 0 {
        return false;
    }
    let next = |a: (usize, usize), b: (usize, usize)| a.0 + 1 == b.0 && a.1 + 1 == b.1;
    let count = if shorter < 3 {
        agreed.len()
    } else {
        (0..agreed.len())
            .filter(|&at| {
                (at > 0 && next(agreed[at - 1], agreed[at]))
                    || agreed.get(at + 1).is_some_and(|to| next(agreed[at], *to))
            })
            .count()
    };
    count * 10 >= shorter * 3
}

/// The script's words `range`, which nothing heard agrees with, timed by the
/// words `heard` in their place, or by the silence there. `before` and
/// `after` are the words agreed on either side. Words with no time to have
/// been said in are left out, but for one or two, which share the time of
/// the word before them: a recogniser runs small words together.
fn between(
    written: &[Written],
    range: std::ops::Range<usize>,
    heard: &[Said],
    before: Option<Span>,
    after: Option<Span>,
    out: &mut Vec<(usize, Span)>,
) {
    if range.is_empty() {
        return;
    }
    let letters = |at: usize| written[at].key.chars().count() as f64;
    let needed: f64 = range.clone().map(letters).sum();
    let long_enough = |spans: &[Span]| length(spans) * FASTEST >= needed;

    // More said than written is somebody talking past the script: as many
    // of the words heard as there are to time.
    let most = range.len().saturating_mul(3);
    let spoken: Vec<Span> = heard.iter().take(most).map(|word| word.span).collect();
    if long_enough(&spoken) {
        spread(written, range, &spoken, out);
        return;
    }

    // The silence either side of them as well.
    if let Some(room) = room(&spoken, before, after)
        && long_enough(&[room])
    {
        let end = room.end.min(room.start + needed / UNHURRIED);
        let end = spoken.last().map_or(end, |last| end.max(last.end));
        spread(written, range, &[Span { end, ..room }], out);
        return;
    }

    if range.len() <= 2 {
        if let Some((at, span)) = out.pop() {
            // Only its neighbour: one left out between them is not.
            if at + 1 == range.start {
                spread(written, at..range.end, &[span], out);
                return;
            }
            out.push((at, span));
        }
        if !spoken.is_empty() {
            spread(written, range, &spoken, out);
        }
    }
}

/// From the word before to the word after, as far as both are in one clip
/// with what was heard between them. None where nothing says when it is.
fn room(spoken: &[Span], before: Option<Span>, after: Option<Span>) -> Option<Span> {
    let first = spoken.first().copied();
    let last = spoken.last().copied();
    let clip = first.or(before).or(after)?.clip;
    if last.is_some_and(|last| last.clip != clip) {
        return None;
    }
    let start = before
        .filter(|span| span.clip == clip)
        .map(|span| span.end)
        .or(first.map(|span| span.start))?;
    let end = after
        .filter(|span| span.clip == clip)
        .map(|span| span.start)
        .or(last.map(|span| span.end))?;
    (end > start).then_some(Span { clip, start, end })
}

/// Seconds in `spans`, together.
fn length(spans: &[Span]) -> f64 {
    spans.iter().map(|span| span.end - span.start).sum()
}

/// The script's words `range` over `spans`, each for its share of the
/// letters. A word that would run from one clip into the next, or over a
/// pause, ends where the span it starts in does.
fn spread(
    written: &[Written],
    range: std::ops::Range<usize>,
    spans: &[Span],
    out: &mut Vec<(usize, Span)>,
) {
    let weight = |at: usize| written[at].key.chars().count().max(1) as f64;
    let all: f64 = range.clone().map(weight).sum();
    let seconds = length(spans);
    let mut done = 0.0;
    for at in range {
        let from = seconds * done / all;
        done += weight(at);
        let to = seconds * done / all;
        let mut passed = 0.0;
        for (index, span) in spans.iter().enumerate() {
            let long = span.end - span.start;
            if from < passed + long || index + 1 == spans.len() {
                let start = (span.start + from - passed).min(span.end);
                let end = (span.start + to - passed).clamp(start, span.end);
                out.push((
                    at,
                    Span {
                        start,
                        end,
                        ..*span
                    },
                ));
                break;
            }
            passed += long;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` as heard: a word every half second from `from`, 0.4 s long.
    fn heard(from: f64, text: &str) -> Vec<Word> {
        text.split_whitespace()
            .enumerate()
            .map(|(at, word)| Word {
                start: from + at as f64 * 0.5,
                end: from + at as f64 * 0.5 + 0.4,
                text: word.to_owned(),
                confidence: 0.8,
                keyword: false,
            })
            .collect()
    }

    /// `script` over the one clip `said`.
    fn one(script: &str, said: &[Word]) -> Vec<Word> {
        follow(script, &[said.to_vec()]).unwrap().remove(0)
    }

    fn text(words: &[Word]) -> String {
        let words: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
        words.join(" ")
    }

    fn start_of(words: &[Word], text: &str) -> f64 {
        words
            .iter()
            .find(|word| word.text == text)
            .unwrap_or_else(|| panic!("{text} is not among them"))
            .start
    }

    /// Every word after the one before it, none ending before it starts.
    fn in_order(words: &[Word]) {
        for word in words {
            assert!(word.end >= word.start, "{word:?}");
        }
        for pair in words.windows(2) {
            assert!(pair[1].start >= pair[0].end - 1e-9, "{pair:?}");
        }
    }

    #[test]
    fn the_script_s_spelling_takes_the_times_heard() {
        let script = "Olá, Luanda! A Frame Mídia já chegou ao Kilamba.";
        let said = heard(1.0, "ola luanda a frame media ja chegou ao que lamba");
        let words = one(script, &said);
        assert_eq!(text(&words), script);
        in_order(&words);
        for at in 0..8 {
            assert!((words[at].start - said[at].start).abs() < 1e-9, "{at}");
        }
        // One word over the two heard in its place.
        assert!((start_of(&words, "Kilamba.") - said[8].start).abs() < 1e-9);
    }

    #[test]
    fn a_name_heard_as_several_words_keeps_those_after_it_in_time() {
        let said = heard(0.0, "bem vindo ao cu a za sul com a gente hoje");
        let words = one("Bem vindo ao Cuanza Sul com a gente hoje", &said);
        in_order(&words);
        assert_eq!(start_of(&words, "Cuanza"), said[3].start);
        assert_eq!(start_of(&words, "Sul"), said[6].start);
        assert_eq!(start_of(&words, "hoje"), said[10].start);
    }

    #[test]
    fn directions_are_not_read_out_and_marks_stay_with_their_words() {
        let script = "– Olá a todos [pausa 1s] hoje – sim, hoje – vamos falar";
        let words = one(script, &heard(0.0, "olá a todos hoje sim hoje vamos falar"));
        assert_eq!(words.len(), 8);
        let read = "– Olá a todos hoje – sim, hoje – vamos falar";
        assert_eq!(text(&words), read);
        assert_eq!(undirected("um [dois\ntrês] [x]"), "um [dois\ntrês]  ");
    }

    #[test]
    fn what_was_never_read_is_left_out() {
        let script = "Primeiro falamos do preço. Depois mostramos o produto inteiro. \
                      No fim deixamos o contacto para quem quiser comprar.";
        let words = one(script, &heard(0.0, "primeiro falamos do preço"));
        assert_eq!(text(&words), "Primeiro falamos do preço.");
    }

    #[test]
    fn a_small_word_run_into_the_last_shares_its_time() {
        let words = one("vamos para o mercado", &heard(0.0, "vamos para mercado"));
        assert_eq!(text(&words), "vamos para o mercado");
        in_order(&words);
        assert!(start_of(&words, "o") < 1.0);
        assert_eq!(start_of(&words, "mercado"), 1.0);
    }

    #[test]
    fn words_missed_are_put_in_the_silence_they_left() {
        let mut said = heard(0.0, "hoje vamos falar");
        said.extend(heard(6.0, "com muita calma"));
        let words = one("hoje vamos falar de dinheiro com muita calma", &said);
        assert_eq!(words.len(), 8);
        in_order(&words);
        assert!((start_of(&words, "de") - 1.4).abs() < 1e-9);
        // No longer than they take to say, though the silence is.
        assert!(words[4].end < 3.0);
    }

    #[test]
    fn each_clip_gets_the_words_said_in_it() {
        let clips = [
            heard(0.0, "a primeira parte do texto"),
            Vec::new(),
            heard(2.0, "e a segunda parte do vídeo"),
        ];
        let script = "A primeira parte do texto. E a segunda parte do vídeo.";
        let words = follow(script, &clips).unwrap();
        assert_eq!(words.len(), 3);
        assert_eq!(text(&words[0]), "A primeira parte do texto.");
        assert!(words[1].is_empty());
        assert_eq!(text(&words[2]), "E a segunda parte do vídeo.");
        assert_eq!(words[2][0].start, 2.0);
    }

    #[test]
    fn a_short_script_is_found_whole_in_long_speech() {
        let around = "o dia de hoje a parte de cima do lado que a gente viu ";
        let said = format!("{around}{around} compra agora o teu bilhete {around}{around}");
        let said = heard(0.0, &said);
        let words = one("Compra agora o teu bilhete!", &said);
        assert_eq!(words.len(), 5);
        assert!(words[4].end - words[0].start < 2.5, "{words:?}");
        let compra = said.iter().position(|word| word.text == "compra").unwrap();
        assert_eq!(words[0].start, said[compra].start);
    }

    #[test]
    fn another_text_is_refused() {
        let script = "O nosso banco abre a conta de poupança em cinco minutos, \
                      sem papel e sem fila, com o bilhete de identidade.";
        let said = "a receita de hoje leva peixe seco e um pouco de óleo de palma \
                    que a minha avó trazia de casa para o almoço";
        let said = [heard(0.0, said)];
        assert_eq!(follow(script, &said), Err(Astray::Different));
        assert_eq!(follow("", &said), Err(Astray::Different));
        assert_eq!(follow("olá", &[Vec::new()]), Err(Astray::Different));
        let long = "palavra ".repeat(MOST_WORDS + 1);
        let said = [heard(0.0, "palavra")];
        assert_eq!(follow(&long, &said), Err(Astray::TooLong));
    }

    #[test]
    fn a_long_script_is_lined_up_from_end_to_end() {
        let script: Vec<String> = (0..1500).map(|at| format!("p{}", at % 400)).collect();
        let script = script.join(" ");
        let words = one(&script, &heard(0.0, &script));
        assert_eq!(words.len(), 1500);
        assert_eq!(words[1499].start, 1499.0 * 0.5);
    }
}
