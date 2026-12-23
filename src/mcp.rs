//! `cim --mcp` (§19.4, phase 8c): the agent's MCP server — a bridge, run by
//! the MCP client over stdio, one per agent session, from MCP's JSON-RPC on
//! stdin / stdout to the user's cim on its control channel (`crate::channel`).
//!
//! - **It drives the cim already there**: the endpoint of this user on this
//!   machine. When nothing answers, it starts one — this same executable,
//!   detached so it outlives the session — and waits [`LAUNCH_WAIT`] for it.
//! - **Each session's layers are its own**: a layer the agent names `marks`
//!   is `agent:marks@<tag>` in cim, the tag `$CIM_AGENT` or else the bridge's
//!   process id, so two sessions on one cim never replace each other's.
//! - A capture comes back as an MCP image, so the agent sees what it drew.
//!
//! stdout carries the protocol alone. The tools' text is the agent's, not the
//! user's: English, not localised.

use std::io::{self, BufRead, Write};
use std::time::{Duration, Instant};

use serde_json::{json, Value as Json};

use crate::channel::{self, Endpoint};

/// How long a cim the bridge started has to open its channel.
const LAUNCH_WAIT: Duration = Duration::from_secs(10);

/// The MCP revision answered when the client names none.
const PROTOCOL: &str = "2025-06-18";

/// What the client is told of cim on `initialize`.
const INSTRUCTIONS: &str = "cim is the user's image and video comparison viewer, \
on their screen. Open media (images, TIFF sequences, videos, folders) with `open`, \
look at what is open with `state`, move with `goto_frame` and `set_view`, close a pane \
with `close`, draw marks over the images with `set_layer` (boxes, polygons, points, \
lines, arrows, crosses, circles, texts, in image pixel coordinates), read them back with \
`get_layer`, and see the result with `capture` (an image, and the same in words). \
Read the images' numbers with `measure` (a region's, a line's or a probe's statistics, on one \
frame or over many) rather than parsing the files yourself. \
Ask `capabilities` what this cim can do, play or step with `playback`, and write the \
view to a file for the user with `export`. `set_view` is all or nothing and says what \
it refused; `state`'s view.command is a snapshot `set_view` restores. Paths \
are this machine's. Texts are drawn in cim's own fonts: keep them to plain text \
(letters, digits, common punctuation) - no emoji, symbols or other scripts, which \
may show as boxes. Recipes: to compare media fairly, give them one display window - \
set_view [\"--control\", \"0\", \"--share-clip\", \"1,1,...\"] (one value a pane) - then check \
every pane's tone.window in state equals pane 0's; a fixed window is \
[\"--curve\", \"LO:0/HI:255,...\"]; the tone over a patch only is \
[\"--stats-region\", \"X,Y,W,H\", \"--region-tone\", \"1\"]. The user may also write \
to you from cim's Agent panel: such a message comes as the user's, starting [cim chat \
cN, about ...], with the view it was sent from and what it is about (the view, a probe \
or an annotation, in image pixels). Answer it with `reply` in that chat (cN) - the user \
reads it in cim, not here - and use the other tools as you would. A reply is a text \
message in a narrow panel: one or two short sentences, the answer first, no preamble, \
lists or headings; anything longer belongs in this conversation.";

/// The bridge's state: where cim listens, the session's layer tag, and
/// whether it may start cim.
pub struct Bridge {
    endpoint: Endpoint,
    tag: String,
    launch: bool,
}

