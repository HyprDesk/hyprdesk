# CODEMAP — HyprDesk

> Mapa técnico del repo, escrito para que un agente (o un humano nuevo) llegue a productivo sin releer todo.
> **No reemplaza a `AGENTS.md`** (las reglas de cómo trabajar acá) ni a `docs/ARCHITECTURE.md` (el porqué del backend). Esto es el *dónde está cada cosa*.
> Estado del mapa: commit `b80e092` · 2026-07-24 · versión `0.1.0` (beta, sin firmar).

---

## 0. Qué es esto en una frase

**Una app de escritorio (Tauri v2) donde un agente de IA — el *router* — lidera un equipo de otros agentes — los *workers* — cada uno en una terminal real, aislado en su propio git worktree, todos hablando por un túnel MCP bidireccional local (A2A en tu máquina).**

La tesis explícita del proyecto: **no hay motor de orquestación**. El router es un `claude`/`codex`/`opencode` normal en un PTY real. Lo que lo hace router es (a) un system prompt (`router-role.md`) y (b) un servidor MCP que le da tools (`spawn_worker`, `review_worker`, `merge_worker`, `ask_user`…). "Orquestar" = el modelo decide llamar una tool. Nosotros ponemos la plomería; el modelo pone el juicio. Por eso no hay scheduler, ni DAG, ni máquina de estados que mantener.

Corolario de diseño que aparece en todo el repo: **la inteligencia vive en el prompt, no en el código**. Los tres archivos más importantes del producto no son código: `router-role.md`, `worker-role.md` y los playbooks.

---

## 1. Zonas del repo

| Zona | Qué es | Estado | Tamaño |
|---|---|---|---|
| `desktop/` | **La app.** Tauri v2 + React + Rust. Todo lo que importa está acá. | Activo | ~10.500 LOC |
| `desktop/src-tauri/src/` | Backend Rust: PTYs, túnel HTTP, motores, worktrees, workspaces | Activo | 4.709 líneas / 12 archivos |
| `desktop/src/` | Frontend React 19 + TS + Zustand + xterm.js + CodeMirror | Activo | 4.580 ts/tsx + 1.219 css |
| `desktop/agent/` | **El cerebro**: servidor MCP (`.mjs`) + roles + playbooks + skills | Activo | 480 LOC + 519 líneas de prompt |
| `web/` | Landing WebGL scroll-driven — **construida por los propios agentes en 75 min** | Shipped, desplegada en GH Pages | 1.420 LOC js + scripts py/mjs |
| `cli/` | Prototipo ancestro: orquestador router→worker por CLI, sin GUI ni MCP | **Congelado** (1 commit, 2026-07-09). Referencia histórica. | 311 LOC |
| `docs/` | `ARCHITECTURE.md` (leer antes de tocar el backend) + capturas | Activo | — |
| `.github/workflows/` | `ci.yml`, `deploy-web.yml`, `release.yml` | Activo | — |

**El workspace de Node vive en `desktop/`, no en la raíz.** `pnpm install` en la raíz falla con `ERR_PNPM_NO_PKG_MANIFEST`. `web/` usa npm (lockfile propio), `desktop/` usa pnpm.

---

## 2. El flujo, de punta a punta

```
Usuario habla con el router (un PTY con claude/codex/opencode)
   ↓ el router llama spawn_worker (tool MCP)
hyprdesk-mcp.mjs  →  POST /spawn_worker  →  control.rs (tiny_http en 127.0.0.1:efímero)
   ↓ crea worktree git + rama hyprdesk/<8 chars>
   ↓ emite evento Tauri "spawn-agent" al frontend
sessionStore agrega un Term → TileGrid monta un TerminalTile → invoke("pty_spawn")
   ↓ lib.rs abre un PTY real, arranca el engine con su rol inyectado
   ↓ espera POST /mcp_ready del worker (NO un sleep) y recién ahí inyecta la tarea
Worker trabaja → llama report_to_router → POST /message
   ↓ control.rs "inyecta" el texto TECLEÁNDOLO en el PTY del router (no hay canal lateral)
Router lee el reporte → review_worker (diff) → merge_worker (merge --no-ff)
```

**Tres cosas contraintuitivas de este flujo, que parecen bugs y no lo son:**

