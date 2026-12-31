//! Which models can stay loaded next to a new one.
//!
//! Several models can be loaded at the same time if memory allows. This file answers two questions:
//! what has to be closed to make room for a new model, and which models are worth having side by side
//! because they are good at different things.

use crate::catalogue::Model;
use crate::fit::Plan;
use crate::hw::{self, Profile};

/// A loaded model's share of memory, in GiB.
#[derive(Clone, Debug)]
pub struct Held {
    pub gpu: f64,
    pub ram: f64,
    /// The user ticked "Keep loaded".
    pub kept: bool,
}

/// Why a model is being loaded. It decides how much it may push others aside.
#[derive(Clone, Copy, PartialEq)]
pub enum Want {
    /// The user chose this model: it is loaded whatever it takes.
    Pick,
    /// Smart chose it: models the user keeps loaded stay.
    Smart,
    /// Load it next to the ones that are kept.
    Keep,
}

/// Left free for other programs when nobody asked for several models.
const SPARE: f64 = 2.0;
/// Tokens per second at which a slower place no longer matters.
pub const QUICK: f64 = 20.0;
/// Slower than this is not worth keeping loaded.
const SLOW: f64 = 8.0;

/// What a planned model will occupy, on the card and in ordinary memory.
pub fn held(plan: &Plan, p: &Profile, kept: bool) -> Held {
    // On shared memory one amount counts for both.
    if p.gpu.as_ref().is_some_and(|g| g.unified) {
        return Held { gpu: plan.memory, ram: plan.memory, kept };
    }
    // A model on the graphics card still needs some ordinary memory.
    Held { gpu: plan.on_gpu, ram: (plan.memory - plan.on_gpu).max(0.5), kept }
}

/// The computer as it would be with only `stay` loaded. `now` is the memory free
/// at this moment (ordinary, graphics card), so other programs count too.
pub fn beside(p: &Profile, all: &[Held], stay: &[usize], now: (f64, f64), want: Want) -> Profile {
    let mut p = p.clone();
    if stay.is_empty() {
        return p;
    }
    // Two views of free memory: what the plan says is left, and what the system reports now plus what
    // closing the others will give back. The smaller one counts.
    let sum = |of: fn(&Held) -> f64, staying: bool| -> f64 {
        all.iter().enumerate().filter(|(i, _)| stay.contains(i) == staying).map(|(_, h)| of(h)).sum()
    };
    let spare = if want == Want::Keep { 0.0 } else { SPARE };
    p.ram_free = ((p.ram_free - sum(|h| h.ram, true)).min(now.0 + sum(|h| h.ram, false)) - spare).max(0.0);
    if let Some(g) = &mut p.gpu {
        g.vram_free = (g.vram_free - sum(|h| h.gpu, true)).min(now.1 + sum(|h| h.gpu, false)).max(0.0);
        if g.unified {
            g.vram_free = g.vram_free.min(p.ram_free);
        }
    }
    p
}

/// Closes as few models as possible: first those whose strengths the others cover
/// (`spare`), then the longest unused. `all` is ordered from most to least
/// recently used; `fits` plans the new model next to the given ones.
/// Returns that plan and the models that stay.
/// Starts with everything staying and closes one model at a time until the new one fits and runs well.
/// `alone` is its speed with the computer to itself.
pub fn make_room<T>(
    all: &[Held], want: Want, alone: f64, fits: impl Fn(&[usize]) -> Result<(T, f64), String>,
    spare: impl Fn(usize, &[usize]) -> bool,
) -> Result<(T, Vec<usize>), String> {
    let mut stay: Vec<usize> = (0..all.len()).collect();
    loop {
        let tried = fits(&stay);
        // For a model the user ticks, others nobody asked to keep make way, but not the one in use.
        let settled = want == Want::Keep && stay.iter().all(|&i| i == 0 || all[i].kept);
        // Good enough next to others: at most 20% slower than alone, or quick in any case.
        let good = |speed: f64| stay.is_empty() || speed >= alone * 0.8 || speed >= QUICK || settled && speed >= SLOW;
        let why = match tried {
            Ok((plan, speed)) if good(speed) => return Ok((plan, stay)),
            Ok((_, speed)) => format!("next to the others it would only reach about {speed:.0} tokens/s"),
            Err(e) => e,
        };
        let loose = stay.iter().rposition(|&i| !all[i].kept && spare(i, &stay)).or(stay.iter().rposition(|&i| !all[i].kept));
        match loose.or((want == Want::Pick && !stay.is_empty()).then(|| stay.len() - 1)) {
            Some(i) => stay.remove(i),
            None => return Err(why),
        };
    }
}

/// How well a model suits a task, out of about 115: its tests, plus something for
/// a speciality. Untested counts as weak. The page's `suits` does the same.
pub fn suits(m: &Model, quality: Option<f64>, task: &str) -> f64 {
    let known: Vec<f64> = [quality, m.skills.get(task).copied()].into_iter().flatten().collect();
    let score = if known.is_empty() { 30.0 } else { known.iter().sum::<f64>() / known.len() as f64 };
    let place = m.tasks.iter().position(|t| t == task);
    score + match place {
        Some(0) => 15.0,
        Some(_) => 8.0,
        None => 0.0,
    }
}

