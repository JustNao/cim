//! Notices: a small popup telling the user of something they can do now — a
//! line of text, a button that does it (its shortcut beside its label) and a
//! close cross. It slides in from under a bar, or a window edge, stays a few
//! seconds — as long as the pointer is on it — and goes at once.
//!
//! [`CimApp::notify`] shows one, for any [`Action`] and from any [`Side`]; one
//! at a time, the others waiting their turn.

use super::*;

/// How long it takes to slide in.
const SLIDE_SECS: f64 = 0.25;
/// How long it stays once in, or after the pointer left it.
const HOLD_SECS: f64 = 6.0;
/// Between it and what it rests against.
const GAP: f32 = 8.0;

/// What a notice says and does.
pub(super) struct Notice {
    pub text: String,
    /// Its button's label; the button applies `action`.
    pub button: String,
    pub action: Action,
    /// Where it comes from, and rests.
    pub side: Side,
}

/// The time a notice has been up.
#[derive(Default)]
struct Clock {
    /// When it started to slide in.
    start: Option<f64>,
    /// When it goes, the pointer elsewhere.
    end: f64,
    /// The pointer was on it.
    over: bool,
}

impl Clock {
    /// How far in it is at `now`, 0 to 1.
    fn shown(&self, now: f64) -> f32 {
        let t = self.start.map_or(0.0, |s| (now - s) / SLIDE_SECS);
        egui::emath::easing::cubic_out(t.clamp(0.0, 1.0) as f32)
    }

    /// The seconds it has left at `now`, `None` once they ran out. The pointer
    /// `over` it holds it; leaving it gives it its whole time again.
    fn left(&mut self, now: f64, over: bool) -> Option<f64> {
        if self.start.is_none() {
            self.start = Some(now);
            self.end = now + SLIDE_SECS + HOLD_SECS;
        }
        if over || self.over {
            self.end = self.end.max(now + HOLD_SECS);
        }
        self.over = over;
        (now < self.end).then_some(self.end - now)
    }
}

/// The notice shown, first, and those waiting for it to go.
#[derive(Default)]
pub(super) struct Notices {
    list: VecDeque<Notice>,
    clock: Clock,
    /// The shown one's size, once measured: it slides in from then on.
    size: Option<Vec2>,
}

impl Notices {
    /// Whether one offers `action`, shown or waiting.
    fn has(&self, action: Action) -> bool {
        self.list.iter().any(|n| n.action == action)
    }

    /// Take the shown one down; the next starts afresh.
    fn next(&mut self) {
        self.list.pop_front();
        self.clock = Clock::default();
        self.size = None;
    }

    /// Drop those offering `action`: it is done, or no longer possible.
    pub(super) fn dismiss(&mut self, action: Action) {
        if self.list.front().is_some_and(|n| n.action == action) {
            self.next();
        }
        self.list.retain(|n| n.action != action);
    }
}

/// Where a notice of `size` is, `shown` of the way in from `side` of `bounds`
/// (the window between its bars), centred on the whole `window`. In, it leaves
/// the pane headers and footers clear.
fn place(side: Side, window: Rect, bounds: Rect, size: Vec2, shown: f32) -> Rect {
    let mid = window.center() - size / 2.0;
    let at = |out: f32, rest: f32| egui::lerp(out..=rest, shown);
    let min = match side {
        Side::Top => {
            let y = bounds.top();
            Pos2::new(mid.x, at(y - size.y, y + HEADER_H + GAP))
        }
        Side::Bottom => {
            let y = bounds.bottom();
            Pos2::new(mid.x, at(y, y - FOOTER_H - GAP - size.y))
        }
        Side::Left => {
            let x = bounds.left();
            Pos2::new(at(x - size.x, x + GAP), mid.y)
        }
        Side::Right => {
            let x = bounds.right();
            Pos2::new(at(x, x - GAP - size.x), mid.y)
        }
    };
    Rect::from_min_size(min.round(), size)
}

impl CimApp {
    /// Show `notice`, after those already waiting; nothing if one offers its
    /// action already.
    pub(super) fn notify(&mut self, notice: Notice) {
        if !self.notices.has(notice.action) {
            self.notices.list.push_back(notice);
        }
    }

