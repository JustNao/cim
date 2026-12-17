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
look at what is open with `state`, move with `goto_frame` and `set_view`, draw marks \
over the images with `set_layer` (boxes, polygons, points, lines, arrows, crosses, \
circles, texts, in image pixel coordinates), and see the result with `capture`. Paths \
are this machine's. Texts are drawn in cim's own fonts: keep them to plain text \
(letters, digits, common punctuation) - no emoji, symbols or other scripts, which \
may show as boxes.";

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
            "open" => {
                let mut all = list("media");
                all.extend(list("flags"));
                json!({"op": "open", "args": all, "replace": args.get("replace").cloned().unwrap_or(json!(false))})
            }
            "goto_frame" => {
                json!({"op": "goto_frame", "frame": args.get("frame").cloned().unwrap_or(Json::Null)})
            }
            "set_view" => json!({"op": "set_view", "args": list("flags")}),
            "set_layer" => {
                let layer = args.get("name").and_then(Json::as_str).unwrap_or_default();
                if layer.trim().is_empty() || layer.contains(['#', '@']) {
                    return Err("set_layer needs a name, without '#' or '@'".into());
                }
                let mut req = json!({
                    "op": "set_layer",
                    "name": format!("{layer}@{}", self.tag),
                    "doc": args.get("doc").cloned().unwrap_or(Json::Null),
                });
                if let Some(p) = args.get("pane") {
                    req["pane"] = p.clone();
                }
                req
            }
            "capture" => {
                let mut req = json!({"op": "capture"});
                if let Some(h) = args.get("height") {
                    req["height"] = h.clone();
                }
                req
            }
            _ => return Err(format!("no tool {name:?}")),
        };
        let mut answer = self.ask(req)?;
        if name == "capture" {
            let png = answer["png"].take();
            let what = format!(
                "frame {}, {} x {} pixels",
                answer["frame"], answer["width"], answer["height"]
            );
            return Ok(json!([
                {"type": "image", "data": png, "mimeType": "image/png"},
                {"type": "text", "text": what},
            ]));
        }
        if let Some(o) = answer.as_object_mut() {
            o.remove("ok");
        }
        Ok(json!([{"type": "text", "text": answer.to_string()}]))
    }
}

/// The tools, as `tools/list` describes them.
fn tools() -> Json {
    let strings = json!({"type": "array", "items": {"type": "string"}});
    json!([
        {
            "name": "state",
            "description": "What cim has open: the panes (index, name, frame count, size in pixels, layers), the layout (grid, single, ab), the selected pane and the frame shown.",
            "inputSchema": {"type": "object", "properties": {}},
        },
        {
            "name": "open",
            "description": "Open media in cim, each a pane: image files, a folder (its images as one sequence), a multi-page TIFF, a video, or a numbered run as PREFIX%0Nu SUFFIX,START,END (e.g. 'img_%04u.png,0,99'). Added beside what is open unless replace is true. Answers once loaded, with the new panes' indices.",
            "inputSchema": {"type": "object", "properties": {
                "media": {"type": "array", "items": {"type": "string"}, "description": "Paths or sequence tokens, as on cim's command line."},
                "flags": {"type": "array", "items": {"type": "string"}, "description": "Optional view flags applied once open (see set_view); pane indices count every pane."},
                "replace": {"type": "boolean", "description": "Close what is open first."},
            }, "required": ["media"]},
        },
        {
            "name": "goto_frame",
            "description": "Show frame N (0-based) of the timeline.",
            "inputSchema": {"type": "object", "properties": {
                "frame": {"type": "integer", "minimum": 0},
            }, "required": ["frame"]},
        },
        {
            "name": "set_view",
            "description": "Set the view with cim's command-line flags, e.g. [\"--mode\", \"single\", \"--pane\", \"1\"], [\"--zoom\", \"4\", \"--center\", \"120,80\"] (image pixels), [\"--mode\", \"grid\", \"--cols\", \"2\"], [\"--mode\", \"ab\", \"--ab\", \"0,1,0.5\"], [\"--frame\", \"12\"]. `cim --help` lists them all.",
            "inputSchema": {"type": "object", "properties": {"flags": strings}, "required": ["flags"]},
        },
        {
            "name": "set_layer",
            "description": "Draw marks over the images: a layer of this session's, by name, replacing the one of that name (doc null removes it). On pane `pane`, else on every media. doc is an annotation document: {\"annotations\": [...]} for every frame, or {\"frames\": [{\"frame_index\": N, \"annotations\": [...]}]} per frame. An annotation: {\"class_id\": ..., \"data\": {\"type\": T, \"coordinates\": C}, \"attributes\": {...}} in image pixels (x right, y down). Types: bbox [xc, yc, w, h]; obbox [xc, yc, w, h, degrees]; polygon WKT 'POLYGON ((x y, ...))'; keypoint [x, y]; line WKT 'LINESTRING (x y, ...)' or [x1, y1, x2, y2, ...] (its length shows on hover); arrow [x1, y1, x2, y2] (head at the second point); cross [x, y]; circle [xc, yc, radius]; text [x, y] with \"text\": \"...\" in data (its bottom-left at the point; plain text only); classification (no coordinates: a label of the image). The class picks the colour; attributes show on hover.",
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string", "description": "The layer's name (no '#' or '@')."},
                "doc": {"type": ["object", "null"], "description": "The annotation document, or null to remove the layer."},
                "pane": {"type": "integer", "minimum": 0, "description": "Optional pane index."},
            }, "required": ["name", "doc"]},
        },
        {
            "name": "capture",
            "description": "A PNG of cim's view as shown - layout, frame, tone and layers - as cim's export composes it. Waits for an open or a layer still loading.",
            "inputSchema": {"type": "object", "properties": {
                "height": {"type": "integer", "minimum": 64, "maximum": 4096, "description": "Height in pixels; the view's own by default."},
            }},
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
        // The app: answers four requests, then tells what it was asked.
        let app = std::thread::spawn(move || {
            let mut seen = Vec::new();
            while seen.len() < 4 {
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
                "open",
                "goto_frame",
                "set_view",
                "set_layer",
                "capture"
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
        let bad = call(&b, "set_layer", json!({"name": "a#b", "doc": null}));
        assert_eq!(bad["isError"], true, "refused before reaching cim");
        call(
            &b,
            "set_layer",
            json!({"name": "marks", "doc": null, "pane": 1}),
        );

        let seen = app.join().unwrap();
        assert_eq!(seen[0]["args"], json!(["a.tif", "--frame", "2"]));
        assert_eq!(seen[1]["height"], 100);
        assert_eq!(seen[3]["name"], "marks@t", "the session's own layer");
        assert_eq!(seen[3]["pane"], 1);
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