/// What the chat can be asked for. It takes no video or sound.
pub const ASKED: [&str; 8] = ["General", "Coding", "Reasoning", "Maths", "Writing", "Agents", "Medical", "Images"];

/// Clearly better, so worth changing models for.
pub const CLEARLY: f64 = 10.0;

/// The tasks at which `new` clearly beats all of `others`. Each is a score per task in `ASKED`.
pub fn adds(new: &[f64], others: &[&[f64]]) -> Vec<usize> {
    let best = |t: usize| others.iter().map(|o| o[t]).fold(0.0, f64::max);
    (0..new.len()).filter(|&t| new[t] > 0.0 && new[t] >= best(t) + CLEARLY).collect()
}

/// Builds a set that covers different tasks: each step takes the model that adds the
/// most to those already in, if it fits. `fits` gets the set so far and the new one.
pub fn complement(scores: &[Vec<f64>], mut set: Vec<usize>, mut fits: impl FnMut(&[usize], usize) -> bool) -> Vec<usize> {
    let mut out: Vec<usize> = (0..scores.len()).filter(|i| !set.contains(i)).collect();
    while set.len() < 4 {
        let others: Vec<&[f64]> = set.iter().map(|&i| &scores[i][..]).collect();
        let gain = |i: usize| -> f64 {
            // The first one should be the best all-rounder, not the best specialist.
            if others.is_empty() {
                return scores[i][0];
            }
            let best = |t: usize| others.iter().map(|o| o[t]).fold(0.0, f64::max);
            adds(&scores[i], &others).iter().map(|&t| scores[i][t] - best(t)).sum()
        };
        out.retain(|&i| gain(i) > 0.0);
        let Some(&next) = out.iter().max_by(|a, b| gain(**a).total_cmp(&gain(**b))) else { break };
        out.retain(|&i| i != next);
        if fits(&set, next) {
            set.push(next);
        }
    }
    set
}

/// The computer with the memory that would be free now if none of our models (`all`) were loaded.
pub fn refreshed(p: &Profile, all: &[Held], now: (f64, f64)) -> Profile {
    let mut p = p.clone();
    p.ram_free = (now.0 + all.iter().map(|h| h.ram).sum::<f64>()).min(p.ram_total);
    if let Some(g) = &mut p.gpu {
        if g.unified {
            // The part of shared memory a graphics chip may use, if that much is free.
            g.vram_free = g.vram_free.max(g.vram_total * 0.67).min(p.ram_free);
        } else if now.1.is_finite() {
            g.vram_free = (now.1 + all.iter().map(|h| h.gpu).sum::<f64>()).min(g.vram_total);
        }
    }
    p
}

/// For a model that does not fit now: how many GiB more must be free, in steps of a half. None if
/// it would not fit in an otherwise empty computer either.
pub fn lacks(p: &Profile, fits: impl Fn(&Profile) -> bool) -> Option<f64> {
    // Windows and what always runs need some too.
    let most = p.ram_total * 0.85;
    let with = |ram: f64, card: bool| {
        let mut q = p.clone();
        q.ram_free = ram;
        if let Some(g) = &mut q.gpu {
            if g.unified {
                g.vram_free = g.vram_free.max(ram.min(g.vram_total * 0.67));
            } else if card {
                g.vram_free = g.vram_free.max(g.vram_total * 0.92);
            }
        }
        fits(&q)
    };
    let steps = (1..).map(|i| f64::from(i) * 0.5).take_while(|x| p.ram_free + x <= most);
    let mut steps = steps.filter(|x| with(p.ram_free + x, false));
    // Or it takes the graphics card's memory as well, which a game may be using.
    steps.next().or_else(|| with(most.max(p.ram_free), true).then_some(0.0))
}

