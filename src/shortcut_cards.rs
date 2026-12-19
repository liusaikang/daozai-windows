//! Native transparent desktop shortcut cards with persistent layout and drag/drop.
use crate::display_layout::{self, Display};
use crate::icons;
use crate::model::{atomic_write, config_dir};
use crate::preview_raster::Raster;
use crate::shortcut_card_effects::{Effects, IconKey, IconPose};
use crate::shortcut_card_window::{self as native, Edges, Event, Window};
use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Stroke, StrokeKind, Vec2};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const CARD_W: f32 = 320.0;
const CARD_H: f32 = 250.0;
const MIN_W: f32 = 190.0;
const MIN_H: f32 = 145.0;
const MAX_W: f32 = 850.0;
const MAX_H: f32 = 650.0;
const CARD_GAP: f32 = 24.0;
const MAX_ITEMS: usize = 12;
const MAX_CARDS: usize = 8;
const LAYOUT_VERSION: u8 = 3;
const ROLL_DURATION: Duration = Duration::from_millis(220);
fn default_width() -> f32 {
    CARD_W
}
fn default_height() -> f32 {
    CARD_H
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shortcut {
    pub path: PathBuf,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub id: u32,
    pub title: String,
    // Physical screen coordinates, including negative coordinates on secondary monitors.
    pub x: f32,
    pub y: f32,
    pub placed: bool,
    pub items: Vec<Shortcut>,
    #[serde(default = "default_width")]
    pub width: f32,
    #[serde(default = "default_height")]
    pub height: f32,
    #[serde(default)]
    pub collapsed: bool,
}
impl Card {
    fn visible_height(&self, progress: f32) -> f32 {
        native::COLLAPSED_HEIGHT + (self.height - native::COLLAPSED_HEIGHT) * progress
    }
    fn extent(&self) -> Vec2 {
        egui::vec2(
            self.width,
            if self.collapsed {
                native::COLLAPSED_HEIGHT
            } else {
                self.height
            },
        )
    }
}

#[derive(Serialize, Deserialize)]
struct File {
    #[serde(default)]
    layout_version: u8,
    cards: Vec<Card>,
}

#[derive(Clone, Copy)]
struct Roll {
    from: f32,
    to: f32,
    started: Instant,
}
impl Roll {
    fn progress(self, now: Instant) -> f32 {
        let t = (now.saturating_duration_since(self.started).as_secs_f32()
            / ROLL_DURATION.as_secs_f32())
        .clamp(0.0, 1.0);
        self.from + (self.to - self.from) * (t * t * (3.0 - 2.0 * t))
    }
    fn finished(self, now: Instant) -> bool {
        now.saturating_duration_since(self.started) >= ROLL_DURATION
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DropTarget {
    card: u32,
    insert: usize,
}

#[derive(Clone, Copy)]
struct ResizeStart {
    origin: Pos2,
    size: Vec2,
    screen: Pos2,
    scale: f32,
    edges: Edges,
}

enum Gesture {
    Toggle {
        id: u32,
    },
    Icon {
        id: u32,
        index: usize,
        start: Pos2,
        cursor: Pos2,
        active: bool,
        target: Option<DropTarget>,
    },
    Resize {
        id: u32,
        start: ResizeStart,
        changed: bool,
    },
}
impl Gesture {
    fn id(&self) -> u32 {
        match self {
            Self::Toggle { id } | Self::Icon { id, .. } | Self::Resize { id, .. } => *id,
        }
    }
}

#[derive(Default)]
struct DragPaint {
    dim_item: Option<usize>,
    insertion: Option<usize>,
    ghost: Option<(PathBuf, Pos2)>,
    poses: HashMap<usize, IconPose>,
}

pub struct Board {
    cards: Vec<Card>,
    windows: HashMap<u32, Window>,
    rolls: HashMap<u32, Roll>,
    gesture: Option<Gesture>,
    renderer: CardRenderer,
    effects: Effects,
}

impl Board {
    pub fn load() -> Self {
        Self {
            cards: read_cards(&store_path()).unwrap_or_else(default_cards),
            windows: HashMap::new(),
            rolls: HashMap::new(),
            gesture: None,
            renderer: CardRenderer::new(),
            effects: Effects::default(),
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, displays: &[Display], visible: bool) {
        native::set_context(ctx);
        let mut dirty = self.handle_events();
        let now = Instant::now();
        for path in self.effects.take_launches(now) {
            launch(&path);
        }
        if !visible || displays.is_empty() {
            dirty |= self.cancel_gesture();
            let reset = self.effects.reset_visuals();
            for window in self.windows.values_mut() {
                window.hide();
                if reset {
                    window.dirty = true;
                }
            }
            for id in self.rolls.keys() {
                if let Some(window) = self.windows.get_mut(id) {
                    window.dirty = true;
                }
            }
            self.rolls.clear();
        } else {
            dirty |= self.place_cards(displays, ctx.native_pixels_per_point().unwrap_or(1.0));
            for i in 0..self.cards.len() {
                let id = self.cards[i].id;
                let mut paint = self.drag_paint(id);
                let card = &self.cards[i];
                let roll = self.rolls.get(&id).copied();
                let progress =
                    roll.map_or(if card.collapsed { 0.0 } else { 1.0 }, |a| a.progress(now));
                let window = match self.windows.entry(id) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let Ok(window) = Window::new(id, &card.title, card.x as i32, card.y as i32)
                        else {
                            continue;
                        };
                        entry.insert(window)
                    }
                };
                let scale = window.scale();
                window.page = window.page.min(page_count(card) - 1);
                if window.dirty
                    || roll.is_some()
                    || self.effects.animating_card(id)
                    || (scale - window.last_scale).abs() > 0.01
                {
                    for (index, item) in card.items.iter().enumerate() {
                        let pose = self.effects.pose(&IconKey::new(id, &item.path), now);
                        if pose != IconPose::REST {
                            paint.poses.insert(index, pose);
                        }
                    }
                    let (size, rgba) =
                        self.renderer
                            .render(card, window.page, scale, progress, &paint);
                    let _ = window.present(size, rgba, true);
                } else {
                    window.reveal();
                }
            }
            self.rolls.retain(|_, roll| !roll.finished(now));
            if !self.rolls.is_empty() {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
        }
        self.effects.finish_frames(now);
        if let Some(delay) = self.effects.next_repaint(now) {
            ctx.request_repaint_after(delay);
        }
        if dirty {
            let _ = write_cards(&store_path(), &self.cards);
            self.renderer.retain(&self.cards);
            self.effects.retain(|key| {
                self.cards.iter().any(|card| {
                    card.id == key.card && card.items.iter().any(|item| item.path == key.path)
                })
            });
        }
    }

    fn card_index(&self, id: u32) -> Option<usize> {
        self.cards.iter().position(|card| card.id == id)
    }
    fn mark(&mut self, id: u32) {
        if let Some(window) = self.windows.get_mut(&id) {
            window.dirty = true;
        }
    }

    fn rename_card(&mut self, id: u32) -> bool {
        let Some(index) = self.card_index(id) else {
            return false;
        };
        let Some(window) = self.windows.get(&id) else {
            return false;
        };
        self.effects.cancel(Instant::now());
        let Some(title) = window.rename(&self.cards[index].title) else {
            return false;
        };
        if self.cards[index].title == title {
            return false;
        }
        self.cards[index].title = title;
        window.set_title(&self.cards[index].title);
        self.mark(id);
        true
    }

    fn hover_icon(&mut self, id: u32, position: Pos2) {
        if self.gesture.is_some() {
            return;
        }
        let target = self.card_index(id).and_then(|index| {
            let card = &self.cards[index];
            if card.collapsed || self.rolls.contains_key(&id) {
                return None;
            }
            let window = self.windows.get(&id)?;
            let index = hit_item(card, window.page, position)?;
            Some(IconKey::new(id, &card.items[index].path))
        });
        self.effects.hover(target, Instant::now());
    }

    fn toggle(&mut self, id: u32) -> bool {
        self.effects.cancel(Instant::now());
        let Some(index) = self.card_index(id) else {
            return false;
        };
        let now = Instant::now();
        let card = &mut self.cards[index];
        let from = self
            .rolls
            .get(&id)
            .map_or(if card.collapsed { 0.0 } else { 1.0 }, |roll| {
                roll.progress(now)
            });
        card.collapsed = !card.collapsed;
        self.rolls.insert(
            id,
            Roll {
                from,
                to: if card.collapsed { 0.0 } else { 1.0 },
                started: now,
            },
        );
        self.mark(id);
        true
    }

    fn begin_gesture(&mut self, id: u32, local: Pos2, screen: Pos2) -> bool {
        let saved = self.cancel_gesture();
        let Some(index) = self.card_index(id) else {
            return saved;
        };
        let card = &self.cards[index];
        let Some(window) = self.windows.get(&id) else {
            return saved;
        };
        let Some(bounds) = window.screen_rect() else {
            return saved;
        };
        let scale = window.scale();
        let edges =
            native::resize_edges(local, card.width, bounds.height() / scale, card.collapsed);
        self.gesture = if edges.any() && !self.rolls.contains_key(&id) {
            Some(Gesture::Resize {
                id,
                start: ResizeStart {
                    origin: bounds.min,
                    size: egui::vec2(card.width, card.height),
                    screen,
                    scale,
                    edges,
                },
                changed: false,
            })
        } else if native::toggle_rect(card.width).contains(local) {
            Some(Gesture::Toggle { id })
        } else if !card.collapsed && !self.rolls.contains_key(&id) {
            hit_item(card, window.page, local).map(|index| Gesture::Icon {
                id,
                index,
                start: screen,
                cursor: screen,
                active: false,
                target: None,
            })
        } else {
            None
        };
        if let Some(Gesture::Icon { index: item, .. }) = &self.gesture {
            self.effects
                .press(IconKey::new(id, &card.items[*item].path), Instant::now());
        } else {
            self.effects.cancel(Instant::now());
        }
        saved
    }

    fn drop_target(&self, source: u32, index: usize, cursor: Pos2) -> Option<DropTarget> {
        let source_card = &self.cards[self.card_index(source)?];
        let link = source_card.items.get(index)?;
        self.cards
            .iter()
            .filter(|card| card.id != source)
            .chain(std::iter::once(source_card))
            .find_map(|card| {
                let window = self.windows.get(&card.id)?;
                if !window.contains(cursor) {
                    return None;
                }
                if card.id != source
                    && (card.items.len() >= MAX_ITEMS
                        || card.items.iter().any(|item| item.path == link.path))
                {
                    return None;
                }
                let local = window.local_position(cursor)?;
                let insert = if card.collapsed || self.rolls.contains_key(&card.id) {
                    card.items.len()
                } else {
                    insertion_index(card, window.page, local)
                };
                Some(DropTarget {
                    card: card.id,
                    insert,
                })
            })
    }

    fn update_pointer(&mut self, id: u32, screen: Pos2) {
        let Some(mut gesture) = self.gesture.take() else {
            return;
        };
        if gesture.id() != id {
            self.gesture = Some(gesture);
            return;
        }
        match &mut gesture {
            Gesture::Icon {
                id,
                index,
                start,
                cursor,
                active,
                target,
            } => {
                *cursor = screen;
                if !*active && screen.distance(*start) >= 6.0 {
                    *active = true;
                    self.effects.cancel(Instant::now());
                }
                if *active {
                    let previous = *target;
                    *target = self.drop_target(*id, *index, screen);
                    self.mark(*id);
                    if let Some(old) = previous {
                        self.mark(old.card);
                    }
                    if let Some(new) = *target {
                        self.mark(new.card);
                    }
                }
            }
            Gesture::Resize { id, start, changed } => {
                let Some(index) = self.card_index(*id) else {
                    return;
                };
                let (origin, size) = resize_geometry(*start, screen);
                let card = &mut self.cards[index];
                let moved = (card.x - origin.x).abs() >= 0.5 || (card.y - origin.y).abs() >= 0.5;
                if moved
                    || (card.width - size.x).abs() >= 0.5
                    || (card.height - size.y).abs() >= 0.5
                {
                    card.x = origin.x;
                    card.y = origin.y;
                    card.width = size.x;
                    card.height = size.y;
                    *changed = true;
                    if let Some(window) = self.windows.get_mut(id) {
                        if moved {
                            window.place(origin.x.round() as i32, origin.y.round() as i32);
                        }
                        window.dirty = true;
                    }
                }
            }
            Gesture::Toggle { .. } => {}
        }
        self.gesture = Some(gesture);
    }

    fn finish_gesture(&mut self, id: u32, screen: Pos2) -> bool {
        self.update_pointer(id, screen);
        let Some(gesture) = self.gesture.take() else {
            return false;
        };
        if gesture.id() != id {
            self.gesture = Some(gesture);
            return false;
        }
        match gesture {
            Gesture::Toggle { id } => {
                let Some(index) = self.card_index(id) else {
                    return false;
                };
                let inside = self
                    .windows
                    .get(&id)
                    .and_then(|window| window.local_position(screen))
                    .is_some_and(|pos| native::toggle_rect(self.cards[index].width).contains(pos));
                inside && self.toggle(id)
            }
            Gesture::Icon {
                id,
                index,
                active,
                target,
                ..
            } => {
                self.mark(id);
                if active {
                    let Some(target) = target else {
                        return false;
                    };
                    self.mark(target.card);
                    let changed = move_shortcut(&mut self.cards, id, index, target);
                    if changed && id != target.card {
                        if let Some(dst) = self.card_index(target.card) {
                            if let Some(window) = self.windows.get_mut(&target.card) {
                                window.page = (target.insert / page_capacity(&self.cards[dst]))
                                    .min(page_count(&self.cards[dst]) - 1);
                            }
                        }
                    }
                    changed
                } else {
                    let clicked = self.card_index(id).and_then(|card_index| {
                        let card = &self.cards[card_index];
                        let window = self.windows.get(&id)?;
                        if window
                            .local_position(screen)
                            .and_then(|local| hit_item(card, window.page, local))
                            != Some(index)
                        {
                            return None;
                        }
                        card.items
                            .get(index)
                            .map(|item| IconKey::new(id, &item.path))
                    });
                    self.effects.release(clicked, Instant::now());
                    false
                }
            }
            Gesture::Resize { changed, .. } => changed,
        }
    }

    fn cancel_gesture(&mut self) -> bool {
        match self.gesture.take() {
            Some(Gesture::Icon { id, target, .. }) => {
                self.effects.cancel(Instant::now());
                self.mark(id);
                if let Some(target) = target {
                    self.mark(target.card);
                }
                false
            }
            Some(Gesture::Resize { changed, .. }) => changed,
            _ => false,
        }
    }

    fn drag_paint(&self, id: u32) -> DragPaint {
        let Some(Gesture::Icon {
            id: source,
            index,
            cursor,
            active: true,
            target,
            ..
        }) = &self.gesture
        else {
            return DragPaint::default();
        };
        let mut paint = DragPaint {
            dim_item: (*source == id).then_some(*index),
            ..Default::default()
        };
        if let Some(target) = target.filter(|target| target.card == id) {
            paint.insertion = Some(target.insert);
            if let Some(item) = self
                .card_index(*source)
                .and_then(|i| self.cards[i].items.get(*index))
            {
                if let Some(local) = self
                    .windows
                    .get(&id)
                    .and_then(|window| window.local_position(*cursor))
                {
                    paint.ghost = Some((item.path.clone(), local));
                }
            }
        }
        paint
    }

    fn handle_events(&mut self) -> bool {
        let mut dirty = false;
        for event in native::take_events() {
            let id = match &event {
                Event::Press(id, _, _)
                | Event::Pointer(id, _)
                | Event::Hover(id, _)
                | Event::Leave(id)
                | Event::Rename(id)
                | Event::Release(id, _)
                | Event::Cancel(id)
                | Event::Toggle(id)
                | Event::Context(id, _)
                | Event::Move(id, _, _)
                | Event::Drop(id, _)
                | Event::Scroll(id, _)
                | Event::Close(id) => *id,
            };
            let Some(index) = self.card_index(id) else {
                continue;
            };
            match event {
                Event::Press(_, local, screen) => dirty |= self.begin_gesture(id, local, screen),
                Event::Pointer(_, screen) => self.update_pointer(id, screen),
                Event::Hover(_, position) => self.hover_icon(id, position),
                Event::Leave(_) => self.effects.leave(id, Instant::now()),
                Event::Rename(_) => dirty |= self.rename_card(id),
                Event::Release(_, screen) => dirty |= self.finish_gesture(id, screen),
                Event::Cancel(_)
                    if self
                        .gesture
                        .as_ref()
                        .is_some_and(|gesture| gesture.id() == id) =>
                {
                    dirty |= self.cancel_gesture()
                }
                Event::Toggle(_) => dirty |= self.toggle(id),
                Event::Context(_, position) => {
                    self.effects.cancel(Instant::now());
                    let Some(window) = self.windows.get_mut(&id) else {
                        continue;
                    };
                    let card = &self.cards[index];
                    let item = (!card.collapsed)
                        .then(|| hit_item(card, window.page, position))
                        .flatten();
                    let command = window.menu(
                        self.cards.len() < MAX_CARDS,
                        self.cards.len() > 1,
                        item.is_some(),
                        card.collapsed,
                    );
                    match command {
                        1 => dirty |= add_card(&mut self.cards),
                        2 if self.cards.len() > 1 => {
                            self.cards.remove(index);
                            self.windows.remove(&id);
                            self.rolls.remove(&id);
                            dirty = true;
                        }
                        3 => {
                            if let Some(item) = item {
                                self.cards[index].items.remove(item);
                                window.page = window.page.min(page_count(&self.cards[index]) - 1);
                                window.dirty = true;
                                dirty = true;
                            }
                        }
                        4 => dirty |= self.toggle(id),
                        5 => dirty |= self.rename_card(id),
                        _ => {}
                    }
                }
                Event::Move(_, x, y) => {
                    let card = &mut self.cards[index];
                    card.x = x as f32;
                    card.y = y as f32;
                    card.placed = true;
                    dirty = true;
                }
                Event::Drop(_, paths) => {
                    self.effects.cancel(Instant::now());
                    let Some(window) = self.windows.get_mut(&id) else {
                        continue;
                    };
                    for path in paths {
                        if accept(&mut self.cards[index], &path) {
                            window.dirty = true;
                            dirty = true;
                        }
                    }
                    window.page = page_count(&self.cards[index]) - 1;
                }
                Event::Scroll(_, delta) => {
                    self.effects.cancel(Instant::now());
                    if self.cards[index].collapsed {
                        continue;
                    }
                    let Some(window) = self.windows.get_mut(&id) else {
                        continue;
                    };
                    let page = if delta > 0 {
                        window.page.saturating_sub(1)
                    } else {
                        (window.page + 1).min(page_count(&self.cards[index]) - 1)
                    };
                    if page != window.page {
                        window.page = page;
                        window.dirty = true;
                    }
                }
                Event::Close(_) if self.cards.len() > 1 => {
                    self.cards.remove(index);
                    self.windows.remove(&id);
                    self.rolls.remove(&id);
                    dirty = true;
                }
                _ => {}
            }
        }
        dirty
    }

    fn place_cards(&mut self, displays: &[Display], scale: f32) -> bool {
        let Some(display) = display_layout::selected(displays, "") else {
            return false;
        };
        let b = display.bounds;
        let scale = scale.max(1.0);
        let gap = CARD_GAP * scale;
        let mut changed = false;
        for i in 0..self.cards.len() {
            let card = &self.cards[i];
            if self
                .gesture
                .as_ref()
                .is_some_and(|gesture| gesture.id() == card.id)
            {
                continue;
            }
            let extent = card.extent() * scale;
            let center = egui::pos2(card.x + extent.x * 0.5, card.y + extent.y * 0.5);
            let on_screen = displays.iter().any(|display| {
                let b = display.bounds;
                center.x >= b.left as f32
                    && center.x < b.right as f32
                    && center.y >= b.top as f32
                    && center.y < b.bottom as f32
            });
            if card.placed && on_screen {
                continue;
            }
            let center = egui::pos2(
                (b.left + b.right) as f32 * 0.5 - extent.x * 0.5,
                (b.top + b.bottom) as f32 * 0.5 - extent.y * 0.5,
            );
            let mut candidate = center;
            for (dx, dy) in [
                (0, 0),
                (1, 0),
                (-1, 0),
                (0, 1),
                (0, -1),
                (1, 1),
                (-1, 1),
                (1, -1),
                (-1, -1),
                (2, 0),
                (-2, 0),
            ] {
                let pos =
                    center + egui::vec2(dx as f32 * (extent.x + gap), dy as f32 * (extent.y + gap));
                let area = Rect::from_min_size(pos, extent);
                if area.min.x < b.left as f32
                    || area.min.y < b.top as f32
                    || area.max.x > b.right as f32
                    || area.max.y > b.bottom as f32
                {
                    continue;
                }
                let occupied = self.cards.iter().enumerate().any(|(j, other)| {
                    j != i
                        && other.placed
                        && Rect::from_min_size(egui::pos2(other.x, other.y), other.extent() * scale)
                            .expand(gap * 0.5)
                            .intersects(area)
                });
                if !occupied {
                    candidate = pos;
                    break;
                }
            }
            let card = &mut self.cards[i];
            card.x = candidate.x.round();
            card.y = candidate.y.round();
            card.placed = true;
            if let Some(window) = self.windows.get(&card.id) {
                window.place(card.x as i32, card.y as i32);
            }
            changed = true;
        }
        changed
    }
}

fn resize_geometry(start: ResizeStart, screen: Pos2) -> (Pos2, Vec2) {
    let delta = (screen - start.screen) / start.scale;
    let mut size = start.size;
    let mut origin = start.origin;
    if start.edges.right {
        size.x = (size.x + delta.x).clamp(MIN_W, MAX_W);
    }
    if start.edges.bottom {
        size.y = (size.y + delta.y).clamp(MIN_H, MAX_H);
    }
    if start.edges.left {
        size.x = (start.size.x - delta.x).clamp(MIN_W, MAX_W);
        origin.x += (start.size.x - size.x) * start.scale;
    }
    if start.edges.top {
        size.y = (start.size.y - delta.y).clamp(MIN_H, MAX_H);
        origin.y += (start.size.y - size.y) * start.scale;
    }
    (origin, size)
}

// Insertion positions are measured between items before removing the source.
fn move_shortcut(cards: &mut [Card], source: u32, index: usize, target: DropTarget) -> bool {
    let Some(from) = cards.iter().position(|card| card.id == source) else {
        return false;
    };
    let Some(to) = cards.iter().position(|card| card.id == target.card) else {
        return false;
    };
    let Some(item) = cards[from].items.get(index) else {
        return false;
    };
    let insert = target.insert.min(cards[to].items.len());
    if from == to {
        let insert = insert.saturating_sub(usize::from(insert > index));
        if insert == index {
            return false;
        }
        let item = cards[from].items.remove(index);
        cards[from].items.insert(insert, item);
        return true;
    }
    if cards[to].items.len() >= MAX_ITEMS
        || cards[to]
            .items
            .iter()
            .any(|existing| existing.path == item.path)
    {
        return false;
    }
    let item = cards[from].items.remove(index);
    cards[to].items.insert(insert, item);
    true
}

fn store_path() -> PathBuf {
    config_dir().join("shortcut-cards.json")
}
fn new_card(id: u32, title: String) -> Card {
    Card {
        id,
        title,
        x: 0.0,
        y: 0.0,
        placed: false,
        items: Vec::new(),
        width: CARD_W,
        height: CARD_H,
        collapsed: false,
    }
}
pub(crate) fn normalize_title(value: &str) -> Option<String> {
    let sanitized: String = value.chars().filter(|ch| !ch.is_control()).collect();
    let title: String = sanitized.trim().chars().take(64).collect();
    (!title.is_empty()).then_some(title)
}

fn default_cards() -> Vec<Card> {
    vec![new_card(1, "快捷方式".into())]
}
fn add_card(cards: &mut Vec<Card>) -> bool {
    if cards.len() >= MAX_CARDS {
        return false;
    }
    let id = (1..=u32::MAX)
        .find(|id| cards.iter().all(|card| card.id != *id))
        .unwrap();
    cards.push(new_card(id, format!("快捷方式 {id}")));
    true
}

fn read_cards(path: &Path) -> Option<Vec<Card>> {
    let file: File = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    let mut cards: Vec<_> = file
        .cards
        .into_iter()
        .filter(|card| !card.title.trim().is_empty())
        .collect();
    if file.layout_version < LAYOUT_VERSION {
        if cards.len() == 3
            && cards
                .iter()
                .map(|card| card.title.as_str())
                .eq(["开发", "日常", "音乐"])
        {
            cards.retain(|card| !card.items.is_empty());
        }
        for card in &mut cards {
            card.placed = false;
        }
    }
    if cards.is_empty() {
        cards = default_cards();
    }
    cards.truncate(MAX_CARDS);
    for card in &mut cards {
        card.width = if card.width.is_finite() {
            card.width.clamp(MIN_W, MAX_W)
        } else {
            CARD_W
        };
        card.height = if card.height.is_finite() {
            card.height.clamp(MIN_H, MAX_H)
        } else {
            CARD_H
        };
    }
    Some(cards)
}
fn write_cards(path: &Path, cards: &[Card]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec_pretty(&File {
        layout_version: LAYOUT_VERSION,
        cards: cards.to_vec(),
    })?;
    atomic_write(path, &json)
}

pub fn accept(card: &mut Card, path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "lnk" | "url" | "exe")
        || card.items.len() >= MAX_ITEMS
        || card.items.iter().any(|item| item.path == path)
    {
        return false;
    }
    let name = path
        .file_stem()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "快捷方式".into());
    card.items.push(Shortcut {
        path: path.to_path_buf(),
        name,
    });
    true
}

fn grid(card: &Card) -> (usize, usize) {
    let columns = (((card.width - 24.0) / 82.0).floor() as usize).max(1);
    let rows = (((card.height - 58.0) / 87.0).floor() as usize).max(1);
    (columns, rows)
}
fn page_capacity(card: &Card) -> usize {
    let (columns, rows) = grid(card);
    (columns * rows).min(MAX_ITEMS)
}
fn page_count(card: &Card) -> usize {
    card.items.len().div_ceil(page_capacity(card)).max(1)
}

fn cells(card: &Card, page: usize) -> Vec<(usize, Rect)> {
    let capacity = page_capacity(card);
    let start = page * capacity;
    let count = card.items.len().saturating_sub(start).min(capacity);
    if count == 0 {
        return Vec::new();
    }
    let (max_columns, max_rows) = grid(card);
    let columns = if count == 4 && max_columns == 3 && max_rows >= 2 {
        2
    } else {
        max_columns.min(count)
    };
    let rows = count.div_ceil(columns);
    let area = Rect::from_min_max(
        egui::pos2(12.0, 46.0),
        egui::pos2(card.width - 12.0, card.height - 14.0),
    );
    let cell_width = (area.width() / columns as f32).min(132.0);
    let cell_height = 87.0;
    let top = area.center().y - rows as f32 * cell_height * 0.5;
    (0..count)
        .map(|i| {
            let row = i / columns;
            let row_count = (count - row * columns).min(columns);
            let left = area.center().x - row_count as f32 * cell_width * 0.5;
            let rect = Rect::from_min_size(
                egui::pos2(
                    left + (i % columns) as f32 * cell_width,
                    top + row as f32 * cell_height,
                ),
                egui::vec2(cell_width, cell_height),
            );
            (start + i, rect)
        })
        .collect()
}
fn hit_item(card: &Card, page: usize, position: Pos2) -> Option<usize> {
    cells(card, page)
        .into_iter()
        .find(|(_, rect)| rect.shrink(3.0).contains(position))
        .map(|(i, _)| i)
}
fn insertion_index(card: &Card, page: usize, position: Pos2) -> usize {
    let slots = cells(card, page);
    let Some((index, nearest)) = slots.iter().min_by(|(_, a), (_, b)| {
        a.center()
            .distance_sq(position)
            .total_cmp(&b.center().distance_sq(position))
    }) else {
        return card.items.len();
    };
    (*index + usize::from(position.x >= nearest.center().x)).min(card.items.len())
}

// One software renderer is shared by the cards. It retains the font atlas and shell
// images between animation frames, with no continuously rendering GPU windows.
struct CardRenderer {
    ctx: egui::Context,
    raster: Raster,
    rgba: Vec<u8>,
    textures: HashMap<PathBuf, Option<egui::TextureHandle>>,
}
impl CardRenderer {
    fn new() -> Self {
        let ctx = egui::Context::default();
        crate::theme::load_fonts(&ctx);
        Self {
            ctx,
            raster: Raster::new(0, 0),
            rgba: Vec::new(),
            textures: HashMap::new(),
        }
    }
    fn retain(&mut self, cards: &[Card]) {
        self.textures.retain(|path, _| {
            cards
                .iter()
                .any(|card| card.items.iter().any(|item| &item.path == path))
        });
    }
    fn texture(&mut self, path: &Path) -> Option<egui::TextureId> {
        self.textures
            .entry(path.to_path_buf())
            .or_insert_with(|| {
                icons::file_icon(path, false).map(|image| {
                    self.ctx.load_texture(
                        path.to_string_lossy(),
                        image,
                        egui::TextureOptions::LINEAR,
                    )
                })
            })
            .as_ref()
            .map(|texture| texture.id())
    }

    fn render(
        &mut self,
        card: &Card,
        page: usize,
        scale: f32,
        progress: f32,
        drag: &DragPaint,
    ) -> ([usize; 2], &[u8]) {
        let height = card.visible_height(progress);
        let size = [
            (card.width * scale).round().max(1.0) as usize,
            (height * scale).round().max(1.0) as usize,
        ];
        let textures: Vec<_> = if progress > 0.01 {
            cells(card, page)
                .into_iter()
                .map(|(index, cell)| (index, cell, self.texture(&card.items[index].path)))
                .collect()
        } else {
            Vec::new()
        };
        let ghost = drag
            .ghost
            .as_ref()
            .map(|(path, pos)| (*pos, self.texture(path)));
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(card.width, height),
            )),
            ..Default::default()
        };
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(scale);
        let output = self.ctx.run(input, |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            let rect = ctx.screen_rect().shrink(0.75);
            let radius = (14.0 + progress * 8.0).round() as u8;
            let edge = if drag.insertion.is_some() {
                Color32::from_white_alpha(215)
            } else {
                Color32::from_white_alpha(115)
            };
            painter.rect(
                rect,
                CornerRadius::same(radius),
                Color32::from_white_alpha(12),
                Stroke::new(1.0, edge),
                StrokeKind::Inside,
            );
            let title = fit_name(ctx, &card.title, (card.width - 105.0).max(45.0), 17.0);
            paint_text(
                &painter,
                rect.min + egui::vec2(17.0, 22.0),
                egui::Align2::LEFT_CENTER,
                &title,
                17.0,
                1.0,
            );
            paint_text(
                &painter,
                egui::pos2(card.width - 62.0, 22.0),
                egui::Align2::RIGHT_CENTER,
                &card.items.len().to_string(),
                12.0,
                0.75,
            );
            let toggle = native::toggle_rect(card.width).center();
            let dy = (1.0 - 2.0 * progress) * 4.0;
            painter.line(
                vec![
                    toggle + egui::vec2(-5.5, -dy),
                    toggle + egui::vec2(0.0, dy),
                    toggle + egui::vec2(5.5, -dy),
                ],
                Stroke::new(1.6, Color32::WHITE),
            );
            if progress > 0.01 {
                let body = painter.with_clip_rect(Rect::from_min_max(
                    egui::pos2(2.0, native::HEADER),
                    egui::pos2(card.width - 2.0, (height - 2.0).max(native::HEADER)),
                ));
                if card.items.is_empty() {
                    paint_text(
                        &body,
                        egui::pos2(card.width * 0.5, (card.height + native::HEADER) * 0.5),
                        egui::Align2::CENTER_CENTER,
                        "拖入桌面快捷方式",
                        13.0,
                        progress,
                    );
                }
                for (index, cell, texture) in &textures {
                    let alpha = progress
                        * if drag.dim_item == Some(*index) {
                            0.25
                        } else {
                            1.0
                        };
                    let pose = drag.poses.get(index).copied().unwrap_or(IconPose::REST);
                    let icon_center = cell.center_top() + Vec2::new(0.0, 29.0);
                    if pose.glow > 0.001 {
                        let halo = Rect::from_center_size(icon_center, Vec2::splat(63.0));
                        body.rect_filled(
                            halo,
                            14.0,
                            Color32::from_white_alpha((30.0 * pose.glow * alpha).round() as u8),
                        );
                    }
                    let icon_rect =
                        Rect::from_center_size(icon_center, Vec2::splat(51.0 * pose.scale));
                    paint_icon(&body, *texture, icon_rect, alpha);
                    let name = fit_name(ctx, &card.items[*index].name, cell.width() - 8.0, 12.5);
                    paint_text(
                        &body,
                        cell.center_top() + Vec2::new(0.0, 67.0),
                        egui::Align2::CENTER_CENTER,
                        &name,
                        12.5,
                        alpha,
                    );
                }
                if page_count(card) > 1 {
                    paint_text(
                        &body,
                        egui::pos2(card.width * 0.5, card.height - 8.0),
                        egui::Align2::CENTER_CENTER,
                        &format!("{} / {}", page + 1, page_count(card)),
                        10.0,
                        progress,
                    );
                }
                if let Some(insert) = drag.insertion {
                    if let Some((_, cell, _)) =
                        textures.iter().find(|(index, _, _)| *index == insert)
                    {
                        body.line_segment(
                            [
                                cell.left_top() + egui::vec2(2.0, 7.0),
                                cell.left_bottom() + egui::vec2(2.0, -8.0),
                            ],
                            Stroke::new(2.5, Color32::from_rgb(160, 225, 255)),
                        );
                    } else if let Some((_, cell, _)) = textures.last() {
                        body.line_segment(
                            [
                                cell.right_top() + egui::vec2(-2.0, 7.0),
                                cell.right_bottom() + egui::vec2(-2.0, -8.0),
                            ],
                            Stroke::new(2.5, Color32::from_rgb(160, 225, 255)),
                        );
                    } else {
                        body.rect_stroke(
                            Rect::from_center_size(
                                egui::pos2(card.width * 0.5, (card.height + native::HEADER) * 0.5),
                                egui::vec2(70.0, 70.0),
                            ),
                            12.0,
                            Stroke::new(1.5, Color32::from_rgb(160, 225, 255)),
                            StrokeKind::Inside,
                        );
                    }
                }
                if let Some((position, texture)) = ghost {
                    paint_icon(
                        &body,
                        texture,
                        Rect::from_center_size(position, Vec2::splat(56.0)),
                        0.83 * progress,
                    );
                }
                if progress > 0.98 {
                    for d in [7.0, 12.0] {
                        body.line_segment(
                            [
                                egui::pos2(card.width - d - 3.0, card.height - 4.0),
                                egui::pos2(card.width - 4.0, card.height - d - 3.0),
                            ],
                            Stroke::new(1.0, Color32::from_white_alpha(80)),
                        );
                    }
                }
            }
        });
        let primitives = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        self.raster.w = size[0];
        self.raster.h = size[1];
        self.raster.buf.resize(size[0] * size[1], [0.0; 4]);
        self.raster.buf.fill([0.0; 4]);
        self.raster.update_textures(&output.textures_delta);
        self.raster.draw(&primitives, output.pixels_per_point);
        self.raster.free_textures(&output.textures_delta);
        self.rgba.clear();
        self.rgba.reserve(size[0] * size[1] * 4);
        for pixel in &self.raster.buf {
            let alpha = pixel[3].clamp(0.0, 1.0);
            self.rgba.extend(
                pixel[..3]
                    .iter()
                    .map(|value| (value.clamp(0.0, alpha) * 255.0).round() as u8),
            );
            self.rgba.push((alpha * 255.0).round() as u8);
        }
        (size, &self.rgba)
    }
}