impl Bridge {
    /// The bridge to this user's cim.
    pub fn for_user() -> Bridge {
        let tag = std::env::var("CIM_AGENT")
            .ok()
            .map(|t| t.replace(['#', '@'], "_"))
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| std::process::id().to_string());
        Bridge {
            endpoint: Endpoint::for_user(),
            tag,
            launch: true,
        }
    }

    /// The cim to talk to: the one answering, else one started here.
    fn connect(&self) -> Result<(), String> {
        if channel::answers(&self.endpoint) {
            return Ok(());
        }
        if !self.launch {
            return Err("no cim answers".into());
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut cmd = std::process::Command::new(exe);
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        // Detached, so it stays up when the session ends (the client may end
        // the bridge's whole process group).
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
            keep_stdio_to_self();
        }
        cmd.spawn()
            .map_err(|e| format!("could not start cim: {e}"))?;
        let from = Instant::now();
        while from.elapsed() < LAUNCH_WAIT {
            std::thread::sleep(Duration::from_millis(100));
            if channel::answers(&self.endpoint) {
                return Ok(());
            }
        }
        Err(format!(
            "started cim, but its channel ({}) did not answer within {} s - is there a display?",
            self.endpoint.display(),
            LAUNCH_WAIT.as_secs()
        ))
    }

    /// Send `req` to cim: its answer, or why there is none.
    fn ask(&self, req: Json) -> Result<Json, String> {
        self.connect()?;
        let answer = channel::request(&self.endpoint, &req).map_err(|e| e.to_string())?;
        match answer.get("ok").and_then(Json::as_bool) {
            Some(true) => Ok(answer),
            _ => Err(answer
                .get("error")
                .and_then(Json::as_str)
                .unwrap_or("cim refused the request")
                .to_string()),
        }
    }

    /// The answer to one JSON-RPC message; `None` for a notification.
    pub fn handle(&self, msg: &Json) -> Option<Json> {
        let id = msg.get("id")?.clone();
        let method = msg.get("method").and_then(Json::as_str).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": params
                    .get("protocolVersion")
                    .and_then(Json::as_str)
                    .unwrap_or(PROTOCOL),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "cim", "version": env!("CARGO_PKG_VERSION")},
                "instructions": INSTRUCTIONS,
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tools()})),
            "tools/call" => Ok(self.call(&params)),
            _ => Err(json!({"code": -32601, "message": format!("no method {method:?}")})),
        };
        Some(match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
        })
    }

    /// A tool call's result: its content, or the error as text the agent
    /// reads (`isError`).
    fn call(&self, params: &Json) -> Json {
        let name = params.get("name").and_then(Json::as_str).unwrap_or("");
        let args = params.get("arguments").cloned().unwrap_or(json!({}));
        match self.run_tool(name, &args) {
            Ok(content) => json!({"content": content}),
            Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
        }
    }

    /// Run tool `name`: the request it makes of cim, and its answer as MCP
    /// content.
    fn run_tool(&self, name: &str, args: &Json) -> Result<Json, String> {
        let list = |key: &str| -> Vec<Json> {
            args.get(key)
                .and_then(Json::as_array)
                .cloned()
                .unwrap_or_default()
        };
        let req = match name {
            "state" => json!({"op": "state"}),
            "capabilities" => json!({"op": "capabilities"}),
            "export" => {
                let mut req = json!({"op": "export"});
                for key in ["path", "frames", "height", "flags"] {
                    if let Some(v) = args.get(key) {
                        req[key] = v.clone();
                    }
                }
                req
            }
            "playback" => {
                let mut req = json!({"op": "playback"});
                for key in ["action", "by", "fps", "loop"] {
                    if let Some(v) = args.get(key) {
                        req[key] = v.clone();
                    }
                }
                req
            }
            "open" => {
                let mut all = list("media");
                all.extend(list("flags"));
                let flag = |key: &str| args.get(key).cloned().unwrap_or(json!(false));
                json!({
                    "op": "open",
                    "args": all,
                    "replace": flag("replace"),
                    "confirm": flag("confirm"),
                    "discover": flag("discover"),
                })
            }
            "goto_frame" => {
                json!({"op": "goto_frame", "frame": args.get("frame").cloned().unwrap_or(Json::Null)})
            }
            "set_view" => json!({
                "op": "set_view",
                "args": list("flags"),
                "dry_run": args.get("dry_run").cloned().unwrap_or(json!(false)),
            }),
            "set_layer" | "get_layer" => {
                let given = args.get("name").and_then(Json::as_str).unwrap_or_default();
                let document = args.get("doc").is_some_and(|d| !d.is_null());
                let mut file = false;
                let layer = match self.layer_name(given) {
                    Some(n) => format!("{n}@{}", self.tag),
                    // A layer file may be shown, faded or removed by its
                    // handle, whatever characters it holds.
                    None if !document
                        && !given.trim().is_empty()
                        && !given.starts_with(crate::layers::INLINE) =>
                    {
                        file = name == "set_layer";
                        given.to_string()
                    }
                    // Another session's layer may be read, not replaced.
                    None if name == "get_layer" => given
                        .strip_prefix(crate::layers::INLINE)
                        .unwrap_or(given)
                        .to_string(),
                    None => {
                        return Err(format!(
                            "{name} needs a name without '#' or '@' (or a handle of this \
                             session's, agent:NAME@{})",
                            self.tag
                        ))
                    }
                };
                let mut req = json!({"op": name, "name": layer, "handle": given, "file": file});
                // An absent doc keeps the document (to change hidden or
                // opacity only); null removes the layer.
                for key in ["doc", "pane", "hidden", "opacity"] {
                    if let Some(v) = args.get(key) {
                        req[key] = v.clone();
                    }
                }
                req
            }
            "close" => {
                json!({"op": "close", "pane": args.get("pane").cloned().unwrap_or(Json::Null)})
            }
            "measure" => {
                let mut req = json!({"op": "measure"});
                for key in [
                    "region",
                    "line",
                    "probe",
                    "pane",
                    "frame",
                    "frames",
                    "every",
                    "histogram",
                ] {
                    if let Some(v) = args.get(key) {
                        req[key] = v.clone();
                    }
                }
                req
            }
            "reply" => json!({
                "op": "chat_reply",
                "chat": args.get("chat").cloned().unwrap_or(Json::Null),
                "text": args.get("text").cloned().unwrap_or(Json::Null),
            }),
            "capture" => {
                let mut req = json!({"op": "capture"});
                for key in ["height", "region", "probe"] {
                    if let Some(v) = args.get(key) {
                        req[key] = v.clone();
                    }
                }
                req
            }
            _ => return Err(format!("no tool {name:?}")),
        };
        let mut answer = self.ask(req)?;
        if name == "capture" {
            let png = answer["png"].take();
            // What the picture shows, for an agent that can't see it.
            let what = format!(
                "frame {}, {} x {} pixels. What it shows: {}",
                answer["frame"], answer["width"], answer["height"], answer["shows"]
            );
            return Ok(json!([
                {"type": "image", "data": png, "mimeType": "image/png"},
                {"type": "text", "text": what},
            ]));
        }
        if let Some(o) = answer.as_object_mut() {
            o.remove("ok");
        }
        self.name_layers(&mut answer);
        Ok(json!([{"type": "text", "text": answer.to_string()}]))
    }

    /// The name an agent gave a layer of this session's, from what it may
    /// address it by: the name itself, or the handle cim shows
    /// (`agent:NAME@TAG`, or `NAME@TAG`) when TAG is this session's. `None`
    /// for anything else.
    fn layer_name<'a>(&self, given: &'a str) -> Option<&'a str> {
        let bare = given.strip_prefix(crate::layers::INLINE).unwrap_or(given);
        let name = match bare.split_once('@') {
            Some((n, tag)) if tag == self.tag => n,
            Some(_) => return None,
            None => bare,
        };
        (!name.trim().is_empty() && !name.contains(['#', '@'])).then_some(name)
    }

    /// Put the names the agent gave beside the handles cim shows: each of the
    /// answer's layers (a `state`'s or a `set_view`'s per pane, a `set_layer`'s
    /// or `get_layer`'s `layer`) gets `handle`, `name` (this session's only)
    /// and `mine`.
    fn name_layers(&self, answer: &mut Json) {
        let named = |handle: &str| {
            let (path, group) = match handle.split_once('#') {
                Some((p, g)) => (p, Some(g)),
                None => (handle, None),
            };
            let mine = path
                .strip_prefix(crate::layers::INLINE)
                .and_then(|n| n.strip_suffix(&format!("@{}", self.tag)))
                .filter(|n| !n.contains('@'));
            let mut out = json!({"handle": handle, "mine": mine.is_some()});
            if let Some(n) = mine {
                out["name"] = json!(n);
            }
            if let Some(g) = group {
                out["group"] = json!(g);
            }
            out
        };
        if let Some(h) = answer.get("layer").and_then(Json::as_str) {
            answer["layer"] = named(h);
        }
        // A `state`'s panes, and the layers a `set_view` or an `open` read.
        let mut panes: Vec<&mut Json> = Vec::new();
        if let Some(o) = answer.as_object_mut() {
            for (key, v) in o.iter_mut() {
                if key == "panes" || key == "layers" {
                    panes.extend(v.as_array_mut().into_iter().flatten());
                }
            }
        }
        for pane in panes {
            if let Some(layers) = pane.get_mut("layers").and_then(Json::as_array_mut) {
                for l in layers.iter_mut() {
                    let Some(Json::Object(named)) = l["handle"].as_str().map(named) else {
                        continue;
                    };
                    if let Some(l) = l.as_object_mut() {
                        l.extend(named);
                    }
                }
            }
        }
    }
}