1. **Entregar un mensaje = teclearlo.** `inject()` escribe el texto y **el Enter va como write separado, ~350 ms después**. Pegado al texto, claude lo lee como *paste* y nunca lo manda. Todo `inject` corre bajo un `Mutex` global (`INJECT`) — sin eso, dos workers reportando a la vez fusionaban sus mensajes en uno solo y el segundo reporte desaparecía.
2. **El hub es por-workspace, no un singleton.** `routers: HashMap<router_id, RouterInfo{cwd, ws_key}>`. Un `to: "router"` se resuelve por el `router_id` del worker que envía.
3. **Si el PTY destino no existe, `inject()` devuelve `false` y se reporta el fallo** — nunca se finge un ack.

---

## 3. Backend Rust — `desktop/src-tauri/src/` (12 archivos, 4.709 líneas, ~1.400 de tests)

| Archivo | LOC | Responsabilidad |
|---|---|---|
| `lib.rs` | 1273 | **PtyManager**: PTYs reales, hilos reader/flusher/waiter, `Reaper` (killpg en Unix / Job Object en Windows), lanzamiento de router y workers, registro de los 37 comandos, menú nativo |
| `control.rs` | 1030 | **El túnel**: servidor `tiny_http`, roster de workers/routers/perfiles, `inject`, auth por token |
| `engines.rs` | 780 | Adaptadores claude / codex / opencode: argv, env, config MCP, rol+persona+skills+memoria, resume y captura de session-id |
| `workspace.rs` | 777 | Índice de workspaces, estado persistido por (carpeta, sesión), migraciones, recuperación |
| `worktree.rs` | 273 | Worktrees por worker, review, merge, GC de huérfanos |
| `settings.rs` | 264 | `settings.json` global, cuota GLM/z.ai, catálogo de modelos, meta-agente (`run_assistant`) |
| `agent_usage.rs` | 229 | % de cuota usada de Codex y Claude leyendo el token OAuth del propio CLI, con caché + backoff de 5 min |
| `paths.rs` | 120 | `hash_key`, `session_key`, `strip_verbatim`, `write_atomic` |
| `fsops.rs` | 56 | `read_file` / `write_file` / `list_dir` para el editor |
| `browser.rs` | 306 | Webview nativa hija (feature `unstable` de Tauri) para el tile de navegador, y el puente por el que un agente lo mira (`eval_with_callback` + captura nativa) |
| `memory.rs` | 32 | Memoria del router, por **carpeta** (compartida entre sesiones), en `~/HyprDesk/.memory/<hash>.md` |
| `main.rs` | 6 | Entry point |

### 37 comandos Tauri

**PTYs y sistema** — `pty_spawn` · `pty_write` · `pty_resize` · `pty_kill` · `system_stats` · `paste_clipboard` · `copy_clipboard` · `new_window`

**Agentes** — `router_launch` · `worker_launch` · `spawn_profile_worker` · `register_profiles` · `answer_user` · `unregister_worker` · `merge_worker` · `list_skills`

**Workspaces** — `list_workspaces` · `create_workspace` · `link_workspace` · `load_workspace` · `save_workspace` · `create_session` · `load_profiles` · `save_profiles` · `touch_workspace` · `rename_workspace` · `delete_workspace`

**Settings** — `load_settings` · `save_settings` · `glm_usage` · `list_models` · `run_assistant`

**Archivos** — `read_file` · `write_file` · `list_dir` — **Browser** — `browser_open` · `browser_bounds` · `browser_close` — **Cuotas** — `codex_usage` · `claude_usage`

### 16 rutas HTTP del control server

Todas **POST**, todas exigen el header `x-hyprdesk-token`. Cualquier otro método → 404. Token inválido → 403 *antes* de mirar la URL.

`/mcp_ready` · `/list_workers` · `/merge_worker` · `/review_worker` · `/review_file` · `/list_skills` · `/list_playbooks` · `/load_playbook` · `/spawn_worker` · `/list_profiles` · `/ask_user` · `/save_memory` · `/message` · `/open_url` · `/read_page` · `/screenshot`

