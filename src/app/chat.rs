//! Chats with the agent (§19.4): the user writes to the agent from cim,
//! about the view, a probe or an annotation, and reads its answers in the
//! **Agent** panel.
//!
//! - **A chat per element.** *General* is about the view; a probe's or an
//!   annotation's right-click menu opens one about it. Closing a chat's tab
//!   keeps it — its messages and its draft — for the run: the same menu
//!   brings it back as it was. A probe removed takes its chat with it.
//! - **Each message carries the view as it was sent**: the frame, the layout,
//!   the selected pane and its zoom, and what the chat is about (a probe's
//!   place, an annotation's layer, class and shape) in image pixels.
//! - **The agent's harness fetches them** over the channel: `chat_wait`
//!   answers with the messages not yet handed over, or holds the connection
//!   until one is sent ([`WAIT`] at most), so a harness (`harness/opencode`)
//!   can put each in the agent's conversation as the user's. The agent answers
//!   with `chat_reply` (the bridge's `reply` tool), by the chat's id `c<n>`.
//!   While it works on an answer, its requests show in that chat as tool lines.
//!   The harness also says when the agent is at work (`chat_status`), thinking
//!   included, which cim can't see by itself: the panel shows it.
//! - Nothing is kept past the run, and nothing but the user's words and the
//!   view's numbers goes out: no capture is attached (the agent takes one if it
//!   wants to look).

use super::*;
use crate::channel::Reply;
use serde_json::{json, Value as Json};
use std::time::{Duration, Instant};

/// How long a `chat_wait` is held with nothing to hand over.
const WAIT: Duration = Duration::from_secs(25);
/// How long after its last `chat_wait` a harness still counts as listening
/// (the gap between two of its waits).
const HEARD: Duration = Duration::from_secs(5);
/// How long a harness's word that the agent is busy holds: it repeats it well
/// within that, so one that died mid-work doesn't leave the panel saying so.
const BUSY: Duration = Duration::from_secs(30);
/// How long after a message is handed over, or a request made for it, the
/// agent counts as working on it with no word from its harness.
const THINKING: Duration = Duration::from_secs(120);
/// The panel's width when it opens.
const PANEL_W: f32 = 360.0;
/// The most lines the composer grows to before it scrolls.
const DRAFT_ROWS: usize = 6;
/// The height of Send, and of the composer with one line.
pub(in crate::app) const COMPOSER_H: f32 = 28.0;
/// The room round the composer's text.
const DRAFT_PAD: egui::Margin = egui::Margin::symmetric(8, 6);
/// The window's egui id.
pub(in crate::app) const AGENT_WINDOW: &str = "cim_agent_panel";

/// What a chat is about.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum About {
    /// The view as a whole.
    General,
    /// Probe `n` (§9): the same place on every pane.
    Probe(u32),
    /// An annotation of a layer.
    Annotation(AnnotKey),
}

/// An annotation, as a chat knows it: its pane, its layer, and its class and
/// shape — what tells it from its neighbours, as items carry no id.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct AnnotKey {
    pub pane: u64,
    pub layer: PathBuf,
    pub sig: String,
}

/// An annotation a menu is open on: its key, and its chat's title and
/// subject should one be opened.
#[derive(Clone, Debug)]
pub(super) struct AnnotTarget {
    pub key: AnnotKey,
    pub title: String,
    pub subject: String,
}

/// Who a line of a chat is from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Who {
    User,
    Agent,
    /// One of the agent's requests to cim, while it works on an answer.
    Tool,
}

/// A line of a chat.
#[derive(Clone, Debug)]
pub(super) struct Msg {
    pub who: Who,
    pub text: String,
    /// A user's message: what it was sent with (the view, in short).
    pub with: Option<String>,
    /// A user's message: handed to the agent's harness yet.
    pub delivered: bool,
}

/// One chat.
#[derive(Clone, Debug)]
pub(super) struct Chat {
    /// Its number: the agent answers chat `c<id>`.
    pub id: u32,
    pub about: About,
    pub title: String,
    /// What it is about, as its line in the panel says it.
    pub subject: String,
    pub msgs: Vec<Msg>,
    pub draft: String,
    /// A tab in the panel; closed, it is kept all the same.
    pub open: bool,
    /// An answer came while it wasn't the chat shown.
    pub unread: bool,
}

impl Chat {
    /// The id the agent names it by.
    pub(super) fn tag(&self) -> String {
        format!("c{}", self.id)
    }

    /// The user's and the agent's messages, tool lines left out.
    pub(super) fn said(&self) -> usize {
        self.msgs.iter().filter(|m| m.who != Who::Tool).count()
    }
}

/// A message on its way to the agent: its chat, its line there, and the
/// text the agent reads.
struct Outgoing {
    chat: u32,
    line: usize,
    text: String,
}

