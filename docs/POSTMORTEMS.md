# Postmortems

Bugs that were actually paid for. Each line names a failure mode, not a feature — **this is not a changelog**, and that is the whole point of keeping it. A bug you can't name will be rewritten by the next person who finds the code "confusing".

Moved out of `TODO.md` so that file only holds what is still missing. Nothing here is open.

---

## Orchestration

- [x] **The router used its *engine's* subagents, not HyprDesk's.** Codex ships `spawn_agent` / `list_agents` / `send_message` / `wait_agent` natively; OpenCode ships `task`; Claude ships `Task`. Two near-identical toolsets with the same semantics — and the router picked its own, which is the sensible thing to do when both are on the table. The result: **an empty app**, not a single tile, while the router reported that it had "coordinated three workers in parallel". They can't be turned off (with `features.enable_fanout=false` codex's tool list is byte-identical), so the only lever is the role — and the rule ships **with its consequence**, because a rule without one is a preference, and preferences lose under pressure.

- [x] **Workers on OpenCode started before the tunnel existed, and stayed mute.** The initial task was typed into the PTY after a **hardcoded `sleep(6s)`**, with no idea whether the MCP had connected. A race — and only OpenCode ran it: claude and codex get the task as `argv`, so their CLI finishes booting (MCP included) before the model's first turn. When OpenCode lost the race the model started working **without the tunnel's tools and never looked again**: the worker couldn't `report_to_router` even if it wanted to — *it didn't have it*. One of them reverse-engineered our own `.mjs`, found the endpoint, and tried to POST by hand. Now the MCP **announces itself** (`/mcp_ready`, from `server.oninitialized`) and the app waits for that signal before speaking.

- [x] **Two workers reporting at once fused into one message, and one report vanished.** A tunnel message is **two writes** — the text, and the Enter 350 ms later (glued to the text, the CLI reads it as a *paste* and never submits). Nothing serialised them, so a second message landing inside that gap wrote its text onto the **same input line**, and the first Enter submitted **both as one**; the second Enter submitted a blank line. Both `/message` calls answered `ok`. No error anywhere — the second worker's report was simply *inside* the first one, and the router read a single mangled blob. It only bites when several workers finish **together**, which is to say: exactly when the parallelism we've been building actually works. `inject()` now holds a lock across text→pause→Enter.

- [x] **A dead agent kept its tunnel flag.** `tunnels` never dropped the agent on death, and the id is **reused** when the worker is revived (`worker_launch` resumes with the same `agent_id`) — so `wait_for_tunnel` would have answered "ready" for an MCP that hadn't handshaked yet. The mute-worker bug, rearmed.

## Security