**Auth:** un `uuid v4` por proceso de la app (`OnceLock`), viaja a cada agente como env `HYPRDESK_TOKEN`, se publica en `~/HyprDesk/tunnel.json` para terminales abiertas a mano. Doble cerradura: el token **y** el header custom fuerza un preflight CORS que el server nunca contesta — un navegador no puede llegar. (Antes de esto, cualquier página abierta en el propio tile navegador podía disparar `POST /spawn_worker` y arrancar un agente con permisos bypasseados.)

### 10 eventos Tauri → frontend

`pty-output` (base64) · `pty-exit` · `spawn-agent` · `agent-session` · `agent-browser` · `tile-activity` · `tunnel-error` · `merge-result` · `ask-user` · `menu`

### Structs que hay que conocer

- **`LaunchSpec`** — `argv`, `env`, `inject_task?`, `capture: bool`, `session_id?`, `resumed: bool`. Lo que `engines.rs` devuelve para arrancar cualquier agente. `resumed == false` ⟺ se pidió resume y degradó a sesión fresca (el frontend lo avisa por toast).
- **`AgentIdentity`** — `name? model? effort? persona? task? skills[] profileId? color?`, todo con `serde(default)` para que un agente viejo deserialice. Viaja aplanada en el evento `spawn-agent`.
- **`WorkerInfo`** — `id, engine, name, router_id, cwd (worktree), ws_root, branch?, dead`.
- **`RouterInfo`** — `cwd` + **`ws_key = session_key(folder, session)`**. La identidad del workspace es la ws_key, no el cwd.
- **`WorkspaceMeta`** — `id, name, folder, lastOpened, managed (true = carpeta nuestra bajo ~/HyprDesk, borrable; false = enlazada, intocable), session ("" = default)`.
- **`SavedState`** no es un struct Rust: el frontend manda JSON, el backend le inserta `folder` y `session` y lo escribe atómicamente. Por eso el índice es reconstruible desde los states.

### Diferencias por motor (`engines.rs`)

| | claude | codex | opencode |
|---|---|---|---|
| session id | la generamos (`--session-id`) | la genera él → **la scrapeamos** de `~/.codex/sessions` | ídem, de su storage |
| rol | `--append-system-prompt-file` | perfil `-p` en `$CODEX_HOME` | `instructions` en su config file |
| tarea inicial | argv posicional | argv posicional | **se teclea en la TUI** tras el boot |
| modo auto | `--dangerously-skip-permissions` | `--dangerously-bypass-approvals-and-sandbox` | permisos `allow` |

---

## 4. Frontend — `desktop/src/` (React 19, Zustand 5, Vite 7)

### Árbol

```
main.tsx  (initTheme() ANTES del render; SIN StrictMode — el doble montaje spawnearía 2 PTYs)
└─ App.tsx  (4 hooks globales + import de appCommands por side-effect)
   ├─ stage "workspaces" → WorkspaceManager  (+ SettingsView, + Welcome)
   └─ stage "ide"        → Shell
      ├─ TitleBar (BrandMark · TitleMenu[win/linux] · UsageChip×3 · WindowControls)
      ├─ WorkspaceTabs        ← tabs de SESIONES abiertas + botón "+"
      ├─ WorktreeNotice
      ├─ ActivityBar  |  SidePanel → WorkspacesPanel | FilesPanel | WebPanel | Sidebar(agentes)
      ├─ .main → TODAS las sesiones renderizadas a la vez (display:none las inactivas = keep-alive)
      │    ├─ RouterSelector   (si needsRouter)
      │    └─ TileGrid → slots → TerminalTile | FileTile | BrowserTile
      ├─ StatusBar
      └─ Modals (CommandPalette · SettingsView · CreateAgentModal · AskUserModal · TeamModal · AgentDetail · Welcome · toast)
```

### Stores