/// Free memory at this moment, in GiB: ordinary, then on the graphics card.
pub fn free_now(p: &Profile) -> (f64, f64) {
    hw::free_now(p.gpu.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::Gpu;

    fn pc(vram: f64, ram: f64, unified: bool) -> Profile {
        let gpu = Gpu { name: "g".into(), backend: "CUDA".into(), vram_total: vram, vram_free: vram, bandwidth: 300.0, unified };
        Profile {
            cpu: "c".into(), cores: 8, ram_total: ram, ram_free: ram, ram_bandwidth: 25.0, disk_free: 1.0, gpu: Some(gpu), notes: vec![],
        }
    }
    fn h(gpu: f64, ram: f64, kept: bool) -> Held {
        Held { gpu, ram, kept }
    }
    #[test]
    fn says_how_much_memory_is_missing() {
        // 5 GiB free of 16; the card is full.
        let p = refreshed(&pc(6.0, 16.0, false), &[], (5.0, 0.0));
        assert_eq!((p.ram_free, p.gpu.as_ref().unwrap().vram_free), (5.0, 0.0));
        let needs = |ram: f64, card: f64| move |q: &Profile| q.ram_free >= ram && q.gpu.as_ref().unwrap().vram_free >= card;
        assert_eq!(lacks(&p, needs(6.2, 0.0)), Some(1.5));
        assert_eq!(lacks(&p, needs(5.0, 4.0)), Some(0.0), "the graphics card must be freed");
        assert_eq!(lacks(&p, needs(15.0, 0.0)), None);
        // Memory our own models take counts as free: they can be closed.
        let q = refreshed(&pc(6.0, 16.0, false), &[h(4.0, 3.0, false)], (5.0, 1.0));
        assert_eq!((q.ram_free, q.gpu.unwrap().vram_free), (8.0, 5.0));
        // A card that does not report its memory keeps the first estimate.
        assert_eq!(refreshed(&pc(6.0, 16.0, false), &[], (5.0, f64::INFINITY)).gpu.unwrap().vram_free, 6.0);
    }

    /// A model of `size` GiB that must be on the graphics card.
    fn load(p: &Profile, all: &[Held], size: f64, want: Want) -> Result<Vec<usize>, String> {
        make_room(all, want, 50.0, |stay| {
            let free = beside(p, all, stay, (99.0, 99.0), want).gpu.unwrap().vram_free;
            if size <= free { Ok(((), 50.0)) } else { Err(format!("needs {size}")) }
        }, |_, _| false).map(|x| x.1)
    }

    #[test]
    fn models_stay_while_there_is_room() {
        let (p, all) = (pc(24.0, 64.0, false), [h(8.0, 0.5, false), h(6.0, 0.5, false)]);
        assert_eq!(load(&p, &all, 9.0, Want::Smart).unwrap(), [0, 1]);
        // The one unused for longest goes first.
        assert_eq!(load(&p, &all, 14.0, Want::Smart).unwrap(), [0]);
        assert!(load(&p, &all, 20.0, Want::Smart).unwrap().is_empty());
    }

    #[test]
    fn kept_models_only_go_when_the_user_picks_another() {
        let (p, all) = (pc(24.0, 64.0, false), [h(8.0, 0.5, false), h(6.0, 0.5, true)]);
        assert_eq!(load(&p, &all, 14.0, Want::Smart).unwrap(), [1]);
        assert!(load(&p, &all, 20.0, Want::Smart).is_err() && load(&p, &all, 20.0, Want::Keep).is_err());
        assert!(load(&p, &all, 20.0, Want::Pick).unwrap().is_empty());
    }

    #[test]
    fn a_model_is_not_slowed_down_just_to_keep_another() {
        let all = [h(5.0, 1.0, false)];
        let slow = |stay: &[usize]| Ok(((), if stay.is_empty() { 50.0 } else { 12.0 }));
        assert!(make_room(&all, Want::Smart, 50.0, slow, |_, _| false).unwrap().1.is_empty());
        assert_eq!(make_room(&all, Want::Keep, 50.0, slow, |_, _| false).unwrap().1, [0]);
        // The second was not asked for, so it goes; the first is in use.
        let two = [h(5.0, 1.0, false), h(5.0, 1.0, false)];
        assert_eq!(make_room(&two, Want::Keep, 50.0, slow, |_, _| false).unwrap().1, [0]);
    }

    #[test]
    fn a_model_others_cover_goes_first() {
        let (p, all) = (pc(24.0, 64.0, false), [h(8.0, 0.5, false), h(6.0, 0.5, false)]);
        let fits = |stay: &[usize]| {
            let free = beside(&p, &all, stay, (99.0, 99.0), Want::Smart).gpu.unwrap().vram_free;
            if free >= 12.0 { Ok(((), 50.0)) } else { Err("full".into()) }
        };
        // Either would do. The first was used last, but adds nothing to the others.
        assert_eq!(make_room(&all, Want::Smart, 50.0, fits, |i, _| i == 0).unwrap().1, [1]);
        assert_eq!(make_room(&all, Want::Smart, 50.0, fits, |_, _| false).unwrap().1, [0]);
    }

    #[test]
    fn a_set_covers_different_tasks() {
        // General, coding, images.
        let s = [vec![60.0, 40.0, 0.0], vec![55.0, 45.0, 0.0], vec![40.0, 75.0, 0.0], vec![35.0, 30.0, 50.0]];
        assert_eq!(complement(&s, vec![], |_, _| true), [0, 3, 2]);
        // The second all-rounder is never added; one that does not fit is left out.
        assert_eq!(complement(&s, vec![], |_, new| new != 3), [0, 2]);
        assert_eq!(complement(&s, vec![1], |_, _| true)[0], 1);
        assert_eq!(adds(&s[2], &[&s[0]]), [1]);
    }

    #[test]
    fn other_programs_and_shared_memory_count() {
        let all = [h(4.0, 4.0, true), h(2.0, 2.0, false)];
        // Only 1 GiB is free at the moment, plus the 2 that closing the second gives back.
        assert_eq!(beside(&pc(6.0, 32.0, false), &all, &[0], (1.0, 0.0), Want::Keep).ram_free, 3.0);
        let p = beside(&pc(20.0, 32.0, true), &all, &[0, 1], (99.0, 99.0), Want::Smart);
        assert_eq!((p.ram_free, p.gpu.unwrap().vram_free), (24.0, 14.0));
    }
}