/// The chats and their traffic (`CimApp::chats`).
#[derive(Default)]
pub(super) struct Chats {
    pub list: Vec<Chat>,
    /// The chat shown.
    pub active: Option<u32>,
    next: u32,
    outbox: VecDeque<Outgoing>,
    /// The harness's `chat_wait`s held, each with when it gives up.
    waiting: Vec<(Reply, Instant)>,
    /// When a harness last asked.
    heard: Option<Instant>,
    /// The user was told an agent is there (once a run).
    announced: bool,
    /// The chat the agent was last handed a message of: its requests show
    /// there until it answers.
    answering: Option<u32>,
    /// Until when the agent counts as working on the message handed over.
    thinking: Option<Instant>,
    /// Until when the harness's last word that the agent is busy holds.
    busy: Option<Instant>,
    /// The Agent panel is open.
    pub show: bool,
    /// The annotation the open menu is about (`MenuOn::Annotation`).
    pub menu_on: Option<AnnotTarget>,
    /// Scroll the thread to its end next time it is drawn.
    pub scroll_end: bool,
    /// The message field's height as last drawn: its row's.
    pub field_h: f32,
}

impl Chats {
    /// The chat about `about`.
    pub(super) fn find(&self, about: &About) -> Option<&Chat> {
        self.list.iter().find(|c| &c.about == about)
    }

    pub(super) fn get(&self, id: u32) -> Option<&Chat> {
        self.list.iter().find(|c| c.id == id)
    }

    pub(super) fn get_mut(&mut self, id: u32) -> Option<&mut Chat> {
        self.list.iter_mut().find(|c| c.id == id)
    }

    /// The chat about `about`, made (titled `title`, about `subject`) if
    /// there is none; its id. A chat there takes the new title and subject
    /// (a probe renamed, moved).
    pub(super) fn ensure(&mut self, about: About, title: String, subject: String) -> u32 {
        if let Some(c) = self.list.iter_mut().find(|c| c.about == about) {
            c.title = title;
            c.subject = subject;
            return c.id;
        }
        self.next += 1;
        let id = self.next;
        // General is always the first tab; the others follow as opened.
        let at = if about == About::General {
            0
        } else {
            self.list.len()
        };
        self.list.insert(
            at,
            Chat {
                id,
                about,
                title,
                subject,
                msgs: Vec::new(),
                draft: String::new(),
                open: false,
                unread: false,
            },
        );
        id
    }

    /// Show chat `id`: its tab opened and chosen.
    pub(super) fn open(&mut self, id: u32) {
        if let Some(c) = self.get_mut(id) {
            c.open = true;
            c.unread = false;
            self.active = Some(id);
            self.show = true;
            self.scroll_end = true;
        }
    }

    /// Close chat `id`'s tab — the chat is kept. Another open one is shown.
    pub(super) fn close(&mut self, id: u32) {
        if let Some(c) = self.get_mut(id) {
            c.open = false;
        }
        if self.active == Some(id) {
            self.active = self.list.iter().find(|c| c.open).map(|c| c.id);
        }
    }

    /// Forget the chats about `gone` (a probe removed), and what they still
    /// had to send.
    pub(super) fn forget(&mut self, gone: impl Fn(&About) -> bool) {
        let ids: Vec<u32> = self
            .list
            .iter()
            .filter(|c| gone(&c.about))
            .map(|c| c.id)
            .collect();
        if ids.is_empty() {
            return;
        }
        self.list.retain(|c| !ids.contains(&c.id));
        self.outbox.retain(|o| !ids.contains(&o.chat));
        if self.answering.is_some_and(|a| ids.contains(&a)) {
            self.answering = None;
            self.thinking = None;
        }
        if self.active.is_some_and(|a| ids.contains(&a)) {
            self.active = self.list.iter().find(|c| c.open).map(|c| c.id);
        }
    }

    /// Whether a harness is fetching the messages: one waits now, or asked
    /// a moment ago.
    pub(super) fn listening(&self) -> bool {
        self.held() || self.heard.is_some_and(|t| t.elapsed() < HEARD)
    }