| Store | LOC | Qué guarda |
|---|---|---|
| `store/sessionStore.ts` | 389 | **Dominio.** `stage`, `sessions: WsSession[]`, `currentId`, `closing[]`, `previewsByWs` (por *folder*). Acciones: `openWorkspace`, `closeWorkspace`, `startRouter`, `addTerminal`, `openFile`, `openBrowser`, `closeTerminal`, `restartTile`, `saveProfile`, `launchProfile`, `launchTeam`, `mergeWorker`, `buildRestoredSession` |
| `store/uiStore.ts` | 86 | **Chrome.** paneles, modales, `toast`, `askUser`, `agentDetail`, `activity[]`, `statusByTile`. Persiste en localStorage (`hd-sidebar`, `hd-panel`, `hd-wt-notice`, `hd-onboarded`) |
| `store/workspaces.ts` | 114 | No es zustand: tipo `WorkspaceMeta`, helpers puros (`groupByFolder`, `sessionLabel`, `ago`), hook `useWorkspaces()`. Sincroniza entre componentes con el evento DOM `hyprdesk:workspaces-changed` |
| `store/sessionModel.ts` | 65 | Helpers puros: `MAX_TILES = 9`, `tileFromLaunch`, `identityOf`, `savedStateOf`, `computeLayout(n)` |

**Persistencia:** autosave con debounce de 500 ms (`useAppEffects`) → `save_workspace`. Perfiles **por carpeta** (`save_profiles`), no por sesión — son plantillas, no historia. `openWorkspace` hace `await touch_workspace` **antes** de `load_workspace` (en paralelo era una carrera que dejaba el índice vacío).

### Tipos clave (`types.ts`)

`Term` (un tile: id, title, role, engine, sessionId, argv, cwd, env, kind, filePath, url, identidad, branch, **`gen`**) · `Profile` · `WsSession` · `AgentLaunch` · `SavedTile` / `SavedState` · `Rect` · `TileStatus` · `Panel`.

> `gen` es el truco de revivir: la key del slot es `${t.id}:${t.gen ?? 0}`, así que `gen++` fuerza remount = PTY nuevo.

### Comandos y atajos (`commands/`)

`registry.ts` (Map global, todo por id, nunca handlers directos) → `appCommands.ts` (16 comandos en 4 categorías) → `keybindings.ts` (defaults + overrides en `localStorage["hd-keybinds"]`, `comboLabel` con glifos en mac) → `useKeyboard.ts` (captura, resuelve en cada tecla). `menuActions.ts` es el dispatch compartido por el menú nativo de macOS y el `TitleMenu` de Windows.

Atajos: `⌘T` nueva terminal · `⌘W` cerrar tile · `⌘K` paleta · `⌘F` buscar en el tile · `⌘B` sidebar · `⌘←/→` foco · `⌘,` settings.

### Theming y settings

`theme/theme.ts` (zustand + localStorage; **`applyToDom` se llama ANTES de `set()`** porque xterm/CodeMirror leen los tokens con `getComputedStyle`) · `theme/tokens.ts` (paletas ANSI "Steel Noir" dark/light) · `settings/schema.ts` (la `SettingsView` se **auto-genera** desde este archivo: `Field{key,label,category,type,scope,visibleWhen}`; scope `theme` = store local, scope `backend` = `settings.json`).

### Hooks

`useBackendEvents` (7 eventos → stores) · `useAppEffects` (7 efectos de pegamento) · `useKeyboard` · `useNativeMenu` · `useSystemStats` (pollers que **solo corren con la ventana visible**: stats 2 s, cuotas 180 s).

### Tests del frontend

Dos: `BrowserTile.test.ts` — `normalize()` de URLs (un dominio pelado cargaba página en blanco en macOS: ATS de WKWebView bloquea cleartext *antes* del 301) · `store/sessionStore.test.ts` — el tile de navegador de un agente (id determinístico, tile reusado, y que re-navegar NO toque `gen`). **Sin jsdom**: los stores no tocan el DOM y `src/test-setup.ts` solo pone el `localStorage` que `uiStore` lee al importarse.

---

## 5. El cerebro — `desktop/agent/`

`hyprdesk-mcp.mjs` (561 LOC, `@modelcontextprotocol/sdk` + zod, transporte stdio). **Ninguna tool hace trabajo real**: todas son un POST al control server.

El rol es **estático por proceso**, de `HYPRDESK_ROLE` (default `router`). Es un `if (ROLE === "router")` al registrar: **un worker nunca ve las tools de router**, ni siquiera para intentar llamarlas.

### 12 tools del ROUTER

