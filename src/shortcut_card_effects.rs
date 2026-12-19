//! Pointer-driven shortcut animation state. Only active transitions request redraws.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const HOVER_TIME: Duration = Duration::from_millis(130);
const PRESS_TIME: Duration = Duration::from_millis(75);
const CLICK_TIME: Duration = Duration::from_millis(210);
const LAUNCH_DELAY: Duration = Duration::from_millis(120);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct IconKey {
    pub card: u32,
    pub path: PathBuf,
}
impl IconKey {
    pub fn new(card: u32, path: &Path) -> Self {
        Self {
            card,
            path: path.to_path_buf(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct IconPose {
    pub scale: f32,
    pub glow: f32,
}
impl IconPose {
    pub const REST: Self = Self {
        scale: 1.0,
        glow: 0.0,
    };
    const HOVER: Self = Self {
        scale: 1.08,
        glow: 0.64,
    };
    const PRESS: Self = Self {
        scale: 0.91,
        glow: 0.82,
    };
    const PEAK: Self = Self {
        scale: 1.15,
        glow: 1.0,
    };

    fn interpolate(self, to: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let eased = t * t * (3.0 - 2.0 * t);
        Self {
            scale: self.scale + (to.scale - self.scale) * eased,
            glow: self.glow + (to.glow - self.glow) * eased,
        }
    }
}

struct Motion {
    from: IconPose,
    to: IconPose,
    started: Instant,
    duration: Duration,
    pop: bool,
}
impl Motion {
    fn pose(&self, now: Instant) -> IconPose {
        let t = (now.saturating_duration_since(self.started).as_secs_f32()
            / self.duration.as_secs_f32())
        .clamp(0.0, 1.0);
        if self.pop {
            if t < 0.43 {
                self.from.interpolate(IconPose::PEAK, t / 0.43)
            } else {
                IconPose::PEAK.interpolate(self.to, (t - 0.43) / 0.57)
            }
        } else {
            self.from.interpolate(self.to, t)
        }
    }
    fn finished(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.started) >= self.duration
    }
}

struct PendingLaunch {
    path: PathBuf,
    due: Instant,
}

#[derive(Default)]
pub(crate) struct Effects {
    hovered: Option<IconKey>,
    pressed: Option<IconKey>,
    motions: HashMap<IconKey, Motion>,
    launches: Vec<PendingLaunch>,
}

impl Effects {
    fn resting_pose(&self, key: &IconKey) -> IconPose {
        if self.pressed.as_ref() == Some(key) {
            IconPose::PRESS
        } else if self.hovered.as_ref() == Some(key) {
            IconPose::HOVER
        } else {
            IconPose::REST
        }
    }
    pub fn pose(&self, key: &IconKey, now: Instant) -> IconPose {
        self.motions
            .get(key)
            .map_or_else(|| self.resting_pose(key), |motion| motion.pose(now))
    }
    fn transition(
        &mut self,
        key: IconKey,
        from: IconPose,
        now: Instant,
        duration: Duration,
        pop: bool,
    ) {
        let to = self.resting_pose(&key);
        if from == to && !pop {
            self.motions.remove(&key);
            return;
        }
        self.motions.insert(
            key,
            Motion {
                from,
                to,
                started: now,
                duration,
                pop,
            },
        );
    }

    pub fn hover(&mut self, next: Option<IconKey>, now: Instant) {
        if self.hovered == next {
            return;
        }
        let old = self.hovered.clone().map(|key| {
            let pose = self.pose(&key, now);
            (key, pose)
        });
        let new = next.clone().map(|key| {
            let pose = self.pose(&key, now);
            (key, pose)
        });
        self.hovered = next;
        if let Some((key, from)) = old {
            self.transition(key, from, now, HOVER_TIME, false);
        }
        if let Some((key, from)) = new {
            self.transition(key, from, now, HOVER_TIME, false);
        }
    }

    pub fn leave(&mut self, card: u32, now: Instant) {
        if self.pressed.is_none() && self.hovered.as_ref().is_some_and(|key| key.card == card) {
            self.hover(None, now);
        }
    }

    pub fn press(&mut self, key: IconKey, now: Instant) {
        self.hover(Some(key.clone()), now);
        let from = self.pose(&key, now);
        self.pressed = Some(key.clone());
        self.transition(key, from, now, PRESS_TIME, false);
    }

    pub fn release(&mut self, clicked: Option<IconKey>, now: Instant) {
        let old = self.pressed.clone().map(|key| {
            let pose = self.pose(&key, now);
            (key, pose)
        });
        self.pressed = None;
        self.hover(clicked.clone(), now);
        if let Some((key, from)) = old {
            let pop = clicked.as_ref() == Some(&key);
            self.transition(
                key,
                from,
                now,
                if pop { CLICK_TIME } else { HOVER_TIME },
                pop,
            );
        }
        if let Some(key) = clicked {
            // Let the launch feedback become visible before the application takes focus.
            self.launches.push(PendingLaunch {
                path: key.path,
                due: now + LAUNCH_DELAY,
            });
        }
    }

    pub fn cancel(&mut self, now: Instant) {
        self.release(None, now);
    }

    pub fn reset_visuals(&mut self) -> bool {
        let changed = self.hovered.is_some() || self.pressed.is_some() || !self.motions.is_empty();
        self.hovered = None;
        self.pressed = None;
        self.motions.clear();
        changed
    }

    pub fn animating_card(&self, id: u32) -> bool {
        self.motions.keys().any(|key| key.card == id)
    }

    pub fn finish_frames(&mut self, now: Instant) {
        self.motions.retain(|_, motion| !motion.finished(now));
    }

    pub fn next_repaint(&self, now: Instant) -> Option<Duration> {
        let launch = self
            .launches
            .iter()
            .map(|pending| pending.due.saturating_duration_since(now))
            .min();
        if self.motions.is_empty() {
            launch
        } else {
            Some(
                launch
                    .unwrap_or(Duration::from_millis(16))
                    .min(Duration::from_millis(16)),
            )
        }
    }

    pub fn take_launches(&mut self, now: Instant) -> Vec<PathBuf> {
        let mut due = Vec::new();
        self.launches.retain(|pending| {
            if pending.due <= now {
                due.push(pending.path.clone());
                false
            } else {
                true
            }
        });
        due
    }

    pub fn retain(&mut self, exists: impl Fn(&IconKey) -> bool) {
        self.motions.retain(|key, _| exists(key));
        if self.hovered.as_ref().is_some_and(|key| !exists(key)) {
            self.hovered = None;
        }
        if self.pressed.as_ref().is_some_and(|key| !exists(key)) {
            self.pressed = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_animates_in_and_out_then_stops_repainting() {
        let now = Instant::now();
        let key = IconKey::new(1, Path::new("app.lnk"));
        let mut fx = Effects::default();
        fx.hover(Some(key.clone()), now);
        assert_eq!(fx.pose(&key, now), IconPose::REST);
        assert!(fx.pose(&key, now + HOVER_TIME / 2).scale > 1.0);
        fx.finish_frames(now + HOVER_TIME);
        assert_eq!(fx.pose(&key, now + HOVER_TIME), IconPose::HOVER);
        assert_eq!(fx.next_repaint(now + HOVER_TIME), None);
        fx.leave(1, now + HOVER_TIME);
        fx.finish_frames(now + HOVER_TIME * 2);
        assert_eq!(fx.pose(&key, now + HOVER_TIME * 2), IconPose::REST);
        assert_eq!(fx.next_repaint(now + HOVER_TIME * 2), None);
    }

    #[test]
    fn click_compresses_pops_and_queues_one_launch_after_feedback() {
        let now = Instant::now();
        let key = IconKey::new(1, Path::new("app.lnk"));
        let mut fx = Effects::default();
        fx.press(key.clone(), now);
        let released = now + PRESS_TIME;
        assert_eq!(fx.pose(&key, released), IconPose::PRESS);
        fx.release(Some(key.clone()), released);
        assert!(fx.pose(&key, released + Duration::from_millis(90)).scale > 1.10);
        assert!(fx
            .take_launches(released + Duration::from_millis(119))
            .is_empty());
        assert_eq!(
            fx.take_launches(released + LAUNCH_DELAY),
            vec![key.path.clone()]
        );
        assert!(fx.take_launches(released + CLICK_TIME).is_empty());
        fx.finish_frames(released + CLICK_TIME);
        assert_eq!(fx.pose(&key, released + CLICK_TIME), IconPose::HOVER);
        assert_eq!(fx.next_repaint(released + CLICK_TIME), None);
    }

    #[test]
    fn drag_cancellation_never_launches_a_shortcut() {
        let now = Instant::now();
        let key = IconKey::new(1, Path::new("app.lnk"));
        let mut fx = Effects::default();
        fx.press(key.clone(), now);
        fx.cancel(now + PRESS_TIME);
        let end = now + PRESS_TIME + HOVER_TIME;
        fx.finish_frames(end);
        assert_eq!(fx.pose(&key, end), IconPose::REST);
        assert!(fx.take_launches(end).is_empty());
        assert_eq!(fx.next_repaint(end), None);
    }
}