- [x] **The control server had no authentication.** It listened on `127.0.0.1` with an ephemeral port, and its only defence was that nobody knew the port. Any web page — **including one open in HyprDesk's own browser tile** — could scan localhost and fire `POST /spawn_worker`: the browser wouldn't let it *read* the reply, but the POST **executes**, and a worker starts with permissions bypassed on purpose. Code execution, served by a tab. Every route now requires a per-process token (`HYPRDESK_TOKEN`, handed to each agent's MCP via env) in a custom header — which also forces a CORS preflight that a browser cannot pass, since we never answer `OPTIONS`. Two locks, not one.

- [x] **Claude agents lost every user MCP.** We passed `--strict-mcp-config`, which per `claude --help` means *"only use MCP servers from `--mcp-config`, ignoring all other MCP configurations"*. An agent inside HyprDesk could do **less** than the same agent outside it. Codex never had the bug (its `-c` flags merge), which is why it went unnoticed.

## Data loss

- [x] **Tests.** 12 of them, concentrated on the layer that **destroyed a real index on disk** (`workspaces.json` was found as `[]` with every workspace folder still sitting there): atomic writes, index recovery from the state files, legacy migration, "a failed read is never persisted", "deleting a linked workspace never touches the user's folder". Plus worktree GC and the idle flusher. CI runs them on Windows and macOS.

- [x] **Worktree GC.** Orphaned worktrees piled up in `~/HyprDesk/.worktrees/` when a workspace left the index (4 had to be deleted by hand). `worktree::gc_orphans()` collects them at startup: a worktree whose workspace hash is no longer known is garbage.

## Platform

- [x] **`Ctrl+V` pasted twice, and could send the message for you.** The handler returned `false` so xterm wouldn't encode the key — but that does **not** cancel the DOM event, so WebView2 ran its native paste on xterm's hidden `<textarea>` as well. Two writes to the PTY. The duplication wasn't the dangerous part: xterm's copy is wrapped in *bracketed paste* and ours went **raw**, so the newlines of a multi-line paste arrived as real Enters and the agent sent the message half-written. Windows only — on macOS the native menu takes `Cmd+V` before the webview sees it.

- [x] **A bare domain in the browser tile loaded a blank page.** `normalize()` completed it to `http://`, and on macOS WKWebView inherits **App Transport Security**, which blocks cleartext loads — and blocks them *before* the site's `301` to https can run, so it doesn't even heal itself via the redirect. White screen, no error. It now leaves on `https` (loopback stays `http` — that's the dev server, and ATS exempts localhost). The frontend had **zero tests** until this one; it has vitest now, wired into CI.

- [x] **Deleting a session left its worktrees behind — on macOS.** The worktree root is `hash(folder)`, and `link_workspace` stores the **normalized** folder while the test built its worktrees from the **raw** path. Those two agree in an ordinary home directory and diverge in a CI runner's temp dir (macOS: `/var/…` vs its canonical `/private/var/…`), so the cleanup matched nothing and silently skipped every worktree it was supposed to remove. It passed on both development machines and failed on **both** CI runners, which is the only reason anyone saw it: these 19 commits had never been through CI. Same class as the Windows `\\?\` prefix — normalize once, at the edge, and never compare a raw path against a derived one.

- [x] **Window dragging (macOS).** The title bar had no hitbox: the app dragged with `-webkit-app-region: drag`, which despite the `-webkit-` prefix is a **Chromium** feature — Windows runs WebView2 (Chromium) and honours it; macOS runs WKWebView and **ignores it entirely**. Now it calls Tauri's `startDragging()`. Verified on a Mac: drag, double-click to maximize, and drag from the home screen.

- [x] **Resize (macOS).** Verified on a Mac. It was never a separate bug — with `titleBarStyle: Overlay` the native decorations stay active and resize worked on its own; it only *looked* broken because the drag was.

- [x] **The `.dmg`.** Builds, installs, and runs. Universal (Intel + Apple Silicon) from the *Build installers* workflow, and now attached to the GitHub Release on a tag.

## Performance and UI

- [x] **A WebGL context per terminal, even when hidden.** Every `TerminalTile` attached `WebglAddon` on mount — including the tiles of *inactive* workspaces, which stay mounted (their view is hidden with `display:none`). 3 open workspaces × 9 tiles = up to **27 contexts**; Chromium caps around 16 and force-loses the oldest, so terminals **silently lost the GPU** — the exact thing WebGL was added for. An `IntersectionObserver` now attaches the addon on show and disposes it on hide: a hidden terminal holds no context.

- [x] **Icon buttons were off-centre.** The browser gives every `<button>` a default `padding: 1px 6px`, and it was never reset. With `box-sizing: border-box` and a fixed square, that padding ate the content box: the 26px `☰` was left with 12px of room for a 16px glyph and pushed it **4px to the right**; the 16px tab-close button had **4px**. One `button { padding: 0 }` reset fixes all of them — the buttons that do want padding declare it in their own class and win on specificity.

## Sessions

- [x] **A workspace had exactly one set of agents, and their context grew forever.** A real one hit **400k+ tokens across five terminals**, and you couldn't start something new without either dragging that history along or throwing it away. Now a folder holds **N sessions**: `session_key(folder, session)` clefs the state file (with `session == ""` collapsing exactly onto the old `hash_key(folder)`, so no existing state moves), the index carries one `WorkspaceMeta` per session, and the UI groups them by folder with the default one labelled *principal*. Profiles stayed at folder level — they're templates, not history.

- [x] **A degraded resume looked like a working one.** When `--resume` couldn't find the transcript, the agent came back with no memory and said nothing about it. `LaunchSpec.resumed` now reports the degradation, `WORKTREE_GONE` reports the other case (the branch was already merged), and both surface as a toast instead of a silent amnesia. Claude's project-dir escaping was fixed at the same time (it escapes *every* non-alphanumeric character, not just separators), with a rescue path for a transcript orphaned inside a worktree.