| Tool | Params | Nota |
|---|---|---|
| `spawn_worker` | `task`, `profile?`, `engine?`, `name?`, `skills?`, `persona?`, `model?`, `effort?` | No bloquea. `profile` gana sobre engine/model/effort/persona. Si `skills` viene vacío, la respuesta trae un nudge determinístico |
| `list_profiles` | — | Perfiles que el usuario definió para el workspace |
| `list_skills` | — | Skills de **dominio** (ponytail no aparece: va siempre) |
| `list_playbooks` | — | Playbooks de **orquestación** |
| `load_playbook` | `name` | Si no existe: `{ok:false}` + lista de válidos. **Nunca texto vacío** — la ausencia silenciosa se lee como aprobación |
| `ask_user` | `question` | **Bloqueante**, timeout 330 s (el resto: 30 s). Centinela: `(el usuario no respondió)` |
| `send_to_worker` | `worker_id`, `message` | Follow-up conservando el contexto del worker |
| `review_worker` | `worker_id` | `--stat` + diff inline si ≤6 KB |
| `review_file` | `worker_id`, `file` | Diff de un archivo, recortado a 40 KB |
| `merge_worker` | `worker_id` | 3 salidas: ok / conflicto (lista archivos y aborta) / error |
| `list_workers` | — | Marca los `dead` |
| `save_memory` | `content` | **Sobrescribe** el doc entero. Se re-inyecta al reabrir |

### 2 tools del WORKER

`report_to_router(message)` · `ask_router(question)` (prefija `[pregunta] `; la respuesta llega asincrónica, no como return).

### 3 tools de LOS DOS (navegador)

`open_url(url)` · `read_page(selector?)` · `screenshot()` — sobre el tile de navegador del agente (id determinístico `agent-<id>`). **El agente no le habla a la página: el backend le habla a la WEBVIEW** con `eval_with_callback` y la respuesta vuelve por el canal de Tauri. Un `eval` que pudiera postear al control server sería exactamente el agujero que se cerró (§POSTMORTEMS). `read_page` recorta a 6 KB como `review_worker`; para el resto, un selector CSS más chico. `screenshot` deja un PNG en `~/HyprDesk/shots/` y devuelve la **ruta** (los agentes leen rutas de imágenes) — Tauri v2 no expone captura, así que abajo hay `CapturePreview` en Windows y `takeSnapshot` en macOS.

### Las tres capas de texto

| | Qué | Quién | Cuándo |
|---|---|---|---|
| **Rol** (`*-role.md`) | quién sos, tus tools, cómo trabajás | router / worker | **siempre** (system prompt) |
| **Playbook** (`playbooks/`) | cómo **orquestás** este *tipo* de proyecto | **solo router** | on demand (`load_playbook`) |
| **Skill** (`skills/`) | conocimiento de **dominio** | worker | on demand (`spawn_worker({skills})`) |

> **El worker no puede cargar un playbook, y no es estilístico**: un playbook contiene el reparto de archivos *entre* workers. Un worker que lo lee sabe qué archivos son de los otros — que es exactamente lo que hace que un worker "servicial" toque archivo ajeno y reviente el merge. El gate es `ROLE === "router"` en el MCP: ni siquiera ve la tool.

**`router-role.md` (221 líneas)** — el archivo más importante del producto. Núcleo: graduá la ceremonia al tamaño del trabajo; delegá solo con ≥2 tracks independientes; **nunca delegues el pensamiento ni la arquitectura**; ⛔ prohibición explícita de los subagentes nativos del motor (`Task` de claude, `spawn_agent` de codex, `task` de opencode) con sus 4 razones; ruteo por capacidad (imágenes raster → codex); 4 reglas de paralelismo (**congelá el contrato antes de abrir el abanico**, **un dueño por archivo**, el camino crítico arranca primero contra placeholders, sos dueño del TODO); manejo de worker muerto y de entrega fallida.

**`worker-role.md` (57)** — sos dueño de *tus* archivos; `ask_router` antes de escribir si hay ambigüedad; verificá mirando la pantalla, no el typecheck; el reporte tiene 3 partes obligatorias (qué hiciste / **qué decidiste por tu cuenta** / qué quedó abierto); quedás vivo tras reportar; no delegues.