fn paint_icon(painter: &egui::Painter, texture: Option<egui::TextureId>, rect: Rect, alpha: f32) {
    let opacity = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    if let Some(texture) = texture {
        painter.image(
            texture,
            rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::from_white_alpha(opacity),
        );
    } else {
        painter.rect_filled(
            rect.shrink(2.0),
            12.0,
            Color32::from_white_alpha((48.0 * alpha).round() as u8),
        );
        paint_text(
            painter,
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "↗",
            24.0,
            alpha,
        );
    }
}
fn paint_text(
    painter: &egui::Painter,
    pos: Pos2,
    align: egui::Align2,
    text: &str,
    size: f32,
    alpha: f32,
) {
    let font = egui::FontId::proportional(size);
    painter.text(
        pos + Vec2::new(0.0, 1.0),
        align,
        text,
        font.clone(),
        Color32::from_black_alpha((95.0 * alpha).round() as u8),
    );
    painter.text(
        pos,
        align,
        text,
        font,
        Color32::from_white_alpha((255.0 * alpha).round() as u8),
    );
}
fn fit_name(ctx: &egui::Context, name: &str, width: f32, size: f32) -> String {
    let mut fitted = name.to_owned();
    let font = egui::FontId::proportional(size);
    let fits = |name: &str| {
        ctx.fonts(|fonts| {
            fonts
                .layout_no_wrap(name.to_owned(), font.clone(), Color32::WHITE)
                .size()
                .x
                <= width
        })
    };
    if fits(&fitted) {
        return fitted;
    }
    while fitted.pop().is_some() {
        let candidate = format!("{fitted}…");
        if fits(&candidate) {
            return candidate;
        }
    }
    "…".into()
}