    /// Whether a harness's `chat_wait` is held now.
    pub(super) fn held(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// Whether the agent is at work, as far as cim is told: its harness says
    /// so, or it has a message to answer.
    pub(super) fn working(&self) -> bool {
        let now = Instant::now();
        [self.busy, self.thinking]
            .into_iter()
            .flatten()
            .any(|until| now < until)
    }

    /// Whether an agent is there to talk to: its harness listens, or it is
    /// at work.
    pub(super) fn connected(&self) -> bool {
        self.listening() || self.working()
    }

    /// The harness says whether the agent is `busy`.
    pub(super) fn status(&mut self, busy: bool) {
        self.busy = busy.then(|| Instant::now() + BUSY);
        if !busy {
            // Its turn is over, answered here or not.
            self.thinking = None;
        }
    }

    /// Messages sent and not yet handed over.
    pub(super) fn queued(&self) -> usize {
        self.outbox.len()
    }

    /// Queue `text` (the user's words) on chat `id`, with `with` (the view as
    /// sent, in short) and `context` (all the agent is told of it).
    fn send(&mut self, id: u32, text: String, with: String, context: String) {
        let Some(c) = self.get_mut(id) else {
            return;
        };
        let line = c.msgs.len();
        let header = format!("[cim chat {}, about {}]", c.tag(), c.title);
        let footer = format!(
            "(From the user, in cim. {context} Answer with cim's reply tool, chat \"{}\", like a text message: a sentence or two.)",
            c.tag()
        );
        c.msgs.push(Msg {
            who: Who::User,
            text: text.clone(),
            with: Some(with),
            delivered: false,
        });
        self.outbox.push_back(Outgoing {
            chat: id,
            line,
            text: format!("{header} {text}\n{footer}"),
        });
        self.scroll_end = true;
    }

    /// A harness asks for the messages: handed over now if any are waiting,
    /// else held until one is sent or [`WAIT`] passes.
    pub(super) fn wait(&mut self, reply: Reply) {
        self.heard = Some(Instant::now());
        self.waiting.push((reply, Instant::now() + WAIT));
        self.pump();
    }

    /// Hand the queued messages to a waiting harness, and let the waits that
    /// have run out go with none. Whether any is still held.
    pub(super) fn pump(&mut self) -> bool {
        let now = Instant::now();
        if !self.outbox.is_empty() {
            if let Some((reply, _)) = (!self.waiting.is_empty()).then(|| self.waiting.remove(0)) {
                let out: Vec<Outgoing> = self.outbox.drain(..).collect();
                let mut messages = Vec::new();
                for o in out {
                    if let Some(c) = self.get_mut(o.chat) {
                        if let Some(m) = c.msgs.get_mut(o.line) {
                            m.delivered = true;
                        }
                        messages.push(json!({"chat": c.tag(), "title": c.title, "text": o.text}));
                    }
                    self.answering = Some(o.chat);
                    self.thinking = Some(now + THINKING);
                }
                self.heard = Some(now);
                reply.ok(json!({"messages": messages}));
            }
        }
        let (gone, held): (Vec<_>, Vec<_>) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(|(_, until)| *until <= now);
        self.waiting = held;
        for (reply, _) in gone {
            self.heard = Some(now);
            reply.ok(json!({"messages": []}));
        }
        !self.waiting.is_empty()
    }

    /// The agent answers chat `tag` (`c<n>`) with `text`. The panel opens if
    /// it was closed, and the chat's tab — marked new, not chosen: an answer
    /// doesn't move the user's eye off the chat they are in.
    pub(super) fn answer(&mut self, tag: &str, text: &str) -> Result<Json, String> {
        let id = tag
            .strip_prefix('c')
            .and_then(|n| n.parse::<u32>().ok())
            .filter(|&id| self.get(id).is_some());
        let Some(id) = id else {
            let known: Vec<String> = self
                .list
                .iter()
                .map(|c| format!("{} ({})", c.tag(), c.title))
                .collect();
            return Err(match known.is_empty() {
                true => format!("no chat {tag:?}: the user has started none"),
                false => format!("no chat {tag:?}; the chats are {}", known.join(", ")),
            });
        };
        let text = text.trim();
        if text.is_empty() {
            return Err("reply needs a text".into());
        }
        let shown = self.show && self.active == Some(id);
        let c = self.get_mut(id).expect("found");
        c.msgs.push(Msg {
            who: Who::Agent,
            text: text.to_string(),
            with: None,
            delivered: true,
        });
        c.open = true;
        c.unread |= !shown;
        let title = c.title.clone();
        // An answer to what the user just asked: the panel comes back up.
        self.show = true;
        if self.answering == Some(id) {
            self.answering = None;
            self.thinking = None;
        }
        if self.active.is_none() {
            self.active = Some(id);
        }
        self.scroll_end = true;
        Ok(json!({"chat": tag, "title": title, "shown": shown}))
    }

    /// One of the agent's requests, while it works on an answer: a tool line
    /// in that chat.
    pub(super) fn log_tool(&mut self, line: String) {
        let Some(id) = self.answering else {
            return;
        };
        self.thinking = Some(Instant::now() + THINKING);
        if let Some(c) = self.get_mut(id) {
            c.msgs.push(Msg {
                who: Who::Tool,
                text: line,
                with: None,
                delivered: true,
            });
            self.scroll_end = true;
        }
    }
}

/// One of the agent's requests (`op`, `body`) as a chat's tool line: the op
/// and what it names, short.
pub(super) fn tool_line(op: &str, body: &Json) -> Option<String> {
    let list = |key: &str| -> String {
        body.get(key)
            .and_then(Json::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Json::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default()
    };
    let short = |s: String| -> String {
        match s.chars().count() > 60 {
            true => format!("{}...", s.chars().take(57).collect::<String>()),
            false => s,
        }
    };
    // One that only checks its flags changes nothing the user would see.
    if body.get("dry_run").and_then(Json::as_bool) == Some(true) {
        return None;
    }
    let rest = match op {
        "open" => list("args"),
        "goto_frame" => body.get("frame").map(Json::to_string).unwrap_or_default(),
        "set_view" => list("args"),
        "set_layer" => {
            let name = body.get("name").and_then(Json::as_str).unwrap_or_default();
            // The session's tag is the bridge's business, not the user's.
            let name = name.split('@').next().unwrap_or(name);
            match (body.get("doc"), body.get("hidden").and_then(Json::as_bool)) {
                (Some(Json::Null), _) => format!("{name} removed"),
                (None, Some(true)) => format!("{name} hidden"),
                (None, Some(false)) => format!("{name} shown"),
                _ => name.to_string(),
            }
        }
        "capture" => String::new(),
        _ => return None,
    };
    Some(short(format!("{op}  {rest}").trim_end().to_string()))
}

/// `v` as text, to a tenth at most (`12`, `12.5`).
fn num(v: f32) -> String {
    let r = (v * 10.0).round() / 10.0;
    if r.fract() == 0.0 {
        format!("{}", r as i64)
    } else {
        format!("{r:.1}")
    }
}

/// An annotation's shape, in words and image pixels.
pub(super) fn shape_words(shape: &crate::layers::Shape) -> String {
    use crate::layers::Shape;
    let pt = |p: &[f32; 2]| format!("({}, {})", num(p[0]), num(p[1]));
    let pts = |v: &[[f32; 2]]| -> String {
        let all: Vec<String> = v.iter().take(12).map(pt).collect();
        match v.len() > 12 {
            true => format!("{} ... ({} points)", all.join(" "), v.len()),
            false => all.join(" "),
        }
    };
    match shape {
        Shape::Box {
            cx,
            cy,
            w,
            h,
            angle,
        } => {
            let mut s = format!(
                "a box centred at ({}, {}), {} x {}",
                num(*cx),
                num(*cy),
                num(*w),
                num(*h)
            );
            if *angle != 0.0 {
                s.push_str(&format!(", turned {} degrees", num(angle.to_degrees())));
            }
            s
        }
        Shape::Point { x, y, vector } => match vector {
            Some(v) => format!("a point at ({}, {}), vector {}", num(*x), num(*y), pt(v)),
            None => format!("a point at ({}, {})", num(*x), num(*y)),
        },
        Shape::Polygon { rings } => match rings.as_slice() {
            [one] => format!("a polygon {}", pts(one)),
            _ => format!(
                "a polygon of {} rings, the first {}",
                rings.len(),
                pts(&rings[0])
            ),
        },
        Shape::Points { pts: p } => format!("points {}", pts(p)),
        Shape::Label => "a label of the whole image".into(),
        Shape::Line { parts } => match parts.as_slice() {
            [one] => format!("a line {}", pts(one)),
            _ => format!(
                "a line of {} parts, the first {}",
                parts.len(),
                pts(&parts[0])
            ),
        },
        Shape::Arrow { from, to } => format!("an arrow from {} to {}", pt(from), pt(to)),
        Shape::Cross { x, y } => format!("a cross at ({}, {})", num(*x), num(*y)),
        Shape::Circle { cx, cy, r } => {
            format!(
                "a circle centred at ({}, {}), radius {}",
                num(*cx),
                num(*cy),
                num(*r)
            )
        }
        Shape::Text { x, y, text } => format!("a text {text:?} at ({}, {})", num(*x), num(*y)),
    }
}

impl CimApp {
    /// The view as a message is sent with it: in short for the user, and in
    /// full for the agent.
    fn chat_view(&self) -> (String, String) {
        let frame = self.shared_frame;
        if self.panes.is_empty() {
            return (
                t!("chat.with_nothing").to_string(),
                "Nothing is open.".to_string(),
            );
        }
        let i = self.current.min(self.panes.len() - 1);
        // `zoom` is relative to fit, as `--zoom` sets it: 1 is "fit".
        let z = self.view_ref(i).zoom;
        let fit = (z - 1.0).abs() < 1e-3;
        let zoom = if fit {
            t!("chat.fit").to_string()
        } else {
            format!("x{}", num(z))
        };
        let mode = match self.mode {
            Mode::Grid => "grid",
            Mode::Single => "single",
            Mode::Ab => "A/B",
        };
        let short = t!("chat.with_view", frame = frame, zoom = zoom, pane = i).to_string();
        let scale = if fit {
            "fitted to its cell".to_string()
        } else {
            format!("zoomed x{} from fitted", num(z))
        };
        let cell = self.panes[i].cell;
        let seen = if self.is_surface(i) || cell.width() <= 0.0 {
            String::new()
        } else {
            match self.image_seen(i, cell, cell, Vec2::ZERO) {
                Some(r) => format!(
                    ", showing x {} to {}, y {} to {} of the image",
                    num(r.min.x),
                    num(r.max.x),
                    num(r.min.y),
                    num(r.max.y)
                ),
                None => String::new(),
            }
        };
        let full = format!(
            "View: frame {frame}, {mode} layout, pane {i} ({:?}) selected, {scale}{seen}.",
            self.pane_name(i)
        );
        (short, full)
    }

    /// What probe `n` is, for its chat: its title and its subject (the
    /// place, in image pixels).
    pub(super) fn probe_subject(&self, n: u32) -> Option<(String, String)> {
        let k = self.probes.get(n)?;
        let title = self.probes.label(n);
        let place = match k.shape {
            probes::Shape::Zone(r) => format!(
                "zone probe {n}: x {} to {}, y {} to {}",
                num(r.min.x),
                num(r.max.x),
                num(r.min.y),
                num(r.max.y)
            ),
            probes::Shape::Pixel(_, [x, y]) => format!("pixel probe {n}: the pixel at ({x}, {y})"),
            probes::Shape::Line(l) => format!(
                "line probe {n}: from ({}, {}) to ({}, {})",
                num(l.a.x),
                num(l.a.y),
                num(l.b.x),
                num(l.b.y)
            ),
        };
        Some((title, format!("{place}, in image pixels, on every pane")))
    }

    /// Open the chat about probe `n` (made if there is none).
    pub(super) fn open_probe_chat(&mut self, n: u32) {
        let Some((title, subject)) = self.probe_subject(n) else {
            return;
        };
        let id = self.chats.ensure(About::Probe(n), title, subject);
        self.chats.open(id);
    }

    /// Open the chat about the annotation of the open menu.
    pub(super) fn open_annotation_chat(&mut self, target: AnnotTarget) {
        let id = self
            .chats
            .ensure(About::Annotation(target.key), target.title, target.subject);
        self.chats.open(id);
    }

    /// The General chat's id, made if there is none.
    fn general_chat(&mut self) -> u32 {
        let subject = t!("chat.general_subject").to_string();
        let title = t!("chat.general").to_string();
        match self.chats.find(&About::General) {
            Some(c) => c.id,
            None => self.chats.ensure(About::General, title, subject),
        }
    }

    /// Send chat `id`'s draft.
    pub(super) fn send_chat(&mut self, id: u32) {
        // A probe's subject follows it, moved or renamed since.
        if let Some(About::Probe(n)) = self.chats.get(id).map(|c| c.about.clone()) {
            if let Some((title, subject)) = self.probe_subject(n) {
                if let Some(c) = self.chats.get_mut(id) {
                    (c.title, c.subject) = (title, subject);
                }
            }
        }
        let Some(c) = self.chats.get_mut(id) else {
            return;
        };
        let text = std::mem::take(&mut c.draft).trim().to_string();
        if text.is_empty() {
            return;
        }
        let about = match c.about {
            About::General => String::new(),
            _ => format!(" About: {}.", c.subject),
        };
        let (with, view) = self.chat_view();
        self.chats.send(id, text, with, format!("{view}{about}"));
        self.chats.pump();
    }

    /// `chat_wait`: the harness asks for the user's messages.
    pub(super) fn chat_wait(&mut self, reply: Reply, ctx: &egui::Context) {
        self.chats.wait(reply);
        ctx.request_repaint_after(Duration::from_secs(1));
    }

    /// `chat_reply`: the agent's answer, into its chat.
    pub(super) fn chat_reply(&mut self, body: &Json, reply: Reply) {
        let tag = body.get("chat").and_then(Json::as_str).unwrap_or_default();
        let text = body.get("text").and_then(Json::as_str).unwrap_or_default();
        match self.chats.answer(tag, text) {
            Ok(answer) => reply.ok(answer),
            Err(e) => reply.fail(e),
        }
    }

    /// Whether an agent is there to talk to, over this cim's channel.
    pub(super) fn agent_connected(&self) -> bool {
        self.channel.is_some() && self.chats.connected()
    }

    /// Tell the user, the first time an agent connects, that they can chat with
    /// it — unless the panel is open, and no longer than it is closed and the
    /// agent there.
    pub(super) fn announce_agent(&mut self) {
        let connected = self.agent_connected();
        if self.chats.show || !connected {
            self.notices.dismiss(Action::ToggleAgent);
        }
        if connected && !std::mem::replace(&mut self.chats.announced, true) && !self.chats.show {
            self.notify(notice::Notice {
                text: t!("chat.connected").into_owned(),
                button: t!("chat.chat").into_owned(),
                action: Action::ToggleAgent,
                side: Side::Top,
            });
        }
    }

    /// Hand over what is queued, let the waits run out — and come back in
    /// a second while one is held, or the agent is connected (its rail button
    /// goes when it leaves).
    pub(super) fn pump_chats(&mut self, ctx: &egui::Context) {
        if self.chats.pump() || self.chats.connected() {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }

    /// A probe's menu item opening its chat, when the agent's channel is open.
    pub(super) fn probe_chat_item(&mut self, ui: &mut egui::Ui, n: u32) {
        if self.channel.is_none() {
            return;
        }
        let label = chat_item_label(self.chats.find(&About::Probe(n)));
        if ui.button(label).clicked() {
            self.open_probe_chat(n);
        }
    }

    /// The menu of an annotation (`chats.menu_on`): its chat.
    pub(super) fn annotation_menu(&mut self, ui: &mut egui::Ui) {
        let Some(target) = self.chats.menu_on.clone() else {
            return;
        };
        ui.label(egui::RichText::new(&target.title).color(MUTED));
        let chat = self.chats.find(&About::Annotation(target.key.clone()));
        if ui.button(chat_item_label(chat)).clicked() {
            self.open_annotation_chat(target);
            ui.close();
        }
    }

    /// The **Agent** panel: the open chats as tabs, the one chosen — what it
    /// is about, its messages, the agent's answers and requests — and a field
    /// to write in. Enter sends, Shift+Enter breaks the line (Help says so).
    pub(super) fn draw_agent_panel(&mut self, ctx: &egui::Context) {
        let general = self.general_chat();
        if self.chats.active.is_none() {
            self.chats.open(general);
        }
        // General is always there.
        if let Some(c) = self.chats.get_mut(general) {
            c.open = true;
        }
        let mut open = self.chats.show;
        let mut dock = self.dock(ctx, PanelKind::Agent, t!("chat.title"));
        egui::Window::new(t!("chat.title"))
            .id(egui::Id::unique(AGENT_WINDOW))
            .fade_in(false)
            .fade_out(false)
            .default_pos(window_pos(ctx, PANEL_W))
            .default_width(PANEL_W)
            .default_height(480.0)
            .resizable(true)
            .show_panel(ctx, &mut open, &mut dock, |ui| {
                self.agent_panel_ui(ui, general)
            });
        self.apply_dock(dock);
        self.chats.show = open;
    }

    fn agent_panel_ui(&mut self, ui: &mut egui::Ui, general: u32) {
        ui.set_min_width(PANEL_W - 20.0);
        // Who listens.
        let (status, col) = if self.channel.is_none() {
            (t!("chat.no_channel"), WARN)
        } else if self.chats.connected() {
            (t!("chat.listening"), STATUS_OK)
        } else {
            (t!("chat.not_listening"), MUTED)
        };
        ui.add(egui::Label::new(egui::RichText::new(status).color(col)).wrap());
        // The tabs.
        let mut pick = None;
        let mut close = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for c in self.chats.list.iter().filter(|c| c.open) {
                let on = self.chats.active == Some(c.id);
                let label = match c.unread {
                    true => t!("chat.tab_new", title = c.title).to_string(),
                    false => c.title.clone(),
                };
                if ui.add(Toggle::new(on, label)).clicked() {
                    pick = Some(c.id);
                }
                if c.id != general
                    && close_button(ui)
                        .on_hover_text(t!("chat.close_hover"))
                        .clicked()
                {
                    close = Some(c.id);
                }
                ui.add_space(6.0);
            }
        });
        if let Some(id) = pick {
            self.chats.open(id);
        }
        if let Some(id) = close {
            self.chats.close(id);
        }
        let Some(id) = self.chats.active.filter(|&id| self.chats.get(id).is_some()) else {
            return;
        };
        // What a probe's or an annotation's chat is about; General's is the
        // view, which needs no saying.
        let subject = self
            .chats
            .get(id)
            .filter(|c| c.about != About::General)
            .map(|c| c.subject.clone());
        if let Some(subject) = subject {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(subject)
                        .monospace()
                        .size(11.0)
                        .color(MUTED),
                )
                .truncate(),
            );
        }
        ui.separator();
        // The composer as a bottom panel inside the window, sized by what it
        // holds, and the thread as the central panel, in exactly what is
        // left: nothing claims the whole window, nothing is guessed, so the
        // window never grows to fit (AGENTS.md: content sized from the window
        // must fit it).
        let row_h = ui.text_style_height(&egui::TextStyle::Body);
        let field = Id::unique(("chat_draft", id));
        // Enter sends: taken before the field would break the line with it.
        let enter = ui.memory(|m| m.has_focus(field))
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        let mut send = enter;
        let queued = self.chats.queued();
        let listening = self.chats.listening();
        let working = self.channel.is_some() && self.chats.working();
        let (with, _) = self.chat_view();
        let scroll_end = std::mem::take(&mut self.chats.scroll_end);
        let send_w = 56.0;
        egui::Panel::bottom(("chat_composer", id))
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                // Its rows touch: what the message goes with sits right on
                // the field.
                let gap = ui.spacing().item_spacing;
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.spacing_mut().interact_size.y = 0.0;
                ui.add_space(gap.y);
                // Above the field, not in the thread: seen however it is
                // scrolled.
                if working {
                    ui.horizontal(|ui| {
                        busy_mark(ui, 11.0);
                        ui.label(
                            egui::RichText::new(t!("chat.working"))
                                .size(11.0)
                                .color(MUTED),
                        );
                    });
                    ui.add_space(gap.y);
                }
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(t!("chat.sent_with"))
                            .size(11.0)
                            .color(MUTED),
                    );
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(with)
                                .monospace()
                                .size(11.0)
                                .color(MUTED),
                        )
                        .truncate(),
                    );
                });
                // The field, one line high and a line more per line written
                // (up to `DRAFT_ROWS`, then it scrolls); Send at its bottom
                // edge, so it stays put as the field grows. The row as high as
                // the field last was (a layout given the rest would claim it).
                let field_w = (ui.available_width() - send_w - gap.x).max(60.0);
                let row = self.chats.field_h.max(COMPOSER_H);
                let field_h = &mut self.chats.field_h;
                let Some(c) = self.chats.list.iter_mut().find(|c| c.id == id) else {
                    return;
                };
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), row),
                    egui::Layout::left_to_right(egui::Align::Max),
                    |ui| {
                        let shown = ui.allocate_ui_with_layout(
                            // The whole row: a shorter cell starts at the
                            // row's bottom, and pushes it down as it fills.
                            Vec2::new(field_w, row),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_width(field_w);
                                // Past the row it was given (last frame's
                                // height), up to the most it may take.
                                let most = DRAFT_ROWS as f32 * row_h + DRAFT_PAD.sum().y;
                                egui::ScrollArea::vertical()
                                    .id_salt(("chat_draft_scroll", id))
                                    .max_height(most)
                                    .min_scrolled_height(most)
                                    .auto_shrink([false, true])
                                    .stick_to_bottom(true)
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::TextEdit::multiline(&mut c.draft)
                                                .id(field)
                                                .desired_rows(1)
                                                .margin(DRAFT_PAD)
                                                .min_size(Vec2::new(0.0, COMPOSER_H))
                                                .desired_width(ui.available_width())
                                                .hint_text(t!("chat.hint")),
                                        );
                                    });
                            },
                        );
                        *field_h = shown.response.rect.height();
                        send |= ui
                            .add_sized([send_w, COMPOSER_H], egui::Button::new(t!("chat.send")))
                            .clicked();
                    },
                );
                if queued > 0 && !listening {
                    ui.add_space(gap.y);
                    ui.label(
                        egui::RichText::new(t!("chat.queued", n = queued))
                            .size(11.0)
                            .color(MUTED),
                    );
                }
            });
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(("chat_thread", id))
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        let Some(c) = self.chats.get(id) else {
                            return;
                        };
                        if c.msgs.is_empty() {
                            ui.label(egui::RichText::new(t!("chat.empty")).color(MUTED));
                        }
                        let w = ui.available_width();
                        for m in &c.msgs {
                            message(ui, m, w);
                        }
                        if scroll_end {
                            ui.scroll_to_cursor(Some(egui::Align::Max));
                        }
                    });
            });
        if send {
            self.send_chat(id);
            ui.memory_mut(|m| m.request_focus(field));
        }
    }
}

