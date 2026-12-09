# Connect channel permissions

A phone paired through SenClaw Connect reaches the daemon over the relay: chat
messages, session control frames, and `API_REQ` frames that replay REST calls
through the UI router. Before access levels, every paired phone could do
everything the operator can, including adding MCP servers, rewriting hooks and
reading provider API keys. Now each Connect channel has a policy, and the
daemon checks it before anything runs.

Code: [`src/channels/policy.rs`](../src/channels/policy.rs) (model, route
classifier, tool check, key hiding, activity log),
[`src/gateway/ui_server/relay_bridge.rs`](../src/gateway/ui_server/relay_bridge.rs)
(REST tunnel enforcement), `wire_app_channel_controls` in
[`src/lib.rs`](../src/lib.rs) (control frames and chat messages),
[`src/gateway/ui_server/channel_policy.rs`](../src/gateway/ui_server/channel_policy.rs)
(owner REST). Research and design:
`plans/reports/research-261209-2053-connect-channel-permissions.md`.

## Model

Stored in `channel_policies` (one row per channel, JSON):

| Field | Meaning |
|---|---|
| `preset` | `full`, `standard`, `chat`, `read`, `custom` |
| `areas` | `chat space code cowork wiki auto skills usage` → `read` / `write` (missing = none) |
| `admin` | any of `plugins mcp hooks llm fs runtime auth`, plus `other` (unclassified routes, full only). Never implied by write access |
| `secrets` | credential fields reach the phone; default off |
| `autonomyCap` | `ask` / `auto` / `full`: an app chat runs no further than this, whatever Settings → Agent behavior says |
| `approveCards` | the phone may answer permission cards and approve plans |
| `allChats` | the phone may read every chat — web/desktop, other phones and earlier pairings, Telegram — not only its own (on for full; a row without it follows `admin:other`) |
| `writeAllChats` | the phone may also send into those chats (`POST /api/chats/:jid/message`); needs `allChats` and write on chat (on for full; a row without it follows `admin:other`) |

Levels: **standard** (the default for a new pairing) is write on every area
except skills and usage (read), no admin, cap `auto`. **chat** is chat only,
cap `ask`. **read** is read everywhere, no cards. **full** is everything, cap
`full`.

A channel with **no row** was paired before this existed. It keeps full access
(`legacy: true`), and the desktop shows a warning until the owner picks a
level. Its API keys are hidden too: control frames are not end-to-end
encrypted, so the hub could read them.

## Enforcement

- **REST tunnel**: `classify(method, path)` maps a request to a scope; an `/api`
  path it does not know needs `admin:other` (fail closed).
  `every_documented_route_is_classified` fails when a route in
  `docs/openapi-daemon.yaml` falls through, so a new route prefix must be added
  to `classify`. A request that names a chat (`?jid=`, `/api/chats/{jid}`) must
  name one of the channel's own sessions (`app:<relay id>:…`), a team with
  cowork access, a code session with code access, or the channel must have
  `allChats`. A refusal is `403 {"error":"forbidden","scope":"admin:mcp"}`.
- **Keys**: without `secrets`, every credential string in a JSON response
  (`apiKey`, `token`, `secret`, `password`, …) becomes `••••••`, and a write
  whose body sends that placeholder back is refused with 400 (saving it would
  replace the real key).
- **Control frames**: session list/select/history need read on chat;
  create/update/delete need write. With `allChats` the session list also
  carries every other chat that has messages (`readOnly: true`, `source`
  `app`/`web`/`channel`; schedules, teams, code sessions and virtual workers
  excluded); the app reads them through `/api/chat/history` and never selects
  them. With `writeAllChats` an entry is `writable: true` and the app sends
  into it with `POST /api/chats/:jid/message` (stored, shown to the desktop as
  `incoming`, queued to the chat's agent); the bridge refuses that route for a
  chat the level may not write with `403 chat:other:write`. While such a chat
  is open the app posts `/api/relay/watch {jid}` (answered by the bridge,
  `channels::relay_watch`, in memory, one chat per device) and the app-event
  forwarder mirrors that chat's events — `agent:delta`, `agent:reply`,
  `tool:execution`, state — to the phone. History with tool steps is
  `/api/chat/history?include_tools=1`. Profile
  choices (list, select, create, rebind) all come from `selectable_agents`:
  the bound profiles, else every profile when the level may write to chat. A chat message from a channel without write
  on chat is dropped.
- **Tools**: in an `app:` chat, `run_single_tool` refuses tools the level does
  not grant (`tool_scope`: Bash/Edit/Write need write on code, `space_*` space,
  `wiki_*` wiki, `browser_*` admin:fs, a Space App's own tools space). This is
  before the permission layer, so an approval card cannot grant the phone what
  its level withholds.
- `GET /api/relay/self` is answered by the bridge itself (only it knows the
  caller) with the caller's policy, so the app can hide screens it would be
  refused.

## Owner REST (desktop)

`GET /api/channels/policies`, `GET|PUT /api/channels/:id/policy`
(`{preset}` or `{policy}`), `GET /api/channels/:id/activity` (the last 200
requests, in memory, cleared on restart), `POST /api/channels/:id/grant`
(`{scope}` from the activity list; makes the level custom). A device reaches
none of them: `/api/channels` is `admin:auth`. `register:channel` takes
`preset` or `policy`.

## Not covered

- Control frames and REST bodies are still plaintext to the hub (only chat
  messages are end-to-end encrypted).
- A policy change applies to the next request; a turn already running keeps
  the autonomy it started with.
- The WS gateway is not reachable from the relay, so it is not gated here.