**`playbooks/landing-3d.md` (78)** — el único playbook, transcrito de la corrida real que construyó `web/`. Contiene el corte en 4 workers, el camino crítico, la compuerta de "listo" y 6 trampas ya pagadas. *Un playbook que no salió de una corrida real es una opinión.*

**Skills**: `ponytail.md` (siempre activa, MIT de terceros — escalera de 7 peldaños del "senior perezoso") · `frontend.md` (los 4 estados siempre; sección anti-"AI slop") · `backend.md` (validar en cada límite de confianza, autorizar además de autenticar) · `testing.md` (un test que nunca puede fallar es ruido).

---

## 6. `web/` — la landing que construyeron los agentes

Vanilla ES modules + Vite 5. Tres deps por contrato: `three`, `gsap` (+ScrollTrigger), `lenis`. Sin framework, a propósito.

```
Lenis → gsap.ticker (UN SOLO RAF)
   ├─ ScrollTrigger → pins y reveals de texto   (NUNCA toca la escena 3D)
   └─ render loop  → poseFromScroll(y) → S → three.js
```

`src/scene.js` (772) es **el motor** y no sabe qué es el scroll; `src/main.js` (648) es **el director** y tiene la tabla POSE de 7 actos (`hero · engines · orbit · tunnel · worktrees · specs · outro`). `scripts/build_model.py` genera el `.glb` con Blender headless (**44 KB, Draco, reproducible**); `verify_glb.py` lee el contrato **de vuelta desde los bytes**; `shots.mjs` captura un frame por acto con WebGL real; **`verify.mjs` (230) es la compuerta**: 27 checks en GPU real, mediana ≥58 fps, y prueba que el túnel es una *simulación* y no un loop (el pico hace **undershoot** bajo el reposo = resorte subamortiguado genuino).

`CONTRACT.md` (240) es el contrato congelado que el router escribió **antes** de abrir el abanico. Reglas duras: `S` se **deriva** del scroll, nunca se tweenea; `poseFromScroll()` es el único escritor, una vez por frame; mallas identificadas **por nombre de material**, nunca `traverse`; cada acto lleva **todas** las props (una clave faltante lerpea a `undefined` → `NaN` → frame muerto).

Deploy: GH Pages en cada push a `web/**`, con **`BASE=/hyprdesk/`** (sin eso el GLB da 404 solo en producción — Vite reescribe rutas en HTML/CSS pero no strings dentro de JS; `scene.js` usa `import.meta.env.BASE_URL`).

---

## 7. `cli/` — el ancestro (congelado)

`harness.mjs` (177) + 4 adapters. Loop router↔worker **por prompting**, no por MCP: el router responde solo JSON `{reasoning, status, instruction, final}`, con retry correctivo y fallback. Los adapters normalizan `claude -p --output-format json`, `codex exec --json` y `opencode run --format json` a una interfaz única.

`desktop/` conserva la abstracción de motores y el patrón router→worker, y reemplazó **todo** el mecanismo: prompting → tools MCP reales; proceso que devuelve stdout → PTY vivo y visible; un worker secuencial → N workers en paralelo con worktrees, review y merge. Los "próximos pasos" del `cli/README.md` son literalmente lo que `desktop/` implementó.

---

## 8. CI/CD

