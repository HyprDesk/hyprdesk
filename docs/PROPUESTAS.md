# HyprDesk — dónde está parado y qué construir después

Investigación del campo + propuestas concretas, ancladas en la arquitectura que ya tenés.
Julio 2026 · sobre el commit `7b0ebe9`.

---

## Parte 1 — El campo, sin anestesia

### La categoría está saturada

El índice [awesome-agent-orchestrators](https://github.com/andyrewlee/awesome-agent-orchestrators) lista **~59 "parallel agent runners"** más 21 "multi-agent swarms". Conductor, Crystal, vibe-kanban, Claude Squad, cmux, emdash, mux, aizen, constellagent, parallel-code, supacode… Hay una app nueva por semana.

**Casi todas hacen lo mismo:** un tablero o una lista de tareas, un worktree por tarea, un agente por worktree, y un diff viewer para que vos revises y mergees. El humano es el orquestador. La herramienta es un *administrador de sesiones con git worktrees*.

### Lo que el campo admite que le falta

Dos análisis independientes convergen en el mismo diagnóstico.

[Munder Difflin](https://munderdiffl.in/blog/claude-code-orchestration-tools-compared/), comparando Claude Squad, Conductor, Crystal y vibe-kanban:

> *"La mayoría de las herramientas rutea la coordinación a través del operador humano en vez de habilitar comunicación directa agente-a-agente. El aislamiento de conocimiento entre sesiones sigue siendo una limitación estructural."*

[Alex Lavaee](https://alexlavaee.me/blog/parallel-agent-sessions-infrastructure-gap/), sobre las tres capas del problema:

> *Capa 1, orquestación:* cada plataforma usa arquitecturas incompatibles. *"Ninguna es compatible con las otras. Ninguna cubre el problema completo."*
> *Capa 3, aislamiento de recursos:* **"mayormente sin resolver"**. Si el agente A levanta `npm run dev` en el puerto 3000 y el agente B hace lo mismo, uno de los dos falla. Los worktrees comparten la misma base de datos local. Todos los agentes apuntan a la misma infraestructura pese al aislamiento de archivos.

### Dónde estás parado vos

**Lo que ya tenés y casi nadie tiene:**

| | HyprDesk | El resto de la categoría |
|---|---|---|
| Quién orquesta | **Un agente** con juicio propio | Un tablero, un script, o vos |
| Comunicación entre agentes | **Túnel MCP bidireccional** | Vía el humano, o nada |
| Mezcla de motores | Claude/Codex/OpenCode **como router o worker** | Uno solo, o "elegí cuál corre esta tarea" |
| Reintegración | El router **revisa el diff y decide** | Botón de merge para vos |
| Memoria | Doc por workspace, re-inyectado | Contexto aislado por sesión |
| Conocimiento de orquestación | **Playbooks transcritos de corridas reales** | Ninguno |

Tu tesis — *no hay motor de orquestación, el router es un agente con tools* — es exactamente la brecha que la categoría admite tener abierta. Eso no es marketing: es la única razón por la que existir en una lista de 59.

**Lo que no tenés y es el otro agujero abierto:** aislamiento de recursos. Tus worktrees aíslan **archivos y nada más**. Dos workers levantando dev servers colisionan. Dos workers corriendo migraciones comparten una base. Y como vos ya sos el dueño de la creación del worktree, sos el lugar natural donde eso se resuelve — algo que un kanban que llama a `git worktree add` no puede decir.

### El riesgo real

No es que alguien copie el túnel. Es que **la categoría se convierta en commodity** — un tablero + worktrees es un fin de semana de trabajo — y que la conversación se desplace a "¿cuántos agentes en paralelo?" en vez de "¿qué tan bien coordinan?". Contra eso, lo que defiende no son features: son las dos cosas que no se copian pegando código.

1. **Los playbooks.** Un playbook transcrito de una corrida real no se puede inventar. `landing-3d` es tu activo más raro y **tenés uno solo**.
2. **Las trampas pagadas.** El repo documenta 17 bugs concretos con su costo. Eso es exactamente el conocimiento que un competidor nuevo va a tener que pagar de nuevo, uno por uno.

---

## Parte 2 — Lo que la plataforma te regala y no estás usando

Esto salió de leer la documentación oficial de Claude Code, no de suponer. Son superficies de control **reales**, verificadas, que encajan con lo que ya tenés construido.

### 2.1 `--settings` — el vector que te faltaba

> `--settings`: *"Path to a settings JSON file or an inline JSON string. Values you set here override the same keys in your `settings.json` files for this session."*

Ya escribís un config MCP por agente en temp (`hyprdesk-mcp-<id>.json`). Esto es lo mismo pero para **todo el resto de la configuración de claude, por agente**. Y lo más importante: **es un archivo, no argv.**

### 2.2 Hooks — el estado determinístico que hoy inferís

Claude expone ~30 eventos de hook, configurables por settings (o sea, por `--settings`, o sea, por agente). Los cinco que te importan:

| Hook | Qué te da hoy que no tenés |
|---|---|
| **`Stop`** | "Este agente terminó su turno", **de verdad**. Hoy `statusByTile` lo infiere del output del PTY. |
| **`Notification`** | "Este agente está esperando al humano". Un badge honesto en el tile, no una heurística. |
| **`SessionEnd`** | Muerte limpia, distinguible de un crash. |
| **`PostToolUse`** (matcher `Edit\|Write`) | **Qué archivos tocó cada worker, en vivo.** |
| **`PreToolUse`** | Puede **bloquear** una tool call antes de que corra. |

**Lo que abre `PostToolUse`:** hoy la regla *un dueño por archivo* vive en `router-role.md` y se verifica cuando el merge explota. Con este hook, el control server sabe en tiempo real qué archivo tocó quién — y podés avisar **antes** del conflicto: *"el worker B acaba de escribir `src/scene.js`, que es del worker A"*. Eso no lo tiene nadie en la categoría, y es la evolución natural del túnel: hoy transporta lo que los agentes se dicen; con esto transporta lo que los agentes *hacen*.

**Lo que abre `PreToolUse`:** tu `router-role.md` prohíbe `Task` / `spawn_agent` / `task` y admite en el propio texto que *"una regla sin consecuencia es una preferencia, y las preferencias pierden bajo presión"*. Un hook que devuelve deny **no es una preferencia**. Es la diferencia entre pedirle al modelo que no lo haga y que no pueda.

**El límite, dicho de frente:** los hooks son de Claude. Codex y OpenCode no los tienen. Es degradación por motor — exactamente para lo que existe `engines.rs`, y exactamente como ya manejás el session-id (uno lo generás, los otros dos los scrapeás).

### 2.3 `--fork-session`

> *"When resuming, create a new session ID instead of reusing the original."*

Las sesiones por carpeta resolvieron *"necesito un contexto limpio"*. No resuelven *"quiero **este** contexto hasta acá, y después dos futuros distintos"*. `--fork-session` es bifurcar una conversación como ya bifurcás un repo. Para un router que investigó durante 40 minutos y ahora tiene que probar dos arquitecturas, es la diferencia entre bifurcar y volver a investigar.

### 2.4 `--add-dir`

> *"Add additional working directories for Claude to read and edit files."*

La regla *un dueño por archivo* es correcta pero brutal: un worker en su worktree **no ve** lo que hicieron los demás. Con `--add-dir` podés darle lectura del árbol principal o del worktree de un hermano sin darle propiedad. Es la mitad que le falta a la regla: *sos dueño de tus archivos, pero no estás ciego*.

### 2.5 Nota sobre el techo de argv

El TODO dice que la solución al límite de `CreateProcess` es "hacer lo que hace OpenCode" (rol a archivo). Ojo: claude tiene `--system-prompt-file`, pero **reemplaza** el system prompt entero en vez de agregarse — no es drop-in, perderías las instrucciones propias de claude. La vía a investigar es si el rol puede viajar por `--settings <path>`, que sí es un archivo. Lo dejé anotado así en el TODO, sin venderlo como resuelto.

---

## Parte 3 — Propuestas, ordenadas por relación valor/costo

### 🥇 A. Cerrar el loop `construir → mirar → corregir`

**El problema:** un worker construye una página y **no tiene forma de verla**. Por eso agarran Playwright solos, y por eso terminaste con cuatro Chrome headless filtrados comiéndose un Ryzen 9. Los dos ítems del TODO son **un solo bug**: el segundo es la consecuencia del primero.

**Qué construir:** tres rutas en el control server y tres tools MCP — `open_url`, `read_page`, `screenshot`. Las webviews de Tauri ya hacen `eval()`; `browser.rs` ya existe y son 44 líneas.

**Por qué esto primero:** es el único ítem que **arregla dos cosas a la vez** (los agentes ciegos y los Chromes zombis), usa infraestructura que ya está, y convierte al tile de navegador de decorado en parte del loop. Además es lo que un worker de frontend necesita para que la skill `frontend.md` — "los 4 estados siempre" — sea verificable en vez de aspiracional.

**Cómo se ve cuando funciona:** un worker termina una página, llama `screenshot`, se mira, encuentra que el estado vacío quedó feo, lo arregla, y **recién ahí** llama `report_to_router`. El router recibe un reporte con la captura adentro.

---

### 🥈 B. Aislamiento de recursos por worker

**El problema:** el agujero que toda la categoría dejó abierto. Los worktrees aíslan archivos. No aíslan el puerto 3000, ni la base de datos local, ni las variables de entorno.

**Qué construir, en orden de esfuerzo creciente:**

1. **Puerto único por worker** (barato, alto impacto). Al crear el worktree, asignás un puerto libre y lo inyectás como env (`PORT`, `VITE_PORT`) en el agente. Ya tenés la detección de `localhost:PORT` en el output → los previews siguen funcionando, y ahora apuntan al server correcto.
2. **`.env.local` por worktree** (medio). Una plantilla `.env.hyprdesk.template` opcional en la raíz del proyecto, interpolada por worktree. Si no existe, no pasa nada — cero configuración obligatoria.
3. **Contenedor efímero por worker** (caro). Lo que hacen los que atacan esto con Docker. **Yo no lo haría**: rompe la promesa de "corre en tu máquina, sin toolchain", que es media razón por la que la app existe.

**Por qué:** es la brecha declarada de la categoría, y sos el único que ya es dueño de la creación del worktree. Los otros llaman a `git worktree add` desde un script; vos tenés `worktree.rs` con GC y merge.

**Cuidado con el bloat:** empezá por (1). Es un `find_free_port()` y dos líneas de env. Si nadie lo usa, se borra.

---

### 🥉 C. Hooks de claude para estado determinístico

**Qué construir:** `engines.rs` compone un bloque `hooks` y lo pasa por `--settings` cuando el motor es claude. Los hooks apuntan al control server por HTTP (los hooks soportan `type: "http"`, así que ni siquiera necesitás un script intermedio — y ya tenés el token para autenticarlos).

**En tres etapas, cada una entregable sola:**

1. **`Stop` + `Notification` + `SessionEnd`** → el estado del tile deja de ser una heurística. Un badge "esperándote" honesto vale más que tres features nuevas.
2. **`PreToolUse` bloqueando los subagentes nativos** → la regla más importante del `router-role.md` pasa de preferencia a ley.
3. **`PostToolUse` sobre `Edit|Write`** → mapa de propiedad de archivos en vivo, y aviso de colisión **antes** del merge.

**La (3) es la que nadie más puede hacer**, porque requiere el hub que ya tenés. Las otras dos la pagan.

---

### D. Un segundo playbook

**Por qué está acá arriba y no en "algún día":** `landing-3d` es tu activo más difícil de copiar y **tenés uno**. Un playbook transcrito de una corrida real es la prueba de que la tesis funciona más de una vez.

**Cuál:** el candidato natural es *auditoría de un repo ajeno* — un router que investiga, corta el repo en zonas, manda un worker por zona, y sintetiza. Es lo que acabás de hacerme hacer a mí sobre HyprDesk, y es un caso de uso enorme que no requiere que el usuario confíe agentes con permisos de escritura. **Bajo riesgo, muy demostrable.**

Segundo candidato: *migración* (cambiar de librería X a Y en 40 archivos). Es el caso donde el paralelismo brilla más obviamente y donde "un dueño por archivo" es trivial de aplicar.

**Regla que ya tenés escrita y hay que respetar:** transcribilo de una corrida real. Un playbook inventado es una opinión.

---

### E. Costo y contexto por tile

**El problema:** el header muestra la cuota del plan. No muestra **qué worker se comió qué**. La pregunta que decide cómo delegás la próxima vez es *"¿cuál de estos cinco quemó 200k tokens en una tarea que valía 20k?"*, y hoy no tenés cómo responderla.

**Barato:** claude en modo interactivo no te da el costo fácil, pero el tamaño del transcript en disco (`~/.claude/projects/<dir>/<session>.jsonl`) es un proxy honesto del contexto acumulado, y ya sabés derivar ese path (`claude_project_dir`). Un chip por tile con "contexto: 87k" cuesta un `metadata()` y ya te dice cuándo un worker se volvió caro.

---

### F. Ideas más chicas, alto retorno

- **Búsqueda en la terminal** (ya en el TODO). `@xterm/addon-search` + `⌘F` sobre el tile enfocado. Una corrida larga de agente es un pajar.
- **Un skill inexistente debe avisar** (ya en el TODO). Que `with_skills` devuelva los nombres que no encontró y que `spawn_worker` los ponga en la respuesta al router. Diez líneas.
- **Code-splitting del editor.** CodeMirror + 7 lenguajes se pagan en el arranque incluso si nunca abrís un archivo. Un `import()` dinámico en `FileTile` y listo.
- **Exportar una sesión.** Un `.md` con lo que hizo el equipo: quién hizo qué, qué se mergeó, qué quedó abierto. Es el reporte que un humano quiere pegar en un PR, y sale casi gratis de datos que ya tenés.

---

### G. Lo que NO haría

Para que la lista sirva, tiene que decir también dónde no gastar.

- **Un tablero kanban.** Es lo que hacen los otros 59 porque no tienen router. Vos tenés un agente que decide; un tablero encima es una segunda fuente de verdad que va a divergir.
- **Un scheduler / DAG / máquina de estados.** Es literalmente la tesis del proyecto al revés. La razón por la que la app se mantiene chica es que no existe.
- **Modo cloud / agentes remotos.** Rompe "el blast radius es tu carpeta" y te mete en autenticación, facturación y multi-tenancy. Es otra empresa.
- **Contenedores por worker.** Ver B(3). Rompe "sin toolchain".
- **Más motores** (Gemini CLI, Aider, Cursor). Cada motor nuevo es una columna más en la tabla de `engines.rs` y un modo de falla nuevo por feature. Tres, bien soportados, valen más que seis a medias — sobre todo con Windows aún sin verificar.

---

## Parte 4 — Mejores formas de trabajar

Sobre el proceso, no el producto.

**1. El TODO ahora tiene una sección "Posiblemente, más adelante".** Úsala como cementerio y como cantera: una idea que sobrevive tres meses ahí probablemente valga; una que nadie mira, se borra. Es la versión escrita de *el código muerto es un bug*.

**2. Usá HyprDesk para construir HyprDesk, y transcribí.** Cada corrida real es materia prima de playbook. La auditoría del punto D podés correrla sobre el propio repo — es exactamente el tipo de trabajo donde el paralelismo se nota y el riesgo es cero.

**3. Pusheá.** Tenés 10 commits locales del 16 de julio sin subir, incluida toda la funcionalidad de sesiones. Ocho días de trabajo que solo existen en un disco.

**4. Tu asimetría de tests es una decisión, pero tiene un costo.** ~1400 líneas de test en Rust contra un solo test de frontend. La decisión es correcta — la pérdida de datos vive en el backend — pero significa que una regresión de UI sale en silencio. El punto barato: un test por cada invariante *visual* que ya te mordió (los botones descentrados, el contexto WebGL perdido). No cobertura; regresión.

**5. La documentación de trampas es tu mejor activo y es frágil.** Sacar los postmortems del TODO fue para que sigan siendo legibles, no para archivarlos. Si un bug nuevo cuesta más de una hora, va ahí — con el costo, como los otros 17.

---

## Si tuviera que elegir tres cosas

1. **Las tools de navegador** (A) — arregla dos ítems del TODO con una sola pieza, y usa código que ya existe.
2. **Puerto único por worker** (B1) — un `find_free_port()` contra la brecha declarada de toda la categoría.
3. **El hook `Stop`** (C1) — el estado del tile deja de ser una adivinanza, y abre la puerta a C2 y C3, que son las que nadie más puede construir.

Ninguna de las tres es un feature nuevo grande. Las tres son la misma jugada: **el túnel ya sabe lo que los agentes se dicen; hacé que sepa lo que los agentes hacen y ven.**

---

## Fuentes

- [awesome-agent-orchestrators — el índice de la categoría](https://github.com/andyrewlee/awesome-agent-orchestrators)
- [Claude Code Orchestration Tools, Compared — Munder Difflin](https://munderdiffl.in/blog/claude-code-orchestration-tools-compared/)
- [Designing the Multi-Agent Development Environment — Alex Lavaee](https://alexlavaee.me/blog/parallel-agent-sessions-infrastructure-gap/)
- [Preventing database and port collisions with concurrent AI agents — GPT Frontier](https://www.gptfrontier.com/preventing-database-and-port-collisions-with-concurrent-ai-agents/)
- [Hooks reference — Claude Code Docs](https://code.claude.com/docs/en/hooks)
- [CLI reference — Claude Code Docs](https://code.claude.com/docs/en/cli-reference)
