# cim-chat: cim's Agent panel in your opencode conversation

cim's **Agent** window lets you write to the agent from cim: about the view, or
about a probe or an annotation (right-click it, **Chat with the agent**). MCP only
lets the agent call cim, so cim can't send your message into the conversation
itself. This opencode plugin does it: it fetches your messages from cim and sends
each into the opencode session that drives cim, **as your own message**, so it
shows in that conversation. The agent answers with cim's `reply` tool, and the
answer appears in the chat in cim.

See `docs/arch/layers.md` §19.4.1 for how it works.

## Install

1. **cim's MCP server**, named `cim`, in your opencode config, e.g. in
   `opencode.jsonc` (check the exact keys against your opencode version):

   ```jsonc
   {
     "mcp": {
       "servers": {
         "cim": { "type": "local", "command": ["cim", "--mcp"] }
       }
     }
   }
   ```

2. **The plugin**: copy (or link) `cim-chat.ts` into `.opencode/plugins/` of your
   project, or `~/.config/opencode/plugins/` for every project. opencode loads the
   files there by itself. It is a v2 server plugin (`@opencode/plugin`).

   To set options, list it in the config instead:

   ```jsonc
   {
     "plugins": [
       { "package": "./path/to/cim-chat.ts", "options": { "server": "cim" } }
     ]
   }
   ```

   - `server`: the name of cim's MCP server in your config (default `cim`).
   - `endpoint`: cim's channel, if it isn't the default one: the socket
     `$XDG_RUNTIME_DIR/cim/cim-<host>.sock` (else `<tmp>/cim-<uid>/cim-<host>.sock`),
     or the pipe `\\.\pipe\cim-<user>` on Windows.

## Use

- Have the agent use cim once (open something, look at the state): from then on,
  the plugin knows the session, and messages you write in cim's Agent window go
  into it. It is the session whose agent last called one of cim's tools.
- The Agent window says **The agent is listening** while the plugin is fetching.
  Before that, your messages wait in cim, and go once it does.
- **Agent is working** shows there while the session runs a turn, thinking
  included: the plugin tells cim as each turn starts and ends.
- cim's rail shows the **Agent** button only while the plugin is fetching or the
  agent is at work.
- A message arrives as `[cim chat c2, about Zone 1] your words`, followed by the
  view it was sent from (frame, zoom, pane) and what the chat is about (the
  probe's place, the annotation's layer, class and shape). If the agent is busy,
  opencode queues it.
- The agent is told to answer SMS-style: a sentence or two, the answer first,
  no lists or markdown, so the bubbles stay small. Anything longer it writes in
  the opencode conversation.

## Limits

- One agent session at a time: with several, a message goes to whichever
  plugin asks cim first.
- cim keeps the chats in memory only: they are gone when cim closes.
- A message handed over just as the plugin stops (opencode closing) can be lost.
