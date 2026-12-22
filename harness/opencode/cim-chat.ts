// cim-chat: the user's messages from cim's Agent panel, into the opencode
// conversation that drives cim (docs/arch/layers.md, §19.4).
//
// cim keeps the user's chats; it can't reach the agent, which only calls it
// (MCP). This plugin fetches the messages from cim's channel - the same
// private endpoint the `cim --mcp` bridge talks to - and sends each into the
// opencode session that last used one of cim's tools, as the user's own
// message: it shows in that conversation, and the agent answers with cim's
// `reply` tool, which puts the answer back in the chat in cim.
//
// The session: the one whose agent last called a tool of the MCP server named
// `server` (option, default "cim"). Until one has, nothing is fetched, and the
// messages wait in cim.
//
// The fetch: `chat_wait`, which cim answers with the messages not yet handed
// over, or holds until one is sent (25 s at most) - so a message reaches the
// session as it is sent, with no polling to speak of.
//
// The agent at work: `chat_status`, sent as the session's turns start and end,
// so cim shows it while the agent thinks. cim forgets it after 30 s, so it is
// repeated while a turn lasts.

import { Plugin } from "@opencode/plugin"
import { connect, type Socket } from "node:net"
import { hostname, tmpdir, userInfo } from "node:os"
import { join } from "node:path"

/** `text` with only [A-Za-z0-9._-] kept, anything else `_` - as cim names its
 * endpoint (`channel::sanitise`). */
function sanitise(text: string): string {
  const s = Array.from(text)
    .map((c) => (/^[A-Za-z0-9._-]$/.test(c) ? c : "_"))
    .join("")
  return s === "" ? "_" : s
}

/** This user's cim endpoint on this machine (`channel::Endpoint::for_user`): a
 * named pipe on Windows, else a socket in the runtime folder, or in the temp
 * folder's `cim-<uid>`. */
function endpoint(): string {
  if (process.platform === "win32") {
    return `\\\\.\\pipe\\cim-${sanitise(process.env.USERNAME ?? "")}`
  }
  const runtime = process.env.XDG_RUNTIME_DIR
  const uid = typeof process.getuid === "function" ? process.getuid() : userInfo().uid
  const dir = runtime && runtime.startsWith("/") ? join(runtime, "cim") : join(tmpdir(), `cim-${uid}`)
  return join(dir, `cim-${sanitise(hostname())}.sock`)
}

/** How often a turn still going is told to cim again. */
const REPEAT_MS = 10_000

const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms))

/** One request to cim, a line of JSON each way, on a connection of its own. */
function ask(path: string, body: object, track: (s?: Socket) => void): Promise<any> {
  return new Promise((resolve, reject) => {
    const sock = connect({ path })
    track(sock)
    let got = ""
    // cim holds a chat_wait for 25 s at most.
    sock.setTimeout(60_000, () => sock.destroy(new Error("cim did not answer")))
    sock.on("connect", () => sock.write(JSON.stringify(body) + "\n"))
    sock.on("data", (chunk) => {
      got += chunk.toString("utf8")
      const end = got.indexOf("\n")
      if (end >= 0) {
        sock.end()
        try {
          resolve(JSON.parse(got.slice(0, end)))
        } catch (e) {
          reject(e)
        }
      }
    })
    sock.on("error", reject)
    sock.on("close", () => {
      track(undefined)
      reject(new Error("closed"))
    })
  })
}

export default Plugin.define({
  id: "cim-chat",
  async setup(ctx) {
    const options = (ctx.options ?? {}) as { server?: string; endpoint?: string }
    const server = options.server ?? "cim"
    const path = options.endpoint ?? endpoint()
    let session: string | undefined
    let stopped = false
    let open: Socket | undefined

    // Whether the session is in a turn, as cim is told: one word at a time, so
    // none overtakes another; with no cim answering, nothing to tell.
    let busy = false
    let telling: Promise<unknown> = Promise.resolve()
    const tell = () => {
      const word = busy
      telling = telling.then(() => ask(path, { op: "chat_status", busy: word }, () => {}).catch(() => {}))
    }
    const turn = (now: boolean) => {
      if (busy === now) return
      busy = now
      tell()
    }
    const repeat = setInterval(() => {
      if (busy) tell()
    }, REPEAT_MS)

    // A tool of cim's MCP server: opencode names it after the server.
    const ours = (tool: string) =>
      tool === server || ["_", ".", ":", "/", "__"].some((sep) => tool.startsWith(server + sep))
    const hook = await ctx.tool.hook("execute.after", async (event: { tool: string; sessionID: string }) => {
      if (!ours(event.tool)) return
      session = event.sessionID
      // It called a tool, so it is in a turn: its start may have been missed.
      turn(true)
    })

    const events = new AbortController()
    const follow = async () => {
      while (!stopped) {
        try {
          const stream = ctx.event.subscribe({
            types: [
              "session.execution.started",
              "session.execution.succeeded",
              "session.execution.failed",
              "session.execution.interrupted",
            ],
            signal: events.signal,
          })
          for await (const event of stream) {
            // Sent whatever the types asked for.
            if (event.type === "server.connected") continue
            if (event.data.sessionID === session) turn(event.type === "session.execution.started")
          }
        } catch (e) {
          if (!stopped) console.error("cim-chat: lost the session's events:", e)
        }
        // The turn's end may be missed: better not to say it is still going.
        turn(false)
        if (!stopped) await sleep(3000)
      }
    }
    void follow()

    const run = async () => {
      while (!stopped) {
        if (!session) {
          await sleep(1000)
          continue
        }
        let answer: any
        try {
          answer = await ask(path, { op: "chat_wait" }, (s) => (open = s))
        } catch {
          // No cim answering (not started, closed): ask again in a while.
          await sleep(3000)
          continue
        }
        if (!answer?.ok) {
          await sleep(3000)
          continue
        }
        for (const m of answer.messages ?? []) {
          try {
            await ctx.session.prompt({ sessionID: session, text: String(m.text) })
          } catch (e) {
            console.error(`cim-chat: could not send ${m.chat}'s message to the session:`, e)
          }
        }
      }
    }
    void run()

    return async () => {
      stopped = true
      events.abort()
      clearInterval(repeat)
      open?.destroy()
      await (hook as { dispose?: () => Promise<void> | void } | undefined)?.dispose?.()
    }
  },
})
