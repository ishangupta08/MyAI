//! Recommends two options for the things the user wants to do: the most accurate and a
//! faster one. Each is a single model, or a few smaller ones if they serve better together. A small basic model comes along
//! for everyday questions and to split up bigger requests.
//!
//! The two cards at the top of the Models page come from here. In order, `pick`:
//!
//! 1. scores every model for the chosen tasks (`scores`),
//! 2. finds the best single model, to compare with (`single`),
//! 3. tries every pair and trio, and keeps one only if it clearly beats that single model (`sensible`,
//! `load`),
//! 4. takes the most accurate of all candidates (`finest`) and the best trade between speed and
//! accuracy among the rest (`seconds`),
//! 5. adds a small all-rounder to each if there is room for it.

use crate::catalogue::{Catalogue, File, Model};
use crate::fit::{self, Place, Plan, Row, Rules};
use crate::hw::{GIB, Profile};
use crate::together::{self, CLEARLY, QUICK, Want};
use serde::Serialize;

/// Tasks with published tests. For others a model's own claim has to do.
pub const TESTED: [&str; 4] = ["General", "Coding", "Maths", "Images"];
/// A team must score this much more on average, or be this many times as fast
/// without being worse at anything. Otherwise one model is simpler.
const GAIN: f64 = 5.0;
/// The same choice, by speed: how many times as fast.
const FASTER: f64 = 1.5;
/// Scores this close are treated as equal.
const TIE: f64 = 3.0;
/// Each member must add this much to the average.
const WORTH: f64 = 2.0;

/// The basic model's largest file, in bytes, and lowest general score.
const BASIC: u64 = 3_500_000_000;
/// See above: the lowest general score for a basic model.
const ABLE: f64 = 40.0;

/// A score per task, and whether there is evidence: a test, or for tasks without
/// tests the publisher's claim.
type Scores = Vec<(f64, bool)>;

/// The tasks to pick for, and how much each counts.
/// "Nothing chosen" is turned into all tested tasks with equal weight.
struct Goal {
    tasks: Vec<&'static str>,
    weight: Vec<f64>,
}

