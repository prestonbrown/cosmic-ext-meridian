//! One bar and one time estimate for a whole run: every stage, on every display.

use std::time::Instant;

/// How far a run is. It carries its own time, so a bar can move between two reports.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Progress {
    /// Seconds of work behind, in the current step, and in everything after it.
    spent: f64,
    step: f64,
    later: f64,
    /// The bar and the time left never show less progress than was shown before.
    floor: f32,
    cap: f64,
    since: Instant,
}

impl Progress {
    pub fn begun(&self) -> Instant {
        self.since
    }

    fn within_step(&self, now: Instant) -> f64 {
        now.saturating_duration_since(self.since).as_secs_f64().min(self.step)
    }

    /// 0 to 1.
    pub fn fraction(&self, now: Instant) -> f32 {
        let total = self.spent + self.step + self.later;
        let done = self.spent + self.within_step(now);
        let fraction = if total > 0.0 { done / total } else { 0.0 };
        (fraction as f32).clamp(self.floor, 1.0)
    }

    fn left(&self, now: Instant) -> f64 {
        (self.step + self.later - self.within_step(now)).min(self.cap)
    }

    /// "About 4 minutes left".
    pub fn left_words(&self, now: Instant) -> String {
        match (self.left(now) / 60.0).ceil() as u64 {
            0 | 1 => "Less than a minute left".into(),
            m => format!("About {m} minutes left"),
        }
    }
}

/// What a step takes, in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Work {
    /// Waiting for the user: no progress, however long it lasts.
    Waiting,
    Fixed(f64),
    /// Readings, at the usual speed. The estimate learns how fast this meter and display are.
    Readings(f64),
}

/// Work that comes after a step, in seconds at the usual speed.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Later {
    pub fixed: f64,
    pub readings: f64,
}

#[derive(Debug, Default)]
pub struct Pace {
    spent: f64,
    /// What finished readings should have taken, and what they took.
    expected: f64,
    taken: f64,
    current: Option<(Work, Progress)>,
}

impl Pace {
    /// The usual speed counts as much as this many seconds of readings. Bright patches read
    /// faster than dark ones, so the first few say little about the rest.
    const TRUST: f64 = 300.0;
    /// An estimate that grows by less than this many seconds is not shown as growing.
    const WOBBLE: f64 = 45.0;

    /// Ends the current step and begins the next one.
    pub fn next(&mut self, now: Instant, work: Work, later: Later) -> Progress {
        let (mut floor, mut shown) = (0.0, f64::INFINITY);
        if let Some((before, progress)) = self.current {
            let took = now.saturating_duration_since(progress.since).as_secs_f64();
            floor = progress.fraction(now);
            shown = progress.left(now);
            match before {
                Work::Waiting => {}
                Work::Fixed(_) => self.spent += took,
                Work::Readings(usual) => {
                    self.spent += took;
                    self.expected += usual;
                    self.taken += took;
                }
            }
        }
        let speed = (Self::TRUST + self.taken) / (Self::TRUST + self.expected);
        let step = match work {
            Work::Waiting => 0.0,
            Work::Fixed(s) => s,
            Work::Readings(s) => s * speed,
        };
        let later = later.fixed + later.readings * speed;
        let grew = step + later - shown;
        let progress = Progress {
            spent: self.spent,
            step,
            later,
            floor,
            cap: if grew < Self::WOBBLE { shown } else { f64::INFINITY },
            since: now,
        };
        self.current = Some((work, progress));
        progress
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn one_estimate_holds_through_every_stage_and_never_goes_back() {
        // The stages of a Vivid run on the U4025QW: what is expected, and what each took. The
        // meter is slower on dark patches, which come in the middle.
        let mut steps = vec![
            (Work::Fixed(7.0), 7.0),
            (Work::Waiting, 300.0),
            (Work::Fixed(55.0), 59.0),
        ];
        for (count, took) in [(20, 75.0), (20, 107.0), (20, 101.0), (20, 69.0), (10, 68.0)] {
            steps.extend((0..count).map(|_| (Work::Readings(4.6), took / f64::from(count))));
        }
        steps.push((Work::Fixed(2.0), 1.0));
        steps.extend([(Work::Readings(3.2), 3.2); 16]);

        let begun = Instant::now();
        let at = |s: f64| begun + Duration::from_secs_f64(s);
        let (mut clock, mut pace) = (0.0, Pace::default());
        let (mut shown, mut shown_left, mut biggest) = (0.0, f64::INFINITY, 0f32);
        for (i, (work, took)) in steps.iter().enumerate() {
            let mut later = Later::default();
            for (w, _) in &steps[i + 1..] {
                match w {
                    Work::Waiting => {}
                    Work::Fixed(s) => later.fixed += s,
                    Work::Readings(s) => later.readings += s,
                }
            }
            let p = pace.next(at(clock), *work, later);
            let really: f64 = steps[i..].iter().filter(|s| s.0 != Work::Waiting).map(|s| s.1).sum();
            let off = (p.left(at(clock)) - really).abs();
            assert!(
                off < 45.0,
                "step {i}: {:.0} s shown, {really:.0} s really",
                p.left(at(clock))
            );
            for part in 0..=10 {
                let now = at(clock + took * f64::from(part) / 10.0);
                let (f, left) = (p.fraction(now), p.left(now));
                assert!(f >= shown && left <= shown_left + 1e-9, "step {i} goes back");
                biggest = biggest.max(f - shown);
                (shown, shown_left) = (f, left);
            }
            clock += took;
        }
        assert!(shown > 0.98, "ends at {shown}");
        assert!(biggest < 0.02, "jumps by {biggest}");
    }

    #[test]
    fn a_step_that_overruns_holds_and_more_work_raises_only_the_time() {
        let begun = Instant::now();
        let at = |s| begun + Duration::from_secs(s);
        let mut pace = Pace::default();
        let later = Later {
            fixed: 90.0,
            readings: 0.0,
        };
        let p = pace.next(at(0), Work::Fixed(10.0), later);
        assert_eq!(p.fraction(at(10)), p.fraction(at(60)));
        assert_eq!(p.left_words(at(60)), "About 2 minutes left");
        // Matching sent a display around again.
        let more = pace.next(
            at(60),
            Work::Fixed(10.0),
            Later {
                fixed: 600.0,
                readings: 0.0,
            },
        );
        assert_eq!(more.fraction(at(60)), p.fraction(at(60)));
        assert_eq!(more.left_words(at(60)), "About 11 minutes left");
    }
}