/// The label of the menu item opening a chat, given the chat if there is
/// one: how many messages it holds when it is closed.
fn chat_item_label(chat: Option<&Chat>) -> String {
    match chat {
        Some(c) if c.open => t!("chat.show").to_string(),
        Some(c) if c.said() > 0 => t!("chat.reopen", n = c.said()).to_string(),
        _ => t!("chat.start").to_string(),
    }
}

/// One line of a chat, `w` wide at most: the user's on the right on the
/// pressed accent, the agent's on the left in chip grey, a tool line quiet
/// in monospace. Square, flat.
fn message(ui: &mut egui::Ui, m: &Msg, w: f32) {
    let max = (w * 0.86).max(120.0);
    match m.who {
        Who::Tool => {
            ui.label(
                egui::RichText::new(&m.text)
                    .monospace()
                    .size(11.0)
                    .color(MUTED),
            );
        }
        Who::Agent => {
            ui.allocate_ui_with_layout(
                Vec2::new(w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    egui::Frame::new()
                        .fill(CHAT_AGENT_FILL)
                        .stroke(Stroke::new(1.0, CHAT_AGENT_BORDER))
                        .inner_margin(egui::Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            ui.set_max_width(max - 16.0);
                            ui.add(
                                egui::Label::new(egui::RichText::new(&m.text).color(TEXT_DEFAULT))
                                    .wrap(),
                            );
                        });
                },
            );
        }
        Who::User => {
            // Right-aligned: the bubble at the panel's right edge, its text
            // read from the left.
            ui.allocate_ui_with_layout(
                Vec2::new(w, 0.0),
                egui::Layout::top_down(egui::Align::Max),
                |ui| {
                    egui::Frame::new()
                        .fill(TOGGLE_OFF_FILL)
                        .stroke(Stroke::new(1.0, TOGGLE_OFF_BORDER))
                        .inner_margin(egui::Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            ui.set_max_width(max - 16.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&m.text).color(TEXT_BUTTON_ACTIVE),
                                )
                                .wrap()
                                .halign(egui::Align::Min),
                            );
                        });
                    let note = match (&m.with, m.delivered) {
                        (Some(with), true) => with.clone(),
                        (Some(with), false) => t!("chat.waiting", with = with).to_string(),
                        (None, _) => String::new(),
                    };
                    if !note.is_empty() {
                        ui.label(
                            egui::RichText::new(note)
                                .monospace()
                                .size(10.0)
                                .color(MUTED),
                        );
                    }
                },
            );
        }
    }
    ui.add_space(6.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chats_with(about: About) -> (Chats, u32) {
        let mut chats = Chats::default();
        let id = chats.ensure(about, "Zone 2".into(), "zone probe 2".into());
        (chats, id)
    }

    #[test]
    fn general_is_the_first_tab_whenever_it_opens() {
        let (mut chats, zone) = chats_with(About::Probe(1));
        let general = chats.ensure(About::General, "General".into(), "the view".into());
        let ids: Vec<u32> = chats.list.iter().map(|c| c.id).collect();
        assert_eq!(ids, [general, zone]);
    }

    #[test]
    fn a_closed_chat_is_kept_and_comes_back_as_it_was() {
        let (mut chats, id) = chats_with(About::Probe(2));
        chats.open(id);
        chats.get_mut(id).unwrap().draft = "half typed".into();
        chats.send(id, "hello".into(), "frame 1".into(), "View.".into());
        chats.close(id);
        assert!(!chats.get(id).unwrap().open);
        assert_eq!(chats.active, None);
        // The same element finds the same chat, its draft and message there.
        let again = chats.ensure(About::Probe(2), "Zone 2".into(), "moved".into());
        assert_eq!(again, id);
        chats.open(again);
        let c = chats.get(id).unwrap();
        assert_eq!(
            (c.draft.as_str(), c.said(), c.subject.as_str()),
            ("half typed", 1, "moved")
        );
        assert_eq!(chat_item_label(Some(c)), t!("chat.show"));
        chats.close(id);
        assert_eq!(chat_item_label(chats.get(id)), t!("chat.reopen", n = 1));
    }

    #[test]
    fn the_agent_answers_by_the_chats_tag() {
        let (mut chats, id) = chats_with(About::Probe(2));
        assert!(chats.answer("c9", "hi").is_err());
        assert!(chats.answer("x", "hi").is_err());
        assert!(chats.answer(&format!("c{id}"), "  ").is_err());
        let a = chats.answer(&format!("c{id}"), "It is a defect").unwrap();
        assert_eq!(a["shown"], false);
        let c = chats.get(id).unwrap();
        assert!(
            c.open && c.unread,
            "a closed chat opens its tab, marked new"
        );
        assert_eq!(c.msgs[0].who, Who::Agent);
    }

    #[test]
    fn forgetting_a_probe_drops_its_chat_and_what_it_had_to_send() {
        let (mut chats, id) = chats_with(About::Probe(2));
        chats.send(id, "hello".into(), String::new(), String::new());
        assert_eq!(chats.queued(), 1);
        chats.forget(|a| *a == About::Probe(2));
        assert!(chats.get(id).is_none());
        assert_eq!(chats.queued(), 0);
    }

    #[test]
    fn tool_lines_are_short_and_name_no_session() {
        let line = |op, body| tool_line(op, &body);
        assert_eq!(
            line("set_layer", json!({"name": "marks@1234", "doc": {}})).as_deref(),
            Some("set_layer  marks")
        );
        assert_eq!(
            line("goto_frame", json!({"frame": 12})).as_deref(),
            Some("goto_frame  12")
        );
        assert_eq!(line("capture", json!({})).as_deref(), Some("capture"));
        assert_eq!(line("state", json!({})), None);
        let layer = |rest: serde_json::Value| {
            let mut body = json!({"name": "m@1"});
            body.as_object_mut()
                .unwrap()
                .extend(rest.as_object().unwrap().clone());
            line("set_layer", body).unwrap()
        };
        assert_eq!(layer(json!({"doc": null})), "set_layer  m removed");
        assert_eq!(layer(json!({"hidden": true})), "set_layer  m hidden");
        assert_eq!(layer(json!({"opacity": 0.5})), "set_layer  m");
        let long = line("open", json!({"args": ["x".repeat(100)]})).unwrap();
        assert!(long.chars().count() <= 60 && long.ends_with("..."));
    }

    #[test]
    fn numbers_print_to_a_tenth() {
        assert_eq!(num(12.0), "12");
        assert_eq!(num(12.04), "12");
        assert_eq!(num(-3.24), "-3.2");
        assert_eq!(num(606.55), "606.6");
    }
}