/// Make this process's stdin, stdout and stderr — the MCP client's pipes —
/// uninheritable, so the cim the bridge starts doesn't hold them open: Windows
/// hands a child every inheritable handle (std starts it so), whatever its
/// own stdio is set to, and the client would wait on the pipes for as long
/// as that cim runs. Unix closes them in the child (Rust opens every other
/// file descriptor close-on-exec, and the child's 0–2 are replaced).
#[cfg(windows)]
fn keep_stdio_to_self() {
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    extern "system" {
        fn SetHandleInformation(handle: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 1;
    for handle in [
        io::stdin().as_raw_handle(),
        io::stdout().as_raw_handle(),
        io::stderr().as_raw_handle(),
    ] {
        if !handle.is_null() {
            // SAFETY: a handle of this process's own, open for its life; only
            // its inherit flag changes. A failure leaves it as it was.
            unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
        }
    }
}

/// The tools, as `tools/list` describes them.
fn tools() -> Json {
    let strings = json!({"type": "array", "items": {"type": "string"}});
    let types: Vec<String> = crate::layers::TYPES
        .iter()
        .map(|(t, takes)| format!("{t} {takes}"))
        .collect();
    let set_layer = format!(
        "Draw marks over the images: a layer of this session's, by name (or its handle, as state \
         shows it), replacing the one of that name (doc null removes it). A layer file (--layer, or \
         the user's) is hidden, faded or removed the same way, by its handle, its file untouched. \
         On pane `pane`, else on \
         every media. doc is an annotation document: {}. An annotation: {}. No field of an \
         annotation itself puts it on a frame. Types: {}. The class picks the colour; attributes \
         show on hover. Refused whole, naming each mark and what its type takes, when one can't be \
         drawn as asked (a truncated WKT, missing coordinates, an unknown type, a frame named on an \
         annotation). The answer counts the items, gives each mark's extent [x0, y0, x1, y1] (the \
         first 20: check a box lies where you meant), and lists ignored (fields nothing reads) \
         and outside (marks of which nothing shows on the image).",
        crate::layers::PER_FRAME,
        crate::layers::ANNOTATION,
        types.join("; "),
    );
    json!([
        {
            "name": "state",
            "description": "What cim has open: the panes (index, name, kind (still, tiff, concat: a run of TIFFs as one timeline of their pages, with pages per file as far as known, files: one frame a file, video, computed), discovering (its length still being found), its file's absolute path or its sequence token with its first and last files, frame count and whether that is the whole length (frames_known: a TIFF's pages are counted as they are reached unless open was asked to discover them), size in pixels, the shown frame's sample type (dtype, channels) and tone (mode, and the display window: the sample values shown black and white), layers (each its handle - a file's path, or an agent's agent:NAME - its name when it is this session's, hidden, opacity, items, and for the frame shown on_frame and shown; skipped, errors and notes when some of it didn't read)), the layout (grid, single, ab), the selected pane and the frame shown. probes: the zones, lines and pixels the user drew, each its number (for measure and capture), name, kind and place in image pixels (region x, y, w, h, or line x1, y1, x2, y2). Per pane also its own settings (show, scale, detail, invert, share_clip, global_stats, dai_rotate, rotate, flip, tsync, gsync, region_tone, and tone's clip, curve, bits_off and colormap palette) and decoded: whether the frame shown is decoded yet (until then dtype and the tone's window are absent). shows_nothing: on a timeline by time, this media has no frame at the time shown. view: by_time (the timeline lines the media up by their frames' times: the reference pane whose frames it counts, and the time in seconds; null when by frame number), zoom, center, fit, cols, control, timeline length, ab, playing, fps, loop, stats_region, tool, the layers' display (hidden classes, min_score, vector_scale, sizes, colour, classes), DAI columns and filter, docks, and command: the whole view as set_view flags, a snapshot that set_view restores.",
            "inputSchema": {"type": "object", "properties": {}},
        },
        {
            "name": "capabilities",
            "description": "What this cim can do, to ask rather than guess: its version, whether ffmpeg and ffprobe run (video needs them), the file types it opens, the layouts, the tones that can show here (an operator's only with its library loaded) and colormap palettes, the tone operators (available or not) with their presets, user presets and parameters for --op-params, the Compute kinds and how many sources each takes, the most sequences open before open needs confirm, the capture heights, every set_view flag with the value it takes, and layer_doc: the document set_layer takes, with every mark type and its coordinates.",
            "inputSchema": {"type": "object", "properties": {}},
        },
        {
            "name": "open",
            "description": "Open media in cim, each a pane: image files, a folder (its images as one sequence), a multi-page TIFF, a video, or a numbered run as PREFIX%0Nu SUFFIX,START,END (e.g. 'img_%04u.png,0,99'; the number is appended to PREFIX as is, so '0%03u.tif' with 1 is '0001.tif' - state's first_file shows the expansion). A run of TIFFs is one timeline of every file's pages in turn (a run of 4 files of 200 pages is 800 frames), its length found as frames are reached, or at once with discover. A Compute pane is compute:KIND:A (mean, median, std, div, surface, fft) or compute:KIND:A,B (add, sub), A and B pane indices counting every pane (those open, then these in order); state's compute says what it is and whether its result is there yet. A list file (.txt, one path a line) reads relative paths from the list's own folder. Added beside what is open unless replace is true. Answers once loaded, with the new panes' indices. More than 8 sequences open at once is refused unless confirm is true (heavy on memory, slow over a network mount).",
            "inputSchema": {"type": "object", "properties": {
                "media": {"type": "array", "items": {"type": "string"}, "description": "Paths or sequence tokens, as on cim's command line."},
                "flags": {"type": "array", "items": {"type": "string"}, "description": "Optional view flags applied once open (see set_view); pane indices count every pane. Checked as set_view checks them: if any is refused none applies, the media stay open, and the answer lists them in rejected."},
                "replace": {"type": "boolean", "description": "Close what is open first."},
                "confirm": {"type": "boolean", "description": "Open even past 8 sequences open at once."},
                "discover": {"type": "boolean", "description": "Find every sequence's length now, from the files' headers (no pixels decoded), rather than as frames are reached; state's frames_known turns true once done."},
            }, "required": ["media"]},
        },
        {
            "name": "goto_frame",
            "description": "Show frame N (0-based) of the timeline. Answers once there with the frame shown (frame), the one asked (asked) and the timeline's length (frames, and frames_known: whether that is all of it, else it grows as frames are reached); past the known end it shows the last frame and says clamped: true.",
            "inputSchema": {"type": "object", "properties": {
                "frame": {"type": "integer", "minimum": 0},
            }, "required": ["frame"]},
        },
        {
            "name": "playback",
            "description": "Play, pause or step the timeline, and set its rate and loop window. A step moves `by` frames (back when negative) within the loop window, as cim's Step buttons do, and answers once it has landed. Answers playing, frame, frames, fps and loop. Every argument is optional: with none it only reads the playback.",
            "inputSchema": {"type": "object", "properties": {
                "action": {"type": "string", "enum": ["play", "pause", "step"]},
                "by": {"type": "integer", "description": "Frames a step moves (default 1; negative: back)."},
                "fps": {"type": "number", "minimum": 1, "description": "Playback rate, frames a second."},
                "loop": {"type": ["array", "null"], "items": {"type": ["integer", "null"], "minimum": 0}, "description": "The loop window [LO, HI] (0-based, inclusive), [LO, null] to the end, or null for the whole timeline."},
            }},
        },
        {
            "name": "set_view",
            "description": "Set the view with cim's command-line flags, e.g. [\"--mode\", \"single\", \"--pane\", \"1\"], [\"--zoom\", \"4\", \"--center\", \"120,80\"] (image pixels), [\"--mode\", \"grid\", \"--cols\", \"2\"], [\"--mode\", \"ab\", \"--ab\", \"0,1,0.5\"], [\"--frame\", \"12\"]. `cim --help` lists them all. All or nothing: a value that doesn't read, a pane, layer or column index past what is open, a per-pane list longer than the panes, a frame past the known end or an unknown operator or preset refuses the whole call, naming each flag, its value and what it takes; otherwise the answer lists the flags applied - and with --layer, once the files are read, what each layer holds and what of it didn't read (skipped, errors, notes). --layer-off hides a layer, it stays in the list: set_layer with its handle and doc null removes it.",
            "inputSchema": {"type": "object", "properties": {
                "flags": strings,
                "dry_run": {"type": "boolean", "description": "Check the flags only: refused as they would be, else would_apply lists them and nothing changes."},
            }, "required": ["flags"]},
        },
        {
            "name": "set_layer",
            "description": set_layer,
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string", "description": "The layer's name (no '#' or '@'), or its handle."},
                "doc": {"type": ["object", "null"], "description": "The annotation document, or null to remove the layer. Left out, the document is kept: to change hidden or opacity only."},
                "pane": {"type": "integer", "minimum": 0, "description": "Optional pane index."},
                "hidden": {"type": "boolean", "description": "Optional: hide the layer (true) or show it (false); kept as it was when left out."},
                "opacity": {"type": "number", "minimum": 0, "maximum": 1, "description": "Optional: draw the layer at this opacity; kept as it was when left out."},
            }, "required": ["name"]},
        },
        {
            "name": "get_layer",
            "description": "Read a layer back as cim holds it, on each pane that has it (or pane `pane`): the document, the items cim read of it (the whole document), its errors, whether it is hidden, its opacity, and for the frame shown (frame) the items on it (on_frame) and those drawn (shown: the layers' display filters applied - set_view's --layer-hide-class, --layer-min-score - and none while hidden). The --layer-* display flags apply to every layer, an agent's too; shown is how to see their effect. By name (this session's) or handle (any layer, a file's too: no doc then, but its items, skipped - marks not drawn - and notes saying why).",
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string", "description": "The layer's name, or its handle."},
                "pane": {"type": "integer", "minimum": 0, "description": "Optional pane index."},
            }, "required": ["name"]},
        },
        {
            "name": "close",
            "description": "Close pane `pane`; the panes after it move down one index.",
            "inputSchema": {"type": "object", "properties": {
                "pane": {"type": "integer", "minimum": 0},
            }, "required": ["pane"]},
        },
        {
            "name": "export",
            "description": "Write the view to a file as cim's export does, for a person to look at later: path .png or .jpg (the frame shown), .tif (a stack) or .mp4 (needs ffmpeg). In the view's layout, its tone and layers; frames [FROM, TO] (0-based, inclusive) or \"all\" (default for .tif and .mp4: the whole timeline, which must be known: open with discover first); height in pixels; flags: export flags only (--export-region X,Y,W,H, --labels 1, --fps F, --crf N, --jpeg-quality N, --png-bg, --label-*). Settings apply to this export alone. A relative path is from cim's working directory. Answers once the file is written, with its absolute path.",
            "inputSchema": {"type": "object", "properties": {
                "path": {"type": "string"},
                "frames": {"description": "[FROM, TO] or \"all\"."},
                "height": {"type": "integer", "minimum": 16},
                "flags": strings,
            }, "required": ["path"]},
        },
        {
            "name": "capture",
            "description": "A PNG of cim's view as shown - layout, frame, tone and layers - as cim's export composes it, and the same in words: each pane drawn with its place in the picture (rect: x, y, w, h in its pixels), media, frame, zoom (picture pixels per image pixel), the image rect seen (unturned panes), rotation, flip, tone (mode, window) and layers (items on the frame, and drawn). Waits for an open, a layer or a Compute result still on its way. With region or probe, only that part of the images, on every pane shown, at its own resolution - the user's view is left as it is.",
            "inputSchema": {"type": "object", "properties": {
                "height": {"type": "integer", "minimum": 64, "maximum": 4096, "description": "Height in pixels; by default the view's own, with the longest side at most 1568. Marks and tags are drawn no smaller than on screen."},
                "region": {"type": "array", "items": {"type": "number"}, "minItems": 4, "maxItems": 4, "description": "[x, y, w, h] in image pixels: capture that part of the images only, 1:1 by default (longest side at most 1568)."},
                "probe": {"type": "integer", "minimum": 1, "description": "A probe's number (as a chat about it names it): capture its area only - a zone's rect, a line with a margin round it, a pinned pixel with 64 px round it."},
            }},
        },
        {
            "name": "measure",
            "description": "The numbers of the images: mean, std (population), min, max and count of the source samples (at their own depth, whatever the tone shows; a colour pixel counts as its Rec. 709 luminance; NaN and infinities left out) over a region, along a line, or over a probe the user drew - else the whole image - on pane `pane`, else on every one. One frame (the one shown, or frame), or a series over frames, answered as columns, a value a frame: a mean over time, a drift, a flicker. One frame also gives the samples along a line (values, a point a pixel; null off the image), the histogram of a region (histogram: true; bin i of counts holds the value first + i x step), and a lone pixel's channels. The view stays as it is, and frames not in memory are decoded for it: a long series stops after 45 s with next, the frame to ask again from.",
            "inputSchema": {"type": "object", "properties": {
                "region": {"type": "array", "items": {"type": "number"}, "minItems": 4, "maxItems": 4, "description": "[x, y, w, h] in image pixels, x, y the top-left corner; [x, y, 1, 1] is one pixel."},
                "line": {"type": "array", "items": {"type": "number"}, "minItems": 4, "maxItems": 4, "description": "[x1, y1, x2, y2] in image pixels."},
                "probe": {"type": "integer", "minimum": 1, "description": "A probe's number, as state's probes list it."},
                "pane": {"type": "integer", "minimum": 0},
                "frame": {"type": "integer", "minimum": 0, "description": "One timeline frame (0-based); by default the one shown."},
                "frames": {"description": "A series: [FROM, TO] (0-based, inclusive) or \"all\" (the timeline's length must be known: open with discover)."},
                "every": {"type": "integer", "minimum": 1, "description": "Of frames, one in this many."},
                "histogram": {"type": "boolean", "description": "Of one frame's region: its histogram too."},
            }},
        },
        {
            "name": "reply",
            "description": "Answer the user in one of their chats in cim's Agent panel: a message that began [cim chat cN, about ...] is answered in chat cN, where the user reads it. Write it like a text message: one or two short sentences (under about 200 characters), the answer first, no greeting, preamble, lists, headings or markdown - the chat is a narrow panel of bubbles. Plain text only (cim's fonts). Say what you changed in the view or drew, if anything; put anything longer in the conversation instead. Answers with the chat and whether the user has it in front of them.",
            "inputSchema": {"type": "object", "properties": {
                "chat": {"type": "string", "description": "The chat's id, as the message gave it: c1, c2..."},
                "text": {"type": "string", "description": "The answer."},
            }, "required": ["chat", "text"]},
        },
    ])
}