impl Goal {
    /// Nothing chosen means everything with tests. Being good in general always counts a bit.
    fn new(wants: &[&'static str]) -> Goal {
        let special: Vec<_> = wants.iter().copied().filter(|t| *t != "General").collect();
        if wants.is_empty() {
            return Goal { tasks: TESTED.to_vec(), weight: vec![0.25; 4] };
        }
        let general = if wants.contains(&"General") { 1.0 } else { 0.5 };
        let all = general + special.len() as f64;
        let weight = std::iter::once(general / all).chain(special.iter().map(|_| 1.0 / all)).collect();
        Goal { tasks: std::iter::once("General").chain(special).collect(), weight }
    }

    /// The weighted average of the task scores: the "accuracy" on the card.
    fn total(&self, s: &Scores) -> f64 {
        s.iter().zip(&self.weight).map(|(x, w)| x.0 * w).sum()
    }
}

/// One model in an option. Most options have a single one.
#[derive(Serialize)]
pub struct Member {
    pub id: String,
    pub quant: String,
    pub bytes: u64,
    pub plan: Plan,
    /// What this one is in the team for.
    pub tasks: Vec<&'static str>,
    /// Loads its extra file for images.
    pub images: bool,
    /// Handles everyday questions and splits up bigger requests.
    pub basic: bool,
}

impl Member {
    /// What this member is for, in words: "coding, maths, everyday questions and …".
    pub fn jobs(&self) -> String {
        let basic = self.basic.then_some("everyday questions and splitting up big requests");
        self.tasks.iter().map(|t| t.to_lowercase()).chain(basic.map(String::from)).collect::<Vec<_>>().join(", ")
    }
}

/// The score for one task, as shown in small print on the card.
#[derive(Serialize)]
pub struct Level {
    pub task: &'static str,
    pub score: f64,
    /// False if only expected from its other results.
    pub tested: bool,
}

/// The heading of the card.
#[derive(Clone, Copy, PartialEq, Serialize)]
pub enum Kind {
    Accurate,
    Faster,
    /// Nothing decent is faster, so simply the next best.
    Second,
}

/// One card: its models and the two numbers the user compares.
#[derive(Serialize)]
pub struct Choice {
    pub kind: Kind,
    pub members: Vec<Member>,
    /// Out of 100, over the chosen tasks.
    pub accuracy: f64,
    pub tested: bool,
    /// Tokens per second of the slowest one that does the chosen tasks.
    pub speed: f64,
    pub scores: Vec<Level>,
}

/// Scores for all of `rows`. A skill nobody tested is expected to follow the general
/// level, and a tested one far above what its size usually reaches is cut back.
fn scores(c: &Catalogue, rows: &[Row], goal: &Goal, eyes: impl Fn(&Model) -> u64) -> Vec<Scores> {
    let quality = fit::quality(c);
    let mut seen = std::collections::HashSet::new();
    let known: Vec<&Model> = c.models.iter()
        .filter(|m| m.params > 0 && seen.insert(m.original.as_deref().unwrap_or(&m.id))).collect();
    // A line, and how far the points usually are from it.
    let trend = |points: Vec<(f64, f64)>| fit::line(&points).map(|(a, b)| {
        let off: f64 = points.iter().map(|(x, s)| (s - a * x - b).powi(2)).sum();
        (a, b, (off / points.len() as f64).sqrt())
    });
    // The logarithm of the size, because each doubling adds about the same number of points.
    let size = |m: &Model| (m.params.max(1) as f64).ln();
    let usual = trend(known.iter().filter_map(|m| Some((size(m), fit::quality_of(&quality, m)?))).collect());
    // Two trends per task: what models of a size usually reach (`cap`), and what a model's general
    // level lets one expect for this task (`expect`).
    let lines: Vec<_> = goal.tasks.iter().map(|t| {
        let sizes = known.iter().filter_map(|m| Some((size(m), *m.skills.get(*t)?))).collect();
        let levels = known.iter().filter_map(|m| Some((fit::quality_of(&quality, m)?, *m.skills.get(*t)?))).collect();
        (trend(sizes), trend(levels))
    }).collect();
    // As for the best single model: one test is not enough where others have two.
    let two = rows.iter().any(|r| r.quality.is_some() && r.model.scores.len() >= 2);
    rows.iter().map(|r| {
        let m = r.model;
        let general = r.quality.filter(|_| m.scores.len() >= 2 || !two);
        goal.tasks.iter().zip(&lines).map(|(t, (cap, expect))| match (*t, m.skills.get(*t)) {
            ("General", _) => (general.unwrap_or(0.0), general.is_some()),
            ("Images", _) if eyes(m) == 0 => (0.0, true),
            (_, Some(s)) => (cap.map_or(*s, |(a, b, off)| s.min(a * size(m) + b + off)), true),
            // Expected with care, so that a real test is worth more.
            (t, None) if TESTED.contains(&t) =>
                (general.zip(*expect).map_or(0.0, |(g, (a, b, off))| (a * g + b - off).clamp(0.0, 100.0)), false),
            (t, None) => {
                let level = general.or(usual.map(|(a, b, off)| a * size(m) + b - off)).unwrap_or(30.0);
                match m.tasks.iter().position(|x| x == t) {
                    Some(0) => ((level + 15.0).min(100.0), true),
                    Some(_) => ((level + 8.0).min(100.0), true),
                    None if t == "Video" || t == "Audio" => (0.0, true),
                    None => (level, false),
                }
            }
        }).collect()
    }).collect()
}

/// The member that is best at each task.
fn roles(set: &[usize], s: &[Scores]) -> Vec<usize> {
    (0..s[set[0]].len()).map(|t| *set.iter().rev().max_by(|a, b| s[**a][t].0.total_cmp(&s[**b][t].0)).unwrap()).collect()
}

/// Accuracy of a set, with every task done by the member that does it best.
fn mean(set: &[usize], s: &[Scores], goal: &Goal) -> f64 {
    goal.total(&roles(set, s).iter().enumerate().map(|(t, i)| s[*i][t]).collect())
}

/// Every member earns its place with a test result, and nothing gets clearly worse than `one`.
fn sensible(set: &[usize], one: &Scores, s: &[Scores], goal: &Goal) -> bool {
    let best = roles(set, s);
    let earns = |i: &usize| {
        let without: Vec<usize> = set.iter().filter(|x| *x != i).copied().collect();
        (0..best.len()).any(|t| best[t] == *i && s[*i][t].1) && mean(set, s, goal) - mean(&without, s, goal) >= WORTH
    };
    (0..best.len()).all(|t| s[best[t]][t].0 > one[t].0 - CLEARLY) && set.iter().all(earns)
}

/// Fast enough to accept: quick in any case, or not much slower than the single best model.
fn quick(slowest: f64, one: f64) -> bool {
    slowest >= QUICK || slowest >= one * 0.8
}

/// Loads the whole set at once. Lighter versions are used if that keeps all on the graphics card.
fn load(p: &Profile, r: &Rules, models: &[Model]) -> Option<Vec<(String, u64, Plan)>> {
    let slowest = |x: &[(String, u64, Plan)]| x.iter().map(|m| m.2.speed[1]).fold(f64::MAX, f64::min);
    let mut found: Option<Vec<_>> = None;
    // The lightest first: if those don't fit, nothing does.
    let mut fits = true;
    for bits in [4, 8, 6, 5, 4] {
        if !fits {
            break;
        }
        let (mut held, mut out) = (vec![], vec![]);
        for m in models {
            let stay: Vec<usize> = (0..held.len()).collect();
            let mut free = together::beside(p, &held, &stay, (f64::INFINITY, f64::INFINITY), Want::Keep);
            free.disk_free -= out.iter().map(|x: &(String, u64, Plan)| x.1 as f64 / GIB).sum::<f64>();
            let mut m = m.clone();
            // Some come only in heavier versions.
            let least = m.files.iter().map(|f| f.bits).min().unwrap_or(0);
            m.files.retain(|f| f.bits <= bits.max(least));
            let Ok((f, plan)) = fit::choose(&free, &m, r) else { break };
            held.push(together::held(&plan, p, true));
            out.push((f.quant.clone(), f.bytes, plan));
        }
        if out.len() < models.len() {
            fits = bits != 4;
            continue;
        }
        // On the first round, heavier versions may still fit as well.
        if out.iter().all(|x| x.2.place == Place::Gpu) && (found.is_some() || bits != 4) {
            return Some(out);
        }
        if found.as_ref().is_none_or(|x| slowest(&out) > slowest(x)) {
            found = Some(out);
        }
    }
    found
}

/// The best single model for these tasks: like `fit::best`, the fastest of those about as good.
fn single(rows: &[Row], s: &[Scores], goal: &Goal, r: &Rules) -> Option<usize> {
    let sure = |i: &usize| rows[*i].plan.speed[0] >= r.min_speed;
    let known: Vec<usize> = (0..rows.len()).filter(|&i| s[i].iter().any(|x| x.1 && x.0 > 0.0)).collect();
    let any = known.iter().any(sure);
    let pool: Vec<usize> = known.into_iter().filter(|i| sure(i) || !any).collect();
    let top = pool.iter().map(|&i| goal.total(&s[i])).fold(f64::MIN, f64::max);
    let close: Vec<usize> = pool.into_iter().filter(|&i| goal.total(&s[i]) >= top - TIE).collect();
    let speed = |i: usize| rows[i].plan.speed[1];
    let fastest = close.iter().map(|&i| speed(i)).fold(0.0, f64::max);
    close.into_iter().filter(|&i| speed(i) >= fastest * 0.9).max_by(|&a, &b| goal.total(&s[a]).total_cmp(&goal.total(&s[b])))
}

/// Version, file size and plan of each model in a set.
type Loaded = Vec<(String, u64, Plan)>;

/// Twice the speed is worth this many points of accuracy, up to a speed nobody can read at.
const DOUBLE: f64 = 10.0;
/// Tokens per second. Beyond this, more speed earns no points.
const PLENTY: f64 = 100.0;
/// The faster option may be this much less accurate, and must be this much faster.
const LOSS: f64 = 25.0;
/// See above: how much faster the faster option must be.
const NOTABLY: f64 = 1.2;

/// The most accurate of the first `full` entries of (accuracy, speed); near ties go by speed.
fn finest(all: &[(f64, f64)], full: usize) -> Option<usize> {
    let all = &all[..full];
    let top = all.iter().map(|x| x.0).fold(f64::MIN, f64::max);
    let near = || (0..all.len()).filter(|&i| all[i].0 >= top - 1.5);
    let fastest = near().map(|i| all[i].1).fold(0.0, f64::max);
    near().filter(|&i| all[i].1 >= fastest * 0.9).max_by(|&a, &b| all[a].partial_cmp(&all[b]).unwrap())
}

/// The rest as a second option, best first: good trades among the faster ones, then others.
fn seconds(all: &[(f64, f64)], first: usize) -> Vec<(usize, Kind)> {
    let one = all[first];
    let mut out: Vec<_> = (0..all.len()).filter(|&i| i != first).map(|i| {
        let (score, speed) = all[i];
        let decent = score >= one.0 - LOSS;
        let kind = if speed >= one.1 * NOTABLY { Kind::Faster } else { Kind::Second };
        (decent, decent && kind == Kind::Faster, score + DOUBLE * speed.min(PLENTY).log2(), i, kind)
    }).collect();
    out.sort_by(|a, b| (b.0, b.1, b.2).partial_cmp(&(a.0, a.1, a.2)).unwrap());
    out.into_iter().map(|x| (x.3, x.4)).collect()
}

/// Two options for this computer and `wants`; nothing means a bit of everything.
/// `eyes` gives the size of a model's extra file for images, or 0.
pub fn pick(p: &Profile, c: &Catalogue, rows: &[Row], r: &Rules, wants: &[&'static str], eyes: impl Fn(&Model) -> u64) -> Vec<Choice> {
    let goal = Goal::new(wants);
    let s = scores(c, rows, &goal, &eyes);
    let Some(best) = fit::best(rows, r) else { return vec![] };
    let place = |x: &Row| rows.iter().position(|y| y.model.id == x.model.id);
    let one = if wants.is_empty() { None } else { single(rows, &s, &goal, r) }.or_else(|| place(best));
    let Some(one) = one else { return vec![] };
    let alone = s[one].clone();
    let solo = goal.total(&alone);
    let view = goal.tasks.iter().position(|t| *t == "Images");
    // Models with something to show for at least one of the tasks.
    let useful: Vec<usize> = (0..rows.len()).filter(|&i| s[i].iter().any(|x| x.1 && x.0 > 0.0)).collect();
    let quality = fit::quality(c);
    // Small all-rounders, best first.
    let general = |i: usize| fit::quality_of(&quality, rows[i].model).filter(|q| *q >= ABLE && rows[i].model.scores.len() >= 2);
    let mut basics: Vec<usize> = (0..rows.len()).filter(|&i| general(i).is_some()).collect();
    basics.sort_by(|&a, &b| general(b).partial_cmp(&general(a)).unwrap());
    let mut needed = useful.clone();
    needed.extend(basics.iter().chain([&one]).filter(|i| !useful.contains(i)));
    needed.dedup();
    // Only what planning needs, so trying many sets is quick.
    let light: std::collections::HashMap<usize, Model> = needed.iter().map(|&i| {
        let mut m = Model { files: vec![], ..rows[i].model.clone() };
        m.files = rows[i].model.files.iter().filter(|f| f.bits >= r.min_bits && f.bits <= 8)
            .map(|f| File { quant: f.quant.clone(), parts: vec![], ..*f }).collect();
        (i, m)
    }).collect();
    let smallest = |i: usize| light[&i].files.iter().map(|f| f.bytes as f64 / GIB).fold(f64::INFINITY, f64::min);
    let least: std::collections::HashMap<usize, f64> = needed.iter().map(|&i| (i, smallest(i))).collect();
    let room = p.ram_free + p.gpu.as_ref().filter(|g| !g.unified).map_or(0.0, |g| g.vram_free);
    // All pairs and trios. That can be a great many, so sets that cannot fit or cannot win are dropped
    // before the slow part, planning them together.
    let mut sets = vec![];
    for (n, &a) in useful.iter().enumerate() {
        for (k, &b) in useful.iter().enumerate().skip(n + 1) {
            sets.push(vec![a, b]);
            sets.extend(useful[k + 1..].iter().map(|&c| vec![a, b, c]));
        }
    }
    sets.retain(|x| x.iter().map(|i| least[i]).sum::<f64>() < room && mean(x, &s, &goal) >= solo - TIE && sensible(x, &alone, &s, &goal));
    let mut sets: Vec<_> = sets.into_iter().map(|x| (mean(&x, &s, &goal), x)).collect();
    sets.sort_by(|a, b| b.0.total_cmp(&a.0));

    // The models of a set, with the file for images only for the one that will read images.
    let models = |set: &[usize], best: &[usize]| -> Vec<Model> {
        set.iter().map(|&i| {
            let mut m = light[&i].clone();
            m.vision_bytes = if view.is_some_and(|t| best[t] == i) { eyes(rows[i].model) } else { 0 };
            m
        }).collect()
    };
    // Best score first. The search stops as soon as the scores fall behind a set that works.
    let mut pick: Option<((std::cmp::Reverse<usize>, f64), Vec<usize>, Vec<_>)> = None;
    let mut top = f64::MIN;
    for (score, mut set) in sets {
        // About as good as the best one that fits: then fewer and faster is better.
        if score < top - 1.5 {
            break;
        }
        let best = roles(&set, &s);
        // The all-rounder gets the first choice of memory.
        set.sort_by_key(|i| *i != best[0]);
        let Some(plans) = load(p, r, &models(&set, &best)) else { continue };
        let slowest = plans.iter().map(|x| x.2.speed[1]).fold(f64::MAX, f64::min);
        // A better answer that takes far longer is no improvement.
        if !quick(slowest, rows[one].plan.speed[1]) {
            continue;
        }
        let equal = (0..best.len()).all(|t| s[best[t]][t].0 >= alone[t].0 - TIE);
        if score < solo + GAIN && !(equal && slowest >= rows[one].plan.speed[1] * FASTER) {
            continue;
        }
        top = top.max(score);
        let rank = (std::cmp::Reverse(set.len()), slowest);
        if pick.as_ref().is_none_or(|x| rank > x.0) {
            pick = Some((rank, set, plans));
        }
    }
    // All single models that surely run well enough, and the set.
    let plain = |i: usize| (vec![i], vec![(rows[i].quant.to_string(), rows[i].bytes, rows[i].plan.clone())]);
    let sure = |i: &usize| rows[*i].plan.speed[0] >= r.min_speed;
    let any = useful.iter().any(sure);
    let mut all: Vec<(Vec<usize>, Loaded)> = useful.iter().copied().filter(|i| sure(i) || !any).map(plain).collect();
    if all.is_empty() {
        all.push(plain(one));
    }
    all.extend(pick.map(|x| (x.1, x.2)));
    let full = all.len();
    // Their lightest versions, for the faster option.
    for &i in &useful {
        let mut m = models(&[i], &vec![i; goal.tasks.len()]).remove(0);
        let least = m.files.iter().map(|f| f.bits).min();
        m.files.retain(|f| Some(f.bits) == least);
        if let Ok((f, plan)) = fit::choose(p, &m, r) && plan.speed[0] >= r.min_speed {
            all.push((vec![i], vec![(f.quant.clone(), f.bytes, plan)]));
        }
    }
    let speed = |plans: &Loaded| plans.iter().map(|x| x.2.speed[1]).fold(f64::MAX, f64::min);
    // From here on each candidate is two numbers: accuracy and speed.
    let marks: Vec<_> = all.iter().map(|(set, plans)| (mean(set, &s, &goal), speed(plans))).collect();

    // Small enough in its lightest version, even if a better one fits here.
    let small = |i: &usize| least[i] * GIB <= BASIC as f64;
    // Fills in a card, with a small all-rounder if one fits without slowing the others down.
    let finish = |(set, plans): (Vec<usize>, Loaded), kind: Kind| {
        let (mut set, mut plans) = (set, plans);
        let best = roles(&set, &s);
        let accuracy = mean(&set, &s, &goal);
        let mut basic = set.iter().copied().find(|i| basics.contains(i) && small(i));
        let doing = set.len();
        if basic.is_none() {
            // One more, if it slows nothing down much.
            for &b in basics.iter().filter(|b| small(b)) {
                let with: Vec<usize> = set.iter().copied().chain([b]).collect();
                let mut both = models(&with, &best);
                // Never a heavier version than the one already chosen.
                for (m, had) in both.iter_mut().zip(&plans) {
                    m.files.retain(|f| f.bytes <= had.1);
                }
                let Some(all) = load(p, r, &both) else { continue };
                let fine = plans.iter().zip(&all).all(|(x, y)| y.2.speed[1] >= x.2.speed[1] * 0.8 || y.2.speed[1] >= QUICK);
                let last = all.last().unwrap();
                if fine && last.1 <= BASIC && last.2.speed[1] >= QUICK.min(plans[0].2.speed[1]) {
                    (set, plans, basic) = (with, all, Some(b));
                    break;
                }
            }
        }
        let speed = plans[..doing].iter().map(|x| x.2.speed[1]).fold(f64::MAX, f64::min);
        let scores: Vec<Level> = (0..best.len()).map(|t| {
            let (score, known) = s[best[t]][t];
            Level { task: goal.tasks[t], score, tested: known && TESTED.contains(&goal.tasks[t]) }
        }).collect();
        let members = set.into_iter().zip(plans).map(|(i, (quant, bytes, plan))| Member {
            id: rows[i].model.id.clone(), quant, bytes, plan,
            tasks: (0..best.len()).filter(|&t| best[t] == i && s[i][t].0 > 0.0).map(|t| goal.tasks[t]).collect(),
            images: view.is_some_and(|t| best[t] == i) && eyes(rows[i].model) > 0, basic: basic == Some(i),
        }).collect();
        Choice { kind, members, accuracy, tested: scores.iter().all(|x| x.tested), speed, scores }
    };
    let Some(first) = finest(&marks, full) else { return vec![] };
    let ids = |c: &Choice| c.members.iter().map(|m| m.id.clone()).collect::<std::collections::BTreeSet<_>>();
    let one = finish(all[first].clone(), Kind::Accurate);
    // Really another option, not the same models again.
    let other = seconds(&marks, first).into_iter()
        .filter(|(i, _)| all[*i].0 != all[first].0).map(|(i, kind)| finish(all[i].clone(), kind)).find(|c| ids(c) != ids(&one))
        // The basic model may have changed the speeds.
        .map(|c| Choice { kind: if c.speed >= one.speed * NOTABLY { Kind::Faster } else { Kind::Second }, ..c });
    [one].into_iter().chain(other).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: [f64; 4]) -> Scores {
        v.iter().map(|x| (*x, true)).collect()
    }

    #[test]
    fn members_must_earn_their_place() {
        let mut all = [s([80.0, 50.0, 60.0, 0.0]), s([60.0, 75.0, 50.0, 0.0]), s([50.0, 20.0, 30.0, 70.0]), s([79.0, 49.0, 59.0, 0.0])];
        let one = all[0].clone();
        let goal = Goal::new(&[]);
        assert!(sensible(&[0, 1], &one, &all, &goal) && sensible(&[0, 1, 2], &one, &all, &goal));
        // Adds nothing to the first.
        assert!(!sensible(&[0, 3], &one, &all, &goal));
        // Nobody left who is good in general.
        assert!(!sensible(&[1, 2], &one, &all, &goal));
        // Only expected to be good at coding, never tested.
        all[1][1].1 = false;
        assert!(!sensible(&[0, 1], &one, &all, &goal));
    }

    #[test]
    fn the_wish_decides_and_a_basic_model_comes_along() {
        let make = |id: &str, gib: f64, general: f64, tasks: &[&str]| {
            let mut m = fit::tests::model(gib, 4);
            m.id = id.into();
            m.params = (gib * 2e9) as u64;
            if general > 0.0 {
                m.scores = [("GPQA".to_string(), general), ("MMLU-Pro".to_string(), general)].into();
            }
            m.tasks = tasks.iter().map(|t| t.to_string()).collect();
            m
        };
        let c = Catalogue {
            models: vec![make("a/big", 9.0, 85.0, &["General"]), make("a/doctor", 9.0, 84.0, &["Medical"]), make("a/small", 2.0, 60.0, &["General"])],
            ..Default::default()
        };
        let r = Rules { context: 8192, min_speed: 8.0, min_bits: 4, speeds: vec![], used: vec![] };
        let ids = |vram: f64, wants: &[&'static str]| {
            let p = fit::tests::machine(vram, 4.0);
            let x = pick(&p, &c, &fit::recommend(&p, &c, &r), &r, wants, |_| 0);
            x[0].members.iter().map(|m| (m.id.clone(), m.basic)).collect::<Vec<_>>()
        };
        assert_eq!(ids(20.0, &[]), [("a/big".into(), false), ("a/small".into(), true)]);
        assert_eq!(ids(20.0, &["Medical"]), [("a/doctor".into(), false), ("a/small".into(), true)]);
        // No room for the small one as well.
        assert_eq!(ids(12.0, &["Medical"]), [("a/doctor".into(), false)]);
        // The small one is all that fits, so it does both.
        assert_eq!(ids(5.0, &["Medical"]), [("a/small".into(), true)]);
    }

    #[test]
    fn two_options_trade_accuracy_for_speed() {
        use Kind::*;
        let next = |all: &[(f64, f64)]| seconds(all, finest(all, all.len()).unwrap())[0];
        // Slow and best; twice as fast and nearly as good; very fast but poor.
        assert!(next(&[(80.0, 20.0), (74.0, 45.0), (40.0, 300.0)]) == (1, Faster));
        // A little more speed does not make up for a lot of accuracy.
        assert!(next(&[(80.0, 20.0), (60.0, 60.0), (75.0, 50.0)]) == (2, Faster));
        // The best is also the fastest: then simply the next best.
        assert!(next(&[(80.0, 90.0), (70.0, 50.0), (60.0, 50.0)]) == (1, Second));
        // Nothing comes close: still a second one.
        assert!(next(&[(80.0, 20.0), (30.0, 60.0)]) == (1, Faster));
        assert_eq!(finest(&[(80.0, 20.0), (79.0, 21.0), (79.0, 40.0)], 2), Some(0));
    }

    #[test]
    fn no_member_may_be_far_slower() {
        assert!(quick(25.0, 150.0) && quick(12.0, 14.0));
        assert!(!quick(10.0, 150.0) && !quick(9.0, 14.0));
    }

    #[test]
    fn a_team_is_named_only_if_it_fits_and_helps() {
        let make = |id: &str, gib: f64, general: f64, coding: Option<f64>| {
            let mut m = fit::tests::model(gib, 4);
            m.id = id.into();
            m.params = (gib * 2e9) as u64;
            if general > 0.0 {
                m.scores = [("GPQA".to_string(), general), ("MMLU-Pro".to_string(), general)].into();
            }
            m.skills = coding.map(|x| ("Coding".to_string(), x)).into_iter().collect();
            m
        };
        let c = Catalogue {
            models: vec![make("a/all", 4.0, 70.0, Some(30.0)), make("a/code", 4.0, 0.0, Some(70.0)), make("a/weak", 4.0, 0.0, Some(32.0))],
            ..Default::default()
        };
        let r = Rules { context: 8192, min_speed: 8.0, min_bits: 4, speeds: vec![], used: vec![] };
        let team = |c: &Catalogue, vram: f64| {
            let p = fit::tests::machine(vram, 4.0);
            let rows = fit::recommend(&p, c, &r);
            let x = pick(&p, c, &rows, &r, &[], |_| 0);
            let first = &x[0].members;
            assert_eq!(first[0].id, "a/all");
            (first.len() > 1).then(|| first.iter().map(|m| (m.id.clone(), m.tasks.clone())).collect::<Vec<_>>())
        };
        let both = team(&c, 16.0).unwrap();
        assert_eq!(both, [("a/all".into(), vec!["General"]), ("a/code".into(), vec!["Coding"])]);
        // Room for one only.
        assert!(team(&c, 7.0).is_none());
        // A member that comes only in a heavy version still counts.
        let mut heavy = Catalogue { models: c.models.clone(), ..Default::default() };
        heavy.models[1].files[0].bits = 8;
        assert_eq!(team(&heavy, 16.0).unwrap(), both);
    }
}