- **`ci.yml`** — push a main + PRs. Job `frontend` (ubuntu, pnpm): `tsc --noEmit` → `vitest` → `vite build`. Va primero porque es barato. Job `backend` (matriz **windows + macos**, `fail-fast: false`): buildea el frontend antes de cargo (`generate_context!` valida `frontendDist` en compile time) → `cargo clippy --all-targets -- -D warnings` (cero warnings) → `cargo test --lib` → `cargo check`. Los tests corren en las dos plataformas porque el bug más caro (el prefijo verbatim `\\?\`) nunca lo habría visto un test solo-Linux.
- **`deploy-web.yml`** — push a `web/**` → GH Pages con `BASE=/hyprdesk/`. **No corre `verify.mjs`**: la compuerta de comportamiento es local.
- **`release.yml`** — solo manual o tag `v*`. Matriz macOS universal + Windows. Job `release` **aparte**, condicionado a tag, publica **una sola vez** en modo draft (un draft no se puede buscar por tag, así que si cada build publicara por su cuenta crearía su propio draft con un binario adentro).

---

## 9. Estado en disco

```
~/HyprDesk/
  workspaces.json          el índice (una CACHÉ reconstruible, escrita atómicamente)
  state/<session_key>.json estado por (carpeta, sesión): tiles, session ids
  state/<hash>.profiles.json  perfiles POR CARPETA (plantillas, no historia)
  settings.json            configuración global
  tunnel.json              {port, token} — fallback para terminales abiertas a mano
  .memory/<hash>.md        memoria del router, por carpeta
  .worktrees/<hash>/<id>/  un worktree por worker
  logs/mcp-<agent>.log     instrumentación del MCP
  <nombre>/                workspaces que creamos (los enlazados se quedan donde están)
```

---

## 10. Invariantes que no se negocian

1. **`state_path()` es función pura de (carpeta, sesión).** Nunca consulta el índice en runtime. *(Cuando lo hacía, una lectura fallida abría el workspace vacío — router y agentes desaparecidos.)*
2. **El índice es caché, no fuente de verdad.** Cada state lleva su `folder` adentro → `recover_index()`. Escritura atómica (temp + rename), una lectura fallida **nunca** se persiste, todo read-modify-write pasa por mutex. *(`fs::write` trunca: un lector concurrente vio el archivo vacío, lo parseó como `[]` y escribió ese `[]` de vuelta. El índice se destruyó con todas las carpetas intactas.)*
3. **Normalizá una sola vez, en el borde** (`paths::strip_verbatim`). Nunca dejes entrar un path verbatim de Windows (`\\?\`) a una clave de string. *(Rompió `--resume` en silencio: claude escribía su transcript en `E--proj` y nosotros buscábamos en `--?-E--proj`.)*
4. **`pty-exit` sale de un hilo `child.wait()`, no del EOF del reader.** En Windows/ConPTY el read no devuelve EOF cuando el hijo muere.
5. **La salida del PTY es base64.** Bytes crudos, no strings — un corte a mitad de UTF-8 corrompe el stream.
6. **Los agentes reciben un env saneado** (`env_clear` + whitelist). Un env heredado de un `claude` padre hace que claude no persista su transcript → `--resume` roto, en silencio.
7. **`preventDefault()` en xterm.** Devolver `false` del key handler **no** cancela la acción default del navegador. *(Shift+Enter metía un newline fantasma; Ctrl+V pegaba dos veces, una sin bracketed paste, y mandaba el mensaje a medio escribir.)*
8. **Nunca `unwrap()` sobre I/O.** Un archivo que falta es un martes normal.
9. **`build.rs` declara `rerun-if-changed=resources`.** Sin eso, cambiar un rol no re-corre el build script, la copia en `target/` queda vieja y **la app inyecta un rol de hace días, sin error**. (Se shippeó ese bug dos días.)
10. **`resources` en `tauri.conf.json` es un *directorio*, no un glob.** `resources/*` no recursa, y `res_file` cae al `resources/` del crate cuando falta en el bundle → **funciona en dev y se rompe solo en el instalador**.

---

## 11. Convenciones (de `AGENTS.md`)

- **Directiva primaria: código mínimo funcional, cero bloat.** Nada de abstracciones con un solo llamador, dependencias para lo que resuelven 20 líneas de stdlib, config que nadie pidió, código defensivo para casos imposibles, ni comentarios que repiten el código.
- **El código muerto es un bug.** Si existe un control de UI, algo tiene que leerlo. Ya se borraron ~1000 líneas de exactamente eso.
- **Comentarios en español. Docs públicos (README, CONTRIBUTING, issues) en inglés.** Los comentarios explican el **porqué**; los que registran una trampa valen oro.
- **`cargo fmt` NO se corre** — el estilo compacto de Rust es deliberado, imitá el código de alrededor.
- **Commits a `main`**, prefijos convencionales, el mensaje explica el **porqué** y el modo de falla. **Sin trailers `Co-Authored-By` ni footers de atribución a IA.**
- **Tipar no prueba casi nada acá.** Un cambio no está hecho hasta que corriste la app y viste pasar lo que cambiaste. Si tocaste terminales/sesiones/agentes, decí con qué motores probaste.

```bash
cd desktop
pnpm exec tsc --noEmit
pnpm test
pnpm build
cd src-tauri && cargo clippy --all-targets -- -D warnings
cd .. && pnpm tauri dev     # y USALA
```

---

## 12. Dónde está la frontera hoy

**Recién terminado (los 10 commits locales sin pushear, todos del 2026-07-16):** N sesiones por carpeta (tabs de sesión, perfiles migrados a nivel carpeta, `create_session`), multi-sesión sobre la misma carpeta re-clavando solo el state, degradación de resume **visible** (`resumed: false` y `WORKTREE_GONE` avisan por toast en vez de fallar mudos), escapado real del project-dir de claude + rescate de transcripts huérfanos, caché del chip de uso, y limpieza de 5,5 MB de assets muertos.

**Lo próximo, en orden de dolor:**

1. **Verificar en Windows.** Todo lo de *Done* se verificó en macOS. La barra de título frameless (menú custom + controles de ventana) **solo se ejercita en Windows** y nadie la manejó desde el último round.
2. **Nietos que escapan, en Unix.** El `Reaper` mata el process group, pero un nieto que llama `setsid()` sale del grupo y sobrevive. Chromium lanza detached → cuatro `chrome-headless-shell` de un Playwright de worker pidiendo frames WebGL a 60fps durante horas (80% de un Ryzen 9). Hay que caminar el árbol por PPID. **Windows ya está resuelto** (Job Object con `KILL_ON_JOB_CLOSE`).
3. **El MCP se muere a mitad de sesión y no sabemos por qué.** Visto en claude y codex con el agente vivo. La instrumentación ya existe: `~/HyprDesk/logs/mcp-<agent>.log`. **La próxima vez que pase, leer ese log.**
4. **El `screenshot` nunca corrió en una Mac.** El loop ya está cerrado (`open_url` / `read_page` / `screenshot`), y las dos primeras son agnósticas: van por `eval_with_callback`. La captura no — Tauri v2 y wry **no exponen** captura de webview, así que baja a la API nativa. Windows (`CapturePreview`) se probó en una máquina real; macOS (`takeSnapshot` → `NSBitmapImageRep`) se escribió **a ciegas** y ni siquiera se puede cross-compilar desde Windows (`objc2-exception-helper` pide un compilador de C y el SDK).
5. **Un segundo playbook, de una corrida real.** Candidatos: build de API/backend, una migración, una auditoría.
6. Techo de argv en Windows (`CreateProcess` corta a ~32.767 chars; un worker está hoy en ~8 KB, pero rol gordo + varias skills + persona camina a 12-15 KB → falla **solo en Windows, solo con ciertos perfiles**). Un skill inexistente se ignora en silencio. Búsqueda y scrollback en la terminal. Linux. Firma de instaladores.

> **`TODO.md` está desactualizado en un punto:** todavía lista "Sessions per workspace" como pendiente, pero los commits `c88f7ac` / `5804a9d` / `8ab4616` lo implementaron. Conviene moverlo a *Done* con la nota de qué bug pagó cada parte (ese es el estilo del archivo: cada línea de *Done* nombra un bug que se pagó, no es un changelog).

---

## 13. Atajos de navegación para un agente

| Si tocás… | Leé primero |
|---|---|
| cualquier cosa del backend | `docs/ARCHITECTURE.md` |
| PTYs, spawn, muerte de procesos | `lib.rs` (`Reaper`, `coalesce`, `pty_spawn`) |
| el túnel, mensajes entre agentes | `control.rs` (`inject`, `INJECT` mutex) + `hyprdesk-mcp.mjs` |
| soporte de un motor nuevo | `engines.rs` (`build_claude`/`build_codex`/`build_opencode`) |
| persistencia, workspaces, sesiones | `workspace.rs` + `store/sessionStore.ts` (`buildRestoredSession`) |
| aislamiento y merge | `worktree.rs` |
| **cómo se comportan los agentes** | `agent/router-role.md` y `agent/worker-role.md` — **no el código** |
| la UI | `layout/Shell.tsx` → `layout/TileGrid.tsx` → el tile que corresponda |
| settings | `settings/schema.ts` (la vista se auto-genera) |
| atajos | `commands/appCommands.ts` + `commands/keybindings.ts` |