/// Run the bridge until the client closes stdin: one JSON-RPC message a
/// line in, one answer a line out. The exit code.
pub fn run() -> i32 {
    let bridge = Bridge::for_user();
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            return 1;
        };
        if line.trim().is_empty() {
            continue;
        }
        let answer = match serde_json::from_str::<Json>(&line) {
            Ok(msg) => bridge.handle(&msg),
            Err(e) => Some(json!({"jsonrpc": "2.0", "id": null,
                "error": {"code": -32700, "message": format!("not JSON: {e}")}})),
        };
        if let Some(answer) = answer {
            if writeln!(stdout, "{answer}")
                .and_then(|()| stdout.flush())
                .is_err()
            {
                return 1;
            }
        }
    }
    0
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::channel::Opened;

    /// A bridge to a channel of the test's own, which a thread answers as
    /// the app would — and which it may not start a cim for.
    fn bridge(name: &str) -> (Bridge, std::thread::JoinHandle<Vec<Json>>) {
        let dir = crate::testutil::fixture_dir(name);
        let endpoint = Endpoint {
            path: dir.join("run").join("cim-test.sock"),
        };
        let Opened::Listening(server) = channel::listen_at(endpoint.clone(), None) else {
            panic!("listening");
        };
        // The app: answers five requests, then tells what it was asked.
        let app = std::thread::spawn(move || {
            let mut seen = Vec::new();
            while seen.len() < 5 {
                for req in server.requests() {
                    seen.push(req.body.clone());
                    match req.op.as_str() {
                        "capture" => req
                            .reply
                            .ok(json!({"png": "iVBO", "width": 8, "height": 6, "frame": 2})),
                        "goto_frame" => req.reply.fail("no such frame"),
                        _ => req.reply.ok(json!({"panes": []})),
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            seen
        });
        let bridge = Bridge {
            endpoint,
            tag: "t".into(),
            launch: false,
        };
        (bridge, app)
    }

    fn call(b: &Bridge, name: &str, arguments: Json) -> Json {
        let msg = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}});
        let answer = b.handle(&msg).unwrap();
        assert_eq!(answer["id"], 7);
        answer["result"].clone()
    }

    #[test]
    fn the_bridge_speaks_mcp_and_relays_the_tools() {
        let (b, app) = bridge("mcp_bridge");
        let init = b
            .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": "2025-03-26", "capabilities": {}}}))
            .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "cim");
        assert!(b
            .handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .is_none());
        let list = b
            .handle(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
            .unwrap();
        let names: Vec<&str> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "state",
                "capabilities",
                "open",
                "goto_frame",
                "playback",
                "set_view",
                "set_layer",
                "get_layer",
                "close",
                "export",
                "capture",
                "measure",
                "reply"
            ]
        );
        let unknown = b
            .handle(&json!({"jsonrpc": "2.0", "id": 3, "method": "nope"}))
            .unwrap();
        assert_eq!(unknown["error"]["code"], -32601);

        let opened = call(
            &b,
            "open",
            json!({"media": ["a.tif"], "flags": ["--frame", "2"]}),
        );
        assert!(opened["isError"].is_null(), "{opened}");
        let shot = call(&b, "capture", json!({"height": 100}));
        assert_eq!(shot["content"][0]["type"], "image");
        assert_eq!(shot["content"][0]["data"], "iVBO");
        let failed = call(&b, "goto_frame", json!({"frame": 99}));
        assert_eq!(failed["isError"], true);
        assert_eq!(failed["content"][0]["text"], "no such frame");
        let bad = call(
            &b,
            "set_layer",
            json!({"name": "a#b", "doc": {"annotations": []}}),
        );
        assert_eq!(bad["isError"], true, "refused before reaching cim");
        call(
            &b,
            "set_layer",
            json!({"name": "marks", "doc": null, "pane": 1}),
        );
        let theirs = call(
            &b,
            "set_layer",
            json!({"name": "agent:x@other", "doc": null}),
        );
        assert_eq!(
            theirs["isError"], true,
            "another session's layer isn't replaced"
        );
        // The handle `state` shows addresses the same layer as the name.
        call(
            &b,
            "set_layer",
            json!({"name": "agent:marks@t", "doc": null}),
        );

        let seen = app.join().unwrap();
        assert_eq!(seen[0]["args"], json!(["a.tif", "--frame", "2"]));
        assert_eq!(seen[1]["height"], 100);
        assert_eq!(seen[3]["name"], "marks@t", "the session's own layer");
        assert_eq!(seen[3]["pane"], 1);
        assert_eq!(seen[4]["name"], "marks@t", "by its handle");
    }

    /// The layers in an answer carry the agent's own name beside cim's
    /// handle, and say which are this session's.
    #[test]
    fn layers_are_named_as_the_agent_named_them() {
        let b = Bridge {
            endpoint: Endpoint {
                path: std::path::PathBuf::from("unused"),
            },
            tag: "t".into(),
            launch: false,
        };
        let mut state = json!({"panes": [{"layers": [
            {"handle": "agent:marks@t", "items": 2}, {"handle": "agent:marks@t#gt"},
            {"handle": "agent:x@9"}, {"handle": "/data/det.csv"}
        ]}]});
        b.name_layers(&mut state);
        assert_eq!(
            state["panes"][0]["layers"],
            json!([
                {"handle": "agent:marks@t", "name": "marks", "mine": true, "items": 2},
                {"handle": "agent:marks@t#gt", "name": "marks", "group": "gt", "mine": true},
                {"handle": "agent:x@9", "mine": false},
                {"handle": "/data/det.csv", "mine": false},
            ])
        );
        // As the layers a `set_view` read.
        let mut read = json!({"layers": [{"pane": 0, "layers": [{"handle": "agent:m@t"}]}]});
        b.name_layers(&mut read);
        assert_eq!(read["layers"][0]["layers"][0]["mine"], true);
        assert_eq!(b.layer_name("marks"), Some("marks"));
        assert_eq!(b.layer_name("agent:marks@t"), Some("marks"));
        assert_eq!(b.layer_name("marks@t"), Some("marks"));
        assert_eq!(b.layer_name("agent:marks@u"), None);
        assert_eq!(b.layer_name("a#b"), None);
    }

    #[test]
    fn without_a_cim_the_tool_says_so() {
        let dir = crate::testutil::fixture_dir("mcp_none");
        let b = Bridge {
            endpoint: Endpoint {
                path: dir.join("cim-none.sock"),
            },
            tag: "t".into(),
            launch: false,
        };
        let r = call(&b, "state", json!({}));
        assert_eq!(r["isError"], true);
    }
}
