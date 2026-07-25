# TODO

What's left, in rough priority order. Only things that are **actually missing** — the bugs already paid for live in [`docs/POSTMORTEMS.md`](docs/POSTMORTEMS.md), and the shipped-feature view is the [Roadmap in the README](README.md#roadmap).

---

## Before the beta tag

- [ ] **Verify on Windows.** Everything verified so far was verified on macOS, on a real machine. The Windows half has **not been driven by a human** since the last round of changes. It builds in CI, which proves it compiles — not that it works. What needs eyes: the frameless title bar (custom menu + window controls — macOS uses the native ones, so that code path is exercised **only** on Windows), window drag/resize, and that SmartScreen's "Run anyway" actually gets the `.exe` open.

## Waiting on a human, on a Mac

- [ ] **Energy.** Still **not measured**. Memory is known: with 2 agents up, HyprDesk's own footprint is ~275 MB (WebView 189 + shell 31 + GPU 38 + Metal compiler 17) — normal for a WebView app, and the `claude` processes next to it are the agents themselves, not us. *Energy Impact* is a different number and nobody has read it. Activity Monitor → **Energy** tab, 2 agents **idle** (not producing output). Single digits is fine; 20-30+ **while nothing is happening** means something is still waking the CPU. The known offender is fixed (the PTY flusher woke 40×/second per agent doing nothing — `coalesce()` in `lib.rs`, guarded by the `en_reposo_no_emite_nada` test).

---

## Next up