    /// Draw the notice shown, if any, and do what its button says. After the
    /// bars, whose heights bound it: it is clipped to what they leave, so it
    /// comes from under them.
    pub(super) fn draw_notice(&mut self, ctx: &egui::Context) {
        let Some(n) = self.notices.list.front() else {
            return;
        };
        let (action, side) = (n.action, n.side);
        let chord = self.config.keybindings.chord_for(action);
        let (now, pointer) = ctx.input(|i| (i.time, i.pointer.hover_pos()));
        let window = ctx.content_rect();
        let mut bounds = window;
        bounds.min.y += self.toolbar_h;
        bounds.max.y -= self.framebar_h;

        // Its size is known once drawn: that first time, unseen.
        let (pos, clip) = match self.notices.size {
            Some(size) => {
                let shown = self.notices.clock.shown(now);
                let rect = place(side, window, bounds, size, shown);
                let over = pointer.is_some_and(|p| rect.contains(p));
                let Some(left) = self.notices.clock.left(now, over) else {
                    self.notices.next();
                    ctx.request_repaint(); // the next one, if any
                    return;
                };
                if shown < 1.0 {
                    ctx.request_repaint();
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_secs_f64(left));
                }
                (rect.min, bounds)
            }
            None => {
                ctx.request_repaint();
                (window.min, Rect::NOTHING)
            }
        };

        let (mut act, mut close) = (false, false);
        let area = egui::Area::new(Id::unique("notice"))
            .order(egui::Order::Foreground)
            .fade_in(false)
            .constrain(false)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                ui.set_clip_rect(clip);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                egui::Frame::window(ui.style())
                    .inner_margin(egui::Margin {
                        left: 10,
                        right: 6,
                        top: 5,
                        bottom: 5,
                    })
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(&n.text);
                            let button = match chord {
                                Some(c) => egui::Button::new((
                                    n.button.as_str(),
                                    egui::RichText::new(c.name()).size(11.0).color(MUTED),
                                )),
                                None => egui::Button::new(n.button.as_str()),
                            };
                            act = ui.add(button).clicked();
                            close = close_button(ui).clicked();
                        });
                    });
            });
        self.notices.size = Some(area.response.rect.size());
        if act || close {
            self.notices.next();
            ctx.request_repaint();
        }
        if act {
            self.apply_action(action, ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// It stays its time once in, the pointer holds it, and leaving it gives
    /// it its whole time again — however long it was held between two updates.
    #[test]
    fn it_stays_a_while_and_the_pointer_holds_it() {
        let mut c = Clock::default();
        assert_eq!(c.shown(10.0), 0.0);
        assert!(c.left(10.0, false).is_some());
        assert_eq!(c.shown(10.0 + SLIDE_SECS), 1.0);
        assert!(c.left(10.0 + HOLD_SECS, true).is_some());
        assert!(c.left(100.0, false).is_some(), "just left");
        assert!(c.left(100.0 + HOLD_SECS - 0.1, false).is_some());
        assert!(c.left(100.0 + HOLD_SECS, false).is_none());
    }

    /// From every side: hidden past its bar at first, then whole between the
    /// bars, centred on the window.
    #[test]
    fn it_comes_from_its_side_and_rests_inside() {
        let window = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
        let bounds = Rect::from_min_max(Pos2::new(0.0, 30.0), Pos2::new(1000.0, 640.0));
        let size = Vec2::new(260.0, 32.0);
        for side in Side::ALL {
            let out = place(side, window, bounds, size, 0.0);
            assert!(!out.intersect(bounds).is_positive(), "{side:?}: {out:?}");
            let rest = place(side, window, bounds, size, 1.0);
            assert!(bounds.contains_rect(rest), "{side:?}: {rest:?}");
            let (c, w) = (rest.center(), window.center());
            match side {
                Side::Top | Side::Bottom => assert_eq!(c.x, w.x),
                Side::Left | Side::Right => assert_eq!(c.y, w.y),
            }
        }
    }
}