fn launch(path: &Path) {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        ShellExecuteW(
            None,
            PCWSTR::null(),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shortcuts(card: &mut Card, paths: &[&str]) {
        for path in paths {
            assert!(accept(card, Path::new(path)));
        }
    }

    #[test]
    fn one_initial_card_and_explicit_addition() {
        let mut cards = default_cards();
        assert_eq!(cards.len(), 1);
        assert!(add_card(&mut cards));
        assert_eq!(cards.len(), 2);
        assert_ne!(cards[0].id, cards[1].id);
    }

    #[test]
    fn migration_replaces_three_empty_placeholders_but_preserves_links() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shortcut-cards.json");
        let mut cards = ["开发", "日常", "音乐"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| new_card(i as u32 + 1, name.into()))
            .collect::<Vec<_>>();
        let write = |cards: &[Card]| {
            std::fs::write(
                &path,
                serde_json::to_vec(&File {
                    layout_version: 2,
                    cards: cards.to_vec(),
                })
                .unwrap(),
            )
            .unwrap()
        };
        write(&cards);
        assert_eq!(read_cards(&path).unwrap().len(), 1);
        shortcuts(&mut cards[1], &["Typora.lnk"]);
        write(&cards);
        assert_eq!(read_cards(&path).unwrap()[0].items, cards[1].items);
    }

    #[test]
    fn previous_layout_defaults_to_expanded_without_resetting_position() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shortcut-cards.json");
        std::fs::write(&path, r#"{"layout_version":3,"cards":[{"id":1,"title":"开发","x":120,"y":80,"placed":true,"items":[]}]}"#).unwrap();
        let loaded = read_cards(&path).unwrap();
        assert_eq!(
            (loaded[0].width, loaded[0].height, loaded[0].collapsed),
            (CARD_W, CARD_H, false)
        );
        assert_eq!(
            (loaded[0].x, loaded[0].y, loaded[0].placed),
            (120.0, 80.0, true)
        );
    }

    #[test]
    fn reorder_and_cross_card_move_preserve_shortcuts() {
        let mut cards = default_cards();
        add_card(&mut cards);
        shortcuts(&mut cards[0], &["a.lnk", "b.lnk", "c.lnk"]);
        shortcuts(&mut cards[1], &["d.lnk"]);
        assert!(move_shortcut(
            &mut cards,
            1,
            0,
            DropTarget { card: 1, insert: 3 }
        ));
        assert_eq!(
            cards[0]
                .items
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            ["b", "c", "a"]
        );
        assert!(move_shortcut(
            &mut cards,
            1,
            1,
            DropTarget { card: 2, insert: 0 }
        ));
        assert_eq!(
            cards[1]
                .items
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            ["c", "d"]
        );
        assert_eq!(cards[0].items.len(), 2);
        shortcuts(&mut cards[0], &["d.lnk"]);
        assert!(!move_shortcut(
            &mut cards,
            1,
            2,
            DropTarget { card: 2, insert: 0 }
        ));
        assert_eq!(cards[0].items.len(), 3);
    }

    #[test]
    fn resize_anchors_opposite_edge_and_reflows_icons() {
        let start = ResizeStart {
            origin: egui::pos2(100.0, 200.0),
            size: egui::vec2(320.0, 250.0),
            screen: Pos2::ZERO,
            scale: 1.5,
            edges: Edges {
                left: true,
                top: true,
                ..Default::default()
            },
        };
        let (origin, size) = resize_geometry(start, egui::pos2(30.0, 45.0));
        assert_eq!(origin, egui::pos2(130.0, 245.0));
        assert_eq!(size, egui::vec2(300.0, 220.0));
        let (origin, size) = resize_geometry(start, egui::pos2(9999.0, 9999.0));
        assert_eq!(size, egui::vec2(MIN_W, MIN_H));
        assert_eq!(
            origin + size * start.scale,
            start.origin + start.size * start.scale
        );
        let mut card = default_cards().remove(0);
        shortcuts(
            &mut card,
            &["a.lnk", "b.lnk", "c.lnk", "d.lnk", "e.lnk", "f.lnk"],
        );
        assert_eq!(page_count(&card), 1);
        card.width = MIN_W;
        card.height = MIN_H;
        assert!(page_count(&card) > 1);
        assert!(cells(&card, 0)
            .iter()
            .all(|(_, rect)| rect.max.x <= card.width && rect.max.y <= card.height));
    }

    #[test]
    fn roll_progress_is_smooth_and_reversible() {
        let now = Instant::now();
        let roll = Roll {
            from: 1.0,
            to: 0.0,
            started: now,
        };
        assert_eq!(roll.progress(now), 1.0);
        assert_eq!(roll.progress(now + ROLL_DURATION / 2), 0.5);
        assert_eq!(roll.progress(now + ROLL_DURATION), 0.0);
        assert!(roll.finished(now + ROLL_DURATION));
        let reversed = Roll {
            from: roll.progress(now + ROLL_DURATION / 2),
            to: 1.0,
            started: now + ROLL_DURATION / 2,
        };
        assert_eq!(reversed.progress(reversed.started), 0.5);
        assert_eq!(reversed.progress(reversed.started + ROLL_DURATION), 1.0);
    }

    #[test]
    fn rendered_card_has_real_transparency_in_all_roll_states() {
        let card = default_cards().remove(0);
        let mut renderer = CardRenderer::new();
        for progress in [1.0, 0.5, 0.0, 1.0] {
            let (size, frame) = renderer.render(&card, 0, 1.5, progress, &DragPaint::default());
            assert_eq!(size[0], 480);
            assert_eq!(
                size[1],
                (card.visible_height(progress) * 1.5).round() as usize
            );
            let alpha = |x: usize, y: usize| frame[(y * size[0] + x) * 4 + 3];
            assert_eq!(alpha(0, 0), 0);
            assert_eq!(alpha(size[0] - 1, size[1] - 1), 0);
            if progress == 1.0 {
                assert!(alpha(100, 100) > 0 && alpha(100, 100) <= 14);
            }
            assert!(frame
                .chunks_exact(4)
                .all(|p| p[..3].iter().all(|v| *v <= p[3])));
        }
    }

    #[test]
    fn renderer_reuses_icon_atlas_during_drag_and_mixed_dpi_resize() {
        let mut cards = default_cards();
        add_card(&mut cards);
        shortcuts(&mut cards[0], &["a.lnk", "b.lnk"]);
        shortcuts(&mut cards[1], &["c.lnk"]);
        cards[1].width = 410.0;
        cards[1].height = 300.0;
        let mut renderer = CardRenderer::new();
        for path in ["a.lnk", "b.lnk", "c.lnk"] {
            let image = egui::ColorImage::new([8, 8], Color32::from_rgb(90, 160, 230));
            let texture = renderer
                .ctx
                .load_texture(path, image, egui::TextureOptions::LINEAR);
            renderer.textures.insert(PathBuf::from(path), Some(texture));
        }
        let drag = DragPaint {
            dim_item: None,
            insertion: Some(0),
            ghost: Some((PathBuf::from("a.lnk"), egui::pos2(150.0, 120.0))),
            ..Default::default()
        };
        let (size, frame) = renderer.render(&cards[0], 0, 1.0, 1.0, &DragPaint::default());
        assert_eq!(size, [320, 250]);
        assert!(frame.chunks_exact(4).any(|p| p[2] > 200 && p[3] > 230));
        let (size, frame) = renderer.render(&cards[1], 0, 1.5, 1.0, &drag);
        assert_eq!(size, [615, 450]);
        assert!(frame.chunks_exact(4).any(|p| p[2] > 200 && p[3] > 230));
        assert_eq!(renderer.textures.len(), 3);
        let (size, _) = renderer.render(&cards[0], 0, 1.0, 0.0, &DragPaint::default());
        assert_eq!(size, [320, 45]);
    }

    #[test]
    fn card_rename_preserves_layout_and_shortcuts() {
        let mut cards = default_cards();
        shortcuts(&mut cards[0], &["IDEA.lnk"]);
        assert_eq!(normalize_title("  开发工具  "), Some("开发工具".into()));
        assert_eq!(normalize_title(" \t "), None);
        cards[0].title = normalize_title("  开发工具  ").unwrap();
        cards[0].width = 400.0;
        cards[0].collapsed = true;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shortcut-cards.json");
        write_cards(&file, &cards).unwrap();
        assert_eq!(read_cards(&file).unwrap(), cards);
    }

    #[test]
    fn hover_pose_enlarges_only_the_target_icon() {
        let mut card = default_cards().remove(0);
        shortcuts(&mut card, &["a.lnk", "b.lnk"]);
        let mut renderer = CardRenderer::new();
        for path in ["a.lnk", "b.lnk"] {
            let image = egui::ColorImage::new([8, 8], Color32::from_rgb(20, 120, 240));
            let texture = renderer
                .ctx
                .load_texture(path, image, egui::TextureOptions::LINEAR);
            renderer.textures.insert(PathBuf::from(path), Some(texture));
        }
        let count = |frame: &[u8], size: [usize; 2]| {
            let mut counts = [0, 0];
            for (i, pixel) in frame.chunks_exact(4).enumerate() {
                if pixel[0] < 60 && pixel[2] > 220 && pixel[3] > 230 {
                    counts[usize::from(i % size[0] >= size[0] / 2)] += 1;
                }
            }
            counts
        };
        let (size, frame) = renderer.render(&card, 0, 1.0, 1.0, &DragPaint::default());
        let baseline = count(frame, size);
        let mut paint = DragPaint::default();
        paint.poses.insert(
            0,
            IconPose {
                scale: 1.15,
                glow: 1.0,
            },
        );
        let (size, frame) = renderer.render(&card, 0, 1.0, 1.0, &paint);
        let enlarged = count(frame, size);
        assert!(enlarged[0] > baseline[0]);
        assert_eq!(enlarged[1], baseline[1]);
        assert_eq!(frame[3], 0);
    }

    #[test]
    fn duplicate_links_and_layout_round_trip() {
        let mut cards = default_cards();
        shortcuts(&mut cards[0], &["Typora.lnk"]);
        assert!(!accept(&mut cards[0], Path::new("Typora.lnk")));
        assert!(!accept(&mut cards[0], Path::new("notes.txt")));
        cards[0].width = 440.0;
        cards[0].height = 310.0;
        cards[0].collapsed = true;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shortcut-cards.json");
        write_cards(&file, &cards).unwrap();
        assert_eq!(read_cards(&file).unwrap(), cards);
    }
}