- [ ] **Closing an agent still doesn't kill the descendants that *escape* — on Unix.** The `Reaper` kills the PTY child's **process group**, and the three cases were *measured*, not assumed: a plain grandchild already dies on its own (the kernel SIGHUPs the session on the leader's death — which is why a test using `sleep` as the grandchild **passes even with the fix removed**, and is therefore worthless); a grandchild that **ignores SIGHUP** used to survive and now dies (the orphaned `node` MCP server); and a grandchild that calls **`setsid()`** survives *anyway* — it left the group, so `killpg` can't reach it. **That last one is the expensive case**: Chromium launches detached, so the four `chrome-headless-shell` processes a worker's Playwright left asking for WebGL frames at 60fps for hours (80% of a Ryzen 9, for a page nobody was looking at) are **still not killed**. Catching them means walking the process tree by PPID and killing by descent. Windows is done — Job Object with `KILL_ON_JOB_CLOSE`, `lib.rs:510`.

- [ ] **The agents can't see the browser tile.** The tile is a **real native webview** (`browser.rs` — an `<iframe>` only serves `localhost` and `file://`, because anything in production sends `X-Frame-Options`), but it exists **for the human only**: none of the MCP's 14 tools opens a URL, reads the DOM, or takes a screenshot. So a worker that just built a page **has no way to look at it** — which is precisely why they reach for Playwright on their own, and why we ended up with four leaked headless Chromes. **This is the upstream cause of the item above.** Closing the loop is cheap: Tauri webviews already do `eval()`, so `open_url` / `read_page` / `screenshot` on the control server would let an agent build, look, and correct.

- [ ] **The MCP server dies mid-session, and we don't know why.** The agent sees `Transport closed`; the `node` process is simply gone. Seen on **claude and codex** while the agent itself was still alive and working — a router in a real session announced *"the HyprDesk MCP disconnected, so I'll integrate with git directly"*. **Not** caused by a failing tool call (proven: the server survives a call against a dead control server and returns a clean error). The instrumentation exists and is wired: `~/HyprDesk/logs/mcp-<agent>.log` records the exit code and any uncaught exception (`hyprdesk-mcp.mjs:33-43`). **Next time it happens, read that log.** Nothing else to build until then.

- [ ] **Terminal search.** Scrollback is configurable now (`termScrollback`, default 1000, hot-applied). Search is not: `@xterm/addon-search` isn't installed and `TerminalTile` has no find UI. A long agent run is a haystack, and the interesting line is always the one that scrolled past.

- [ ] **A second playbook — from a real run, not invented.** `landing-3d` works because it was transcribed from a project we actually shipped. A playbook that didn't come out of a run is an opinion. Candidates: an API/backend build, a migration, an audit.

- [ ] **The OpenCode logo reads as a broken-image glyph** at 16px (`src/assets/engines/opencode.png` is a black tile with a hollow white rectangle). Redraw it as an inline SVG, like `BrandMark` — `EngineIcon.tsx` renders four `<img>`, so it'd be the first one that isn't a raster.

- [ ] **Linux.** It **compiles and the whole suite passes** — verified on Ubuntu 24.04 with the webkit2gtk-4.1 dev packages: `cargo clippy --all-targets -- -D warnings` clean and 39/39 tests green, `Reaper` included, riding on the `cfg(unix)` path. What does *not* exist is any Linux **decision**: zero `cfg(target_os = "linux")`, nothing about engine discovery, nothing about packaging, and no CI job. So the distance is smaller than "not started" suggested — but "it builds" is exactly the claim this project doesn't accept as done.

---

## Latent traps (not urgent, will bite eventually)

- [ ] **Windows argv ceiling.** The composed role travels on the **command line** — `claude --append-system-prompt` (`engines.rs:536`) and `codex -c developer_instructions=` (`engines.rs:623`). `CreateProcess` cuts at ~32.767 chars. A worker sits at ~8 KB today, comfortable — but a fat role + several default-on skills + a profile persona walks toward 12-15 KB, and it will fail **only on Windows, only with certain profiles**. OpenCode is already safe: it writes the role to a temp file (`engines.rs:227`). The fix is to get the role off argv for the other two — note that claude's `--system-prompt-file` **replaces** the default prompt rather than appending, so it is not a drop-in; check whether `--settings <path>` can carry it instead.

- [ ] **Every worker pays for every user MCP.** Dropping `--strict-mcp-config` was right — an agent inside HyprDesk shouldn't be able to do *less* than one outside (`engines.rs:529`). But one user MCP with 43 tools is 43 tool schemas in **each** agent's context, multiplied by every worker in the squad. If it starts to hurt, the fix is a Settings toggle ("agents inherit my MCP servers"), not going back to isolating them by default.

- [ ] **Merge is ungated.** `ControlState::merge` (`control.rs:188`) checks that the worker exists and has a branch, and nothing else — no permission, no confirmation. The old "can merge to git" control was removed because nothing read it (write-only UI). If it comes back, there is now exactly **one** implementation to gate, shared by the user's button and the router's `merge_worker`.

---

## Possibly, later

Not commitments — the shortlist of what would be worth building if the beta lands well. Each one has to earn its weight against *minimal functional code, no bloat*.

- [ ] **Per-worker resource isolation — the rest of it.** Ports are done (each worker gets its own `PORT`, reserved with its roster entry). The database isn't: two workers running migrations still share one local dev database, and that corrupts state in a way a port collision never does — the second worker doesn't fail loudly, it succeeds against a schema someone else moved. Same for anything else the `.env` points at. A per-worktree `.env.local` interpolated from an optional template in the repo root would cover it, torn down with the worktree; if the template isn't there, nothing happens and nobody has to configure anything.
- [ ] **Deterministic agent state via claude hooks.** Tile status is inferred from PTY output today. Claude exposes `Stop`, `Notification`, `SessionEnd`, `PreToolUse`, `PostToolUse` — injectable per agent through `--settings` (which takes a file path or inline JSON and overrides `settings.json` for that session). `Stop` would give a real "this agent finished its turn"; `PostToolUse` on `Edit|Write` would give a live file-ownership map, so two workers converging on the same file surface **before** the merge conflict instead of after. Claude-only, which is fine — that asymmetry is what `engines.rs` is for.
- [ ] **Hard-block the native subagents instead of asking.** `router-role.md` forbids `Task` / `spawn_agent` / `task` and ships the rule with its consequence, because a rule without one is a preference and preferences lose under pressure. A `PreToolUse` hook that returns a deny is not a preference. Same caveat: claude only.
- [ ] **Fork a router instead of starting from zero.** Sessions per folder solved "I need a clean context". They don't solve "I want *this* context up to here, then two different futures". `claude --fork-session` resumes and mints a new session id — the machinery to branch a conversation the way we already branch a repo.
- [ ] **Cost and context per tile.** The header shows plan quota (`codex_usage` / `claude_usage` / `glm_usage`) but nothing per agent. Which worker burned 200k tokens on a task worth 20k is the question that decides how you delegate next time.
- [ ] **Give a worker read access to what it must not write.** `--add-dir` lets a worker in a worktree read the main tree, or a sibling's, without being able to own it — the missing half of "one owner per file".
- [ ] **Scheduled / unattended runs.** The landing was built in 75 minutes unattended. Nothing in the app lets you start that from a timer, or from an issue.

---

## Known sharp edges

- `cargo fmt` is not enforced — the compact Rust style is deliberate, but formatting drifts by hand.
- The frontend bundle is ~790 KB after splitting CodeMirror out (it was 1.4 MB). xterm is the bulk of what's left, and it can't be split the same way — the terminal *is* the first screen. Note that the split is silent to break: a plain `import` from `@codemirror/*` anywhere outside `src/editor/codemirror.ts` folds the chunk back in without a single warning.
- **The installers are unsigned.** Gatekeeper (macOS) and SmartScreen (Windows) both warn on first launch; the README says how to get past it. Signing needs a paid Apple / Microsoft developer account.
- The frontend has exactly one test (`BrowserTile.test.ts`). The backend has ~1400 lines of tests. That ratio is a choice — the backend is where the data loss lives — but it means a UI regression ships silently.

---

## Landing page (`web/`) — shipped

Built by HyprDesk's own agent team in 75 minutes, unattended: one router + four workers on isolated worktrees. Deployed to GitHub Pages on every push; the brief they were given is [`web/PROMPT.md`](web/PROMPT.md).

Still open on it:

- [ ] The hero act is the weakest frame: the three engines float without a relationship to each other.
- [ ] Mobile: the rig is centred and the copy stacks, but it has **not been driven on a real phone**.
