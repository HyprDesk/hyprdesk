// engines.rs — adaptador de motores de agente (claude / codex / opencode).
// Cada motor arma su propio comando interactivo conectado al MCP "hyprdesk" (el túnel),
// con su rol, su autonomía y su manejo de sesión (claude setea el id; codex/opencode
// generan uno que hay que CAPTURAR luego para poder resumir).
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, SystemTime};

use serde::Serialize;
use tauri::{AppHandle, Emitter};

#[derive(Serialize, Clone)]
struct AgentSession {
    #[serde(rename = "agentId")]
    agent_id: String,
    #[serde(rename = "sessionId")]
    session_id: String,
}

use crate::home_dir as home;

// Busca el .jsonl de sesión de codex más nuevo (creado tras `since`) cuyo cwd coincida,
// y devuelve su payload.id (uuid).
//
// OJO (multi-sesión): el matcheo es por cwd + mtime, nada más. Dos codex arrancando SUPERPUESTOS
// con el MISMO cwd —dos sesiones de la misma carpeta lanzando su router codex a la vez— pueden
// robarse el session-id entre sí: el .jsonl más nuevo gana las dos capturas y uno de los dos
// resume la conversación del otro. Preexistente (ya pasaba con dos workers no-git en la misma
// carpeta), se agrava con multi-sesión, y no tiene fix barato: codex no anuncia su session-id de
// ninguna otra forma observable.
fn capture_codex(cwd: &str, since: SystemTime) -> Option<String> {
    let root = home().join(".codex").join("sessions");
    let mut best: Option<(SystemTime, String)> = None;
    for entry in walk_jsonl(&root) {
        let Ok(meta) = std::fs::metadata(&entry) else { continue };
        let Ok(mt) = meta.modified() else { continue };
        if mt < since {
            continue;
        }
        // primera línea = session_meta con payload.id y payload.cwd
        if let Ok(content) = std::fs::read_to_string(&entry) {
            if let Some(first) = content.lines().next() {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(first) {
                    let p = &v["payload"];
                    if p["cwd"].as_str() == Some(cwd) {
                        if let Some(id) = p["id"].as_str() {
                            if best.as_ref().is_none_or(|(t, _)| mt > *t) {
                                best = Some((mt, id.to_string()));
                            }
                        }
                    }
                }
            }
        }
    }
    best.map(|(_, id)| id)
}

// Busca el ses_<id>.json de opencode más nuevo creado tras `since`.
fn capture_opencode(since: SystemTime) -> Option<String> {
    let root = home().join(".local/share/opencode/storage");
    let mut best: Option<(SystemTime, String)> = None;
    for entry in walk_files(&root) {
        let Some(name) = entry.file_name().map(|n| n.to_string_lossy().to_string()) else { continue };
        if !name.starts_with("ses_") {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&entry) else { continue };
        let Ok(mt) = meta.modified() else { continue };
        if mt < since {
            continue;
        }
        let id = name.trim_end_matches(".json").to_string();
        if best.as_ref().is_none_or(|(t, _)| mt > *t) {
            best = Some((mt, id));
        }
    }
    best.map(|(_, id)| id)
}

fn walk_jsonl(root: &Path) -> Vec<PathBuf> {
    walk_files(root).into_iter().filter(|p| p.extension().is_some_and(|e| e == "jsonl")).collect()
}

// Recorre recursivamente (hasta ~4 niveles) devolviendo archivos.
fn walk_files(root: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    let mut stack = vec![(root.to_path_buf(), 0u8)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 4 {
            continue;
        }
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push((p, depth + 1));
                } else {
                    out.push(p);
                }
            }
        }
    }
    out
}

// Lanza un hilo que captura el session-id de un agente codex/opencode y emite `agent-session`.
pub fn spawn_capture(app: AppHandle, engine: String, agent_id: String, cwd: String) {
    let since = SystemTime::now() - Duration::from_secs(2); // margen
    thread::spawn(move || {
        for _ in 0..60 {
            thread::sleep(Duration::from_millis(500));
            let sid = match engine.as_str() {
                "codex" => capture_codex(&cwd, since),
                "opencode" => capture_opencode(since),
                _ => None,
            };
            if let Some(session_id) = sid {
                let _ = app.emit("agent-session", AgentSession { agent_id, session_id });
                return;
            }
        }
    });
}

#[derive(Serialize, Clone)]
pub struct LaunchSpec {
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>, // env extra (además del whitelist), ej. OPENCODE_CONFIG
    #[serde(rename = "injectTask")]
    pub inject_task: Option<String>, // tarea a inyectar por PTY tras arrancar (opencode)
    pub capture: bool,               // hay que capturar el session-id (codex/opencode)
    #[serde(rename = "sessionId")]
    pub session_id: Option<String>, // conocido de antemano (claude); None si se captura
    // false ⟺ se PIDIÓ resume y degradó a fresco (el frontend avisa). Un spawn nuevo (sin resume
    // pedido) es true a propósito: no hay nada que retomar, no hay nada que avisar.
    pub resumed: bool,
}

// Directorio de recursos: el MCP bundleado (self-contained) + los roles. Lo setea la app al
// arrancar (apuntando al resource dir de Tauri, que funciona en la app empaquetada); si no está
// seteado (dev), caemos al `resources/` junto al crate, que `pnpm build:agent` genera.
static RES_DIR: OnceLock<PathBuf> = OnceLock::new();

pub fn set_res_dir(dir: PathBuf) {
    let _ = RES_DIR.set(dir);
}

fn res_file(name: &str) -> Result<PathBuf, String> {
    if let Some(base) = RES_DIR.get() {
        let p = base.join(name);
        if p.exists() {
            return Ok(p);
        }
    }
    let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources").join(name);
    if dev.exists() {
        return Ok(dev);
    }
    Err(format!("no encuentro el recurso {name} (¿corriste `pnpm build:agent`?)"))
}

// Quita el prefijo UNC `\\?\` que canonicalize agrega en Windows: node/codex no saben cargar
// rutas `\\?\E:\…` (las malinterpretan como `C:\?\E:\…`). En Unix es un no-op.
fn strip_unc(p: PathBuf) -> String {
    let s = p.to_string_lossy().to_string();
    s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s)
}

pub fn mcp_script() -> Result<String, String> {
    let abs = std::fs::canonicalize(res_file("hyprdesk-mcp.mjs")?).map_err(|e| e.to_string())?;
    Ok(strip_unc(abs))
}

pub fn role_text(role: &str) -> Result<String, String> {
    let file = if role == "router" { "router-role.md" } else { "worker-role.md" };
    std::fs::read_to_string(res_file(file)?).map_err(|e| e.to_string())
}

// Env del MCP hyprdesk para un agente (base + extras por rol).
fn mcp_env(port: u16, agent_id: &str, role: &str, cwd: &str, router_id: Option<&str>, session: Option<&str>) -> Vec<(String, String)> {
    let mut e = vec![
        ("HYPRDESK_PORT".to_string(), port.to_string()),
        ("HYPRDESK_AGENT_ID".to_string(), agent_id.to_string()),
        ("HYPRDESK_ROLE".to_string(), role.to_string()),
        // Sin el token, el control server contesta 403. Es lo único que separa "el MCP de mi agente"
        // de "cualquier página que adivine el puerto" (ver control::token).
        ("HYPRDESK_TOKEN".to_string(), crate::control::token().to_string()),
    ];
    if role == "router" {
        e.push(("HYPRDESK_CWD".to_string(), cwd.to_string())); // para pasar cwd al spawnear workers
        // La sesión del workspace (multi-sesión): el MCP la reenvía en save_memory. Hoy el server
        // la ignora al derivar el path (memoria por carpeta), pero el dato ya viaja.
        e.push(("HYPRDESK_SESSION".to_string(), session.unwrap_or("").to_string()));
    } else if let Some(r) = router_id {
        e.push(("HYPRDESK_ROUTER_ID".to_string(), r.to_string())); // el worker reporta a SU router
    }
    e
}

fn env_object(env: &[(String, String)]) -> serde_json::Value {
    let mut m = serde_json::Map::new();
    for (k, v) in env {
        m.insert(k.clone(), serde_json::Value::String(v.clone()));
    }
    serde_json::Value::Object(m)
}

// Config MCP para claude (archivo por-agente en temp).
fn claude_mcp_config(agent_id: &str, env: &[(String, String)]) -> Result<String, String> {
    let cfg = serde_json::json!({
        "mcpServers": { "hyprdesk": {
            "command": "node",
            "args": [mcp_script()?],
            "env": env_object(env)
        }}
    });
    let path = std::env::temp_dir().join(format!("hyprdesk-mcp-{agent_id}.json"));
    std::fs::write(&path, cfg.to_string()).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().to_string())
}

// El ROL, en un archivo. Los tres motores lo pasan por acá y NINGUNO por la línea de comandos: en
// Windows `CreateProcess` corta el argv en ~32.767 chars, y el rol compuesto (base + memoria +
// persona + skills) ya camina a 12-15 KB. Es un techo que se rompe SOLO en Windows y SOLO con
// ciertos perfiles — o sea, con un usuario adelante y sin forma de reproducirlo en CI.
fn role_file(agent_id: &str, role_txt: &str) -> Result<String, String> {
    let path = std::env::temp_dir().join(format!("hyprdesk-role-{agent_id}.md"));
    std::fs::write(&path, role_txt).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().to_string())
}

// Dónde busca codex los perfiles de `-p` (respeta CODEX_HOME, como el propio codex).
fn codex_home() -> std::path::PathBuf {
    std::env::var("CODEX_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| crate::home_dir().join(".codex"))
}

// El rol de codex va en un PERFIL en disco: `-p <name>` superpone `$CODEX_HOME/<name>.config.toml`
// sobre la config del usuario. Antes viajaba como `-c developer_instructions=<rol>`, que es el
// mismo techo de argv de arriba con otra ropa.
fn codex_profile(agent_id: &str, role_txt: &str) -> Result<String, String> {
    let name = format!("hyprdesk-{agent_id}");
    let dir = codex_home();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // serde_json y no `{:?}`: el escapado de JSON es un subconjunto del de un basic string de TOML,
    // mientras que el Debug de Rust escupe `\u{1f600}` para lo no imprimible — una forma que TOML
    // NO acepta (usa \uXXXX). Un rol con un carácter de control rompería el parseo del perfil.
    let valor = serde_json::to_string(role_txt).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(format!("{name}.config.toml")), format!("developer_instructions = {valor}\n"))
        .map_err(|e| e.to_string())?;
    Ok(name)
}

// Los perfiles de codex viven en la carpeta del USUARIO (~/.codex), no en temp: nadie los borra por
// nosotros. Al arrancar no hay ningún agente vivo, así que todos los nuestros son basura de la
// sesión anterior.
pub fn gc_codex_profiles() {
    let Ok(entries) = std::fs::read_dir(codex_home()) else { return };
    for e in entries.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("hyprdesk-") && name.ends_with(".config.toml") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

// Config opencode (OPENCODE_CONFIG) por-agente: MCP hyprdesk + permisos abiertos (autonomía) +
// el ROL como archivo de `instructions` (se suma al system prompt, no gasta un turno de usuario).
fn opencode_config(agent_id: &str, role_txt: &str, env: &[(String, String)], ask: bool) -> Result<String, String> {
    let role_path = role_file(agent_id, role_txt)?;
    let perm = if ask { "ask" } else { "allow" }; // "ask" = pide aprobación antes de editar/correr
    let cfg = serde_json::json!({
        "$schema": "https://opencode.ai/config.json",
        "instructions": [role_path],
        "permission": { "edit": perm, "bash": perm, "webfetch": perm },
        "mcp": { "hyprdesk": {
            "type": "local",
            "command": ["node", mcp_script()?],
            "environment": env_object(env),
            "enabled": true
        }}
    });
    let path = std::env::temp_dir().join(format!("hyprdesk-opencode-{agent_id}.json"));
    std::fs::write(&path, cfg.to_string()).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().to_string())
}

// Project-dir de claude para un cwd: ~/.claude/projects/<cwd escapado>. Claude Code escapa TODO
// carácter no-alfanumérico a `-` — no solo separadores. El modelo viejo ("escapa `/`, `\` y `:`")
// era FALSO y conservaba el PUNTO: para un worker en ~/HyprDesk/.worktrees/… calculábamos
// …HyprDesk-.worktrees… mientras claude escribía en …HyprDesk--worktrees… → el transcript nunca
// se encontraba y el resume degradaba en silencio. Mismo escapado en todas las plataformas.
//
// strip_verbatim es OBLIGATORIO: el cwd puede venir con el prefijo \\?\ (rutas viejas guardadas
// por versiones que canonicalizaban). Con él calculábamos --?-E--proj mientras claude escribía
// en E--proj → mismo síntoma: el agente revivía SIN memoria.
fn claude_project_dir(cwd: &str) -> PathBuf {
    let cwd = crate::paths::strip_verbatim(cwd);
    let escaped: String =
        cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    home().join(".claude/projects").join(escaped)
}

// Resuelve el id EFECTIVO a resumir: Some(id) si su transcript/sesión existe; None = arrancar
// fresco. Para claude hay un rescate extra: si el id pedido no tiene transcript pero el cwd es un
// worktree de HyprDesk cuyo project-dir tiene EXACTAMENTE UN .jsonl, se resume ESE (un worktree =
// un worker = su conversación). Rescata las sesiones que el bug del escapado dejó huérfanas: el
// resume degradaba, build_claude generaba un id fresco y el frontend lo persistía PISANDO el
// viejo — el tile apunta a un id sin transcript, pero el transcript real sigue ahí, solo.
fn resolve_resume(engine: &str, cwd: &str, id: String) -> Option<String> {
    match engine {
        "claude" => {
            let dir = claude_project_dir(cwd);
            if dir.join(format!("{id}.jsonl")).exists() {
                return Some(id);
            }
            // Solo dentro de un worktree nuestro: en una carpeta cualquiera "un solo transcript"
            // no dice nada (podría ser una conversación ajena al tile). 0 o >1 → no adivinamos.
            let cwd = crate::paths::strip_verbatim(cwd);
            if !Path::new(&cwd).starts_with(crate::worktree::worktrees_dir()) {
                return None;
            }
            let mut jsonls = std::fs::read_dir(&dir)
                .ok()?
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "jsonl"));
            match (jsonls.next(), jsonls.next()) {
                (Some(p), None) => p.file_stem().map(|s| s.to_string_lossy().into_owned()),
                _ => None,
            }
        }
        "codex" => file_with_id_exists(&home().join(".codex/sessions"), &id).then_some(id),
        "opencode" => {
            file_with_id_exists(&home().join(".local/share/opencode/storage"), &id).then_some(id)
        }
        _ => None,
    }
}

fn file_with_id_exists(root: &Path, id: &str) -> bool {
    walk_files(root)
        .iter()
        .any(|p| p.file_name().is_some_and(|n| n.to_string_lossy().contains(id)))
}

// Opciones de lanzamiento por-agente (de un perfil): modelo, effort de razonamiento, y persona
// (instrucciones extra que se concatenan al rol). Todos opcionales → default = comportamiento actual.
#[derive(Default)]
pub struct AgentOpts<'a> {
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub persona: Option<&'a str>,
    pub skills: &'a [String], // skills de dominio a inyectar además de Ponytail (opt-in por worker)
    // Sesión del workspace (multi-sesión). Solo la setea router_launch: viaja al MCP del router
    // como HYPRDESK_SESSION. None/"" = sesión default — comportamiento idéntico al de siempre.
    pub session: Option<&'a str>,
}

// Compone el rol base con la persona del perfil (si hay).
fn with_persona(base: String, persona: Option<&str>) -> String {
    match persona {
        Some(p) if !p.trim().is_empty() => {
            format!("{base}\n\n--- PERSONA / INSTRUCCIONES DEL PERFIL ---\n\n{p}")
        }
        _ => base,
    }
}

// Nombre saneado a un stem seguro (evita path traversal): solo [a-z0-9-], sin `.md`.
// Único saneador del crate — un segundo es la forma clásica de reintroducir el traversal.
fn stem(name: &str) -> String {
    name.trim().trim_end_matches(".md").to_lowercase()
        .chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect()
}

// Lee un .md de `resources/<dir>/<stem>.md`, trim-eado. None si no está o está vacío.
fn read_md(dir: &str, name: &str) -> Option<String> {
    let s = stem(name);
    if s.is_empty() {
        return None;
    }
    let p = res_file(&format!("{dir}/{s}.md")).ok()?;
    let txt = std::fs::read_to_string(p).ok()?;
    let txt = txt.trim();
    if txt.is_empty() { None } else { Some(txt.to_string()) }
}

fn read_skill(stem: &str) -> Option<String> {
    read_md("skills", stem)
}

// Un playbook (orquestación) lo carga el ROUTER bajo demanda, así que paga contexto solo por el que
// usa. Tope de tamaño con el mismo criterio que la memoria del workspace: el contexto del router es
// el más caro del sistema. Si un playbook llega a este tope, el problema es el playbook — es una
// partitura, no un manual (el dominio va en una skill).
pub fn read_playbook(name: &str) -> Option<String> {
    const MAX: usize = 12_000;
    let txt = read_md("playbooks", name)?;
    if txt.len() <= MAX {
        return Some(txt);
    }
    let cut = txt.char_indices().nth(MAX).map_or(txt.len(), |(i, _)| i);
    Some(format!("{}\n\n… (playbook recortado: excede {MAX} chars)", &txt[..cut]))
}

// Compone el rol con las skills. Ponytail va SIEMPRE (todo agente, todo motor). Las de DOMINIO son
// solo para WORKERS: las "default-on" que el usuario marcó en settings + las `extra` que el router
// pidió al spawnear (perfil o param `skills`). Dedup por stem. Best-effort: si falta un archivo,
// seguimos sin esa skill (no rompe el lanzamiento).
fn with_skills(role_txt: String, extra: &[String], role: &str) -> String {
    use std::collections::HashSet;
    let mut out = role_txt;
    let mut seen: HashSet<String> = HashSet::new();
    if let Some(txt) = read_skill("ponytail") {
        out = format!("{out}\n\n=== SKILL SIEMPRE ACTIVA ===\n\n{txt}");
        seen.insert("ponytail".into());
    }
    // Skills de dominio: solo workers. Router queda con Ponytail (orquesta, no hace trabajo de dominio).
    if role != "worker" {
        return out;
    }
    let mut domain: Vec<String> = crate::settings::load_settings().default_skills; // default-on del usuario
    domain.extend(extra.iter().cloned()); // + las que pidió el router para ESTE worker
    for name in &domain {
        let stem = stem(name);
        if stem.is_empty() || seen.contains(&stem) {
            continue; // vacío/basura o ya inyectada
        }
        if let Some(txt) = read_skill(&stem) {
            out = format!("{out}\n\n=== SKILL DE DOMINIO ({stem}) ===\n\n{txt}");
            seen.insert(stem);
        }
    }
    out
}

// Los nombres de `names` que NO resuelven a un archivo de skill. `with_skills` es best-effort a
// propósito (una skill que falta no debe impedir que el worker arranque), pero el silencio hacía
// que un playbook con un nombre mal escrito lanzara un worker SIN nada y nadie se enterara. Esto no
// cambia el lanzamiento: solo devuelve la lista para que quien spawnea pueda avisar.
pub fn unknown_skills(names: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut vistos = std::collections::HashSet::new();
    for name in names {
        let stem = stem(name);
        // Dedup por STEM, no por el nombre crudo: "Frontend" y "frontend.md" son la MISMA skill
        // (así las resuelve with_skills), y reportarlas dos veces le pone al router dos problemas
        // donde hay uno.
        if stem.is_empty() || !vistos.insert(stem.clone()) || read_skill(&stem).is_some() {
            continue;
        }
        out.push(name.clone());
    }
    out
}

// Metadato de una skill de dominio para la UI / el router.
#[derive(Serialize, Clone)]
pub struct SkillInfo {
    pub name: String,    // stem del archivo (frontend, backend, …)
    pub summary: String, // primera línea con texto del .md
}

// Enumera `resources/<dir>/*.md` (nombre + primera línea con texto como resumen), ordenado.
// Directorio ausente → lista vacía: una instalación sin skills/playbooks degrada, no rompe.
fn list_md(dir: &str, skip: &[&str]) -> Vec<SkillInfo> {
    let Ok(root) = res_file(dir) else { return Vec::new() };
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root) {
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("md") {
                continue;
            }
            let name = match path.file_stem().and_then(|x| x.to_str()) {
                Some(s) if !skip.contains(&s) => s.to_string(),
                _ => continue,
            };
            let summary = std::fs::read_to_string(&path).ok()
                .and_then(|txt| txt.lines()
                    .map(|l| l.trim_start_matches(['#', '>', ' ']).trim().to_string())
                    .find(|l| !l.is_empty()))
                .unwrap_or_default();
            out.push(SkillInfo { name, summary });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

// Skills de DOMINIO (para el hub y para que el router las inyecte al delegar). Ponytail no aparece:
// va siempre en todos.
pub fn list_skills() -> Vec<SkillInfo> {
    list_md("skills", &["ponytail"])
}

// Playbooks de ORQUESTACIÓN (solo para el router: cómo se reparte un tipo de proyecto).
pub fn list_playbooks() -> Vec<SkillInfo> {
    list_md("playbooks", &[])
}

// Rol base + memoria del workspace (solo router): lo que el router guardó en sesiones anteriores se
// le re-inyecta acá para que retome con contexto. Los workers no tienen memoria persistente.
fn role_with_memory(role: &str, cwd: &str) -> Result<String, String> {
    let base = role_text(role)?;
    if role != "router" {
        return Ok(base);
    }
    match crate::memory::read(cwd) {
        Some(mut mem) => {
            // Cap de costo: la memoria se inyecta en CADA turno del router (va en el system prompt).
            // La recortamos al inyectar; el archivo en disco queda intacto.
            //
            // El cap es en BYTES, y el corte también. Antes comparaba bytes (`len`) pero cortaba en el
            // carácter nº MAX (`char_indices().nth`): en español cada acento son 2 bytes, así que una
            // memoria "de 12 KB" entraba pesando 16-20 KB reales. Eso importa porque el rol compuesto
            // viaja en la LÍNEA DE COMANDOS (claude `--append-system-prompt`, codex `-c
            // developer_instructions=`) y Windows corta el CreateProcess en 32.767 chars: pasarse no
            // da un error legible, da un agente que no arranca.
            const MAX: usize = 8_000;
            if mem.len() > MAX {
                let mut cut = MAX;
                while !mem.is_char_boundary(cut) {
                    cut -= 1; // nunca partas un carácter multibyte: `truncate` panica
                }
                mem.truncate(cut);
                mem.push_str("\n\n… (memoria recortada — mantenela concisa con save_memory)");
            }
            Ok(format!(
                "{base}\n\n--- MEMORIA DE ESTE WORKSPACE (la mantenés vos con save_memory) ---\n\n{mem}"
            ))
        }
        None => Ok(base),
    }
}

// Un motor necesita todos estos datos para armar su comando; meterlos en un struct solo movería
// el ruido de lugar. El lint mide una heurística, no la complejidad real.
#[allow(clippy::too_many_arguments)]
pub fn build_agent(
    engine: &str,
    port: u16,
    agent_id: &str,
    role: &str,
    cwd: &str,
    router_id: Option<&str>,
    resume_id: Option<String>,
    task: Option<&str>,
    opts: &AgentOpts,
) -> Result<LaunchSpec, String> {
    // Fallback: si nos piden resumir una sesión que ya no existe (ni se rescata), arrancamos
    // fresca — pero YA NO en silencio: `resumed=false` viaja al frontend.
    let pidio_resume = resume_id.is_some();
    let resume_id = resume_id.and_then(|id| resolve_resume(engine, cwd, id));
    let degrado = pidio_resume && resume_id.is_none();
    // La tarea solo viaja si NO se está resumiendo de verdad (la conversación resumida ya la
    // tiene; re-mandarla sería un turno duplicado). En la degradación es al revés: el worker
    // fresco SIN su consigna sería un welcome screen mudo — la tarea original va como prompt.
    let task = if pidio_resume && !degrado { None } else { task };
    let env = mcp_env(port, agent_id, role, cwd, router_id, opts.session);
    let ask = crate::settings::ask_permission(); // modo "preguntar" vs auto (bypass)
    // Rol final = base + memoria (router) + persona (perfil). Se compone una vez acá.
    let role_txt = with_skills(with_persona(role_with_memory(role, cwd)?, opts.persona), opts.skills, role);
    let mut spec = match engine {
        "claude" => build_claude(agent_id, &role_txt, &env, resume_id, task, opts, ask),
        "codex" => build_codex(agent_id, &role_txt, cwd, &env, resume_id, task, opts, ask),
        "opencode" => build_opencode(agent_id, &role_txt, &env, resume_id, task, opts, ask),
        other => Err(format!("motor desconocido: {other}")),
    }?;
    spec.resumed = !degrado;
    Ok(spec)
}

fn build_claude(
    agent_id: &str,
    role_txt: &str,
    env: &[(String, String)],
    resume_id: Option<String>,
    task: Option<&str>,
    opts: &AgentOpts,
    ask: bool,
) -> Result<LaunchSpec, String> {
    let cfg = claude_mcp_config(agent_id, env)?;
    let (sid, resume) = match resume_id {
        Some(id) => (id, true),
        None => (uuid::Uuid::new_v4().to_string(), false),
    };
    let mut argv = vec!["claude".to_string()];
    if !resume {
        if let Some(t) = task {
            argv.push(t.to_string());
        }
        argv.push("--session-id".to_string());
        argv.push(sid.clone());
    } else {
        argv.push("--resume".to_string());
        argv.push(sid.clone());
    }
    // --mcp-config SUMA el túnel de HyprDesk a los MCP que el usuario ya tiene (~/.claude.json).
    // SIN --strict-mcp-config: ese flag significa "usá SOLO este config, ignorá todo lo demás", y le
    // borraba al agente todos los MCP del usuario (packet-tracer, supabase, Drive…). Un agente dentro
    // de HyprDesk tiene que poder lo mismo que uno fuera, más el túnel. Codex ya se comportaba así
    // (sus -c se fusionan); claude era el único que quedaba castrado.
    // `--append-system-prompt-FILE`, no la variante inline: el rol no cabe en el argv de Windows
    // (ver role_file). SUMA al prompt default igual que la inline — `--system-prompt-file` es otra
    // cosa: ese lo REEMPLAZA, y dejaría al agente sin lo que claude pone de fábrica.
    argv.extend([
        "--mcp-config".into(),
        cfg,
        "--append-system-prompt-file".into(),
        role_file(agent_id, role_txt)?,
        // Los subagentes NATIVOS de claude quedan fuera de la mesa. Antes esto eran 22 líneas de
        // prosa en el rol pidiéndole que no los usara; una tool que el modelo no ve le gana a
        // cualquier cantidad de prosa preventiva. Y lo que rompía era grave: un subagente nativo no
        // tiene terminal que el usuario mire, ni worktree, ni review, ni merge — la app se quedaba
        // vacía mientras el router decía que había coordinado un equipo.
        //
        // Van los DOS nombres a propósito: la tool se llamaba `Task` y hoy se llama `Agent` (en
        // 2.1.220 `Task` todavía la mata, pero solo porque sobrevive como alias — no queremos que el
        // día que lo saquen esto se convierta en un no-op silencioso). Un nombre que el CLI no
        // conoce se ignora, así que nombrar los dos es gratis.
        // (Variádico: tiene que quedar seguido de otro `--flag` o del final del argv.)
        "--disallowedTools".into(),
        "Task".into(),
        "Agent".into(),
    ]);
    if !ask {
        // modo auto (default): sin prompts de permiso. En modo "ask" NO lo ponemos → claude pregunta.
        argv.push("--dangerously-skip-permissions".into());
    }
    if let Some(m) = opts.model {
        argv.push("--model".into());
        argv.push(m.to_string());
    }
    // resumed lo decide build_agent (único que sabe si el resume degradó); acá va el default.
    Ok(LaunchSpec { argv, env: vec![], inject_task: None, capture: false, session_id: Some(sid), resumed: true })
}

// Claves de trust para codex. Codex resuelve un worktree a la RAÍZ del repo PRINCIPAL para el trust
// (no al cwd del worktree) → un worker que corre en su worktree vuelve a pedir el prompt de confianza
// aunque el cwd esté trusteado. Devolvemos ambas: el cwd y la raíz del repo. En Windows codex es
// case-insensitive y usa backslashes → normalizamos (minúsculas + `\`); en Unix, tal cual.
fn codex_trust_keys(cwd: &str) -> Vec<String> {
    fn norm(p: String) -> String {
        #[cfg(windows)]
        {
            p.replace('/', "\\").to_lowercase()
        }
        #[cfg(not(windows))]
        {
            p
        }
    }
    let mut keys = vec![norm(cwd.to_string())];
    // raíz del repo principal = parent de `--git-common-dir` (en un linked worktree apunta al repo main).
    if let Some(common) = crate::worktree::git(cwd, &["rev-parse", "--path-format=absolute", "--git-common-dir"]) {
        if let Some(root) = std::path::Path::new(common.trim()).parent() {
            let root = norm(root.to_string_lossy().into_owned());
            if !root.is_empty() && !keys.contains(&root) {
                keys.push(root);
            }
        }
    }
    keys
}

// Un motor necesita todo esto para armar su comando; agruparlo sería un struct con un solo llamador.
#[allow(clippy::too_many_arguments)]
fn build_codex(
    agent_id: &str,
    role_txt: &str,
    cwd: &str,
    env: &[(String, String)],
    resume_id: Option<String>,
    task: Option<&str>,
    opts: &AgentOpts,
    ask: bool,
) -> Result<LaunchSpec, String> {
    let mcp = mcp_script()?;
    // Flags -c para el MCP hyprdesk inline (env por-agente). Los valores string van con
    // comillas TOML internas; los barewords (node) caen a raw string.
    let mut argv = vec!["codex".to_string()];
    let resume = resume_id.is_some();
    if let Some(id) = &resume_id {
        argv.push("resume".to_string());
        argv.push(id.clone());
        if let Some(t) = task {
            argv.push(t.to_string());
        }
    } else if let Some(t) = task {
        // worker: la tarea SÍ auto-arranca (es su trabajo). El rol NO va como prompt.
        argv.push(t.to_string());
    }
    // router (sin task): no pasamos prompt inicial → arranca idle esperando al usuario,
    // igual que claude con --append-system-prompt. El rol va como developer_instructions (abajo).
    if ask {
        // modo "preguntar": codex pide aprobación antes de comandos, con escritura en el workspace.
        argv.push("--ask-for-approval".to_string());
        argv.push("on-request".to_string());
        argv.push("--sandbox".to_string());
        argv.push("workspace-write".to_string());
    } else {
        argv.push("--dangerously-bypass-approvals-and-sandbox".to_string());
    }
    if let Some(m) = opts.model {
        argv.push("-m".to_string());
        argv.push(m.to_string());
    }
    // El rol va como INSTRUCCIONES (contexto/developer), no como turno de usuario — pero por un
    // PERFIL en disco, no por `-c developer_instructions=…`: ahí no entra (ver role_file).
    argv.push("-p".to_string());
    argv.push(codex_profile(agent_id, role_txt)?);
    let mut cfgs = vec![
        "mcp_servers.hyprdesk.command=node".to_string(),
        format!("mcp_servers.hyprdesk.args=[{:?}]", mcp),
        // Mismo motivo que el --disallowedTools de claude: le sacamos de la mesa sus subagentes
        // nativos (spawn_agent/wait_agent/…), que no tienen terminal visible, ni worktree, ni
        // review, ni merge. `features.multi_agent` viene en true por defecto.
        "features.multi_agent=false".to_string(),
    ];
    // Trust: marcamos como confiables el cwd Y la raíz del repo (ver codex_trust_keys) → así el prompt
    // de confianza tampoco aparece en workers que corren en un worktree (codex trustea por repo raíz).
    for tk in codex_trust_keys(cwd) {
        cfgs.push(format!("projects.{tk:?}.trust_level=\"trusted\""));
    }
    if let Some(e) = opts.effort {
        cfgs.push(format!("model_reasoning_effort=\"{e}\""));
    }
    for (k, v) in env {
        cfgs.push(format!("mcp_servers.hyprdesk.env.{k}=\"{v}\""));
    }
    for c in cfgs {
        argv.push("-c".to_string());
        argv.push(c);
    }
    Ok(LaunchSpec {
        argv,
        env: vec![],
        inject_task: None,
        capture: !resume,
        session_id: resume_id,
        resumed: true, // lo decide build_agent
    })
}

fn build_opencode(
    agent_id: &str,
    role_txt: &str,
    env: &[(String, String)],
    resume_id: Option<String>,
    task: Option<&str>,
    opts: &AgentOpts,
    ask: bool,
) -> Result<LaunchSpec, String> {
    let cfg = opencode_config(agent_id, role_txt, env, ask)?;
    let mut argv = vec!["opencode".to_string()];
    if let Some(m) = opts.model {
        argv.push("-m".to_string());
        argv.push(m.to_string());
    }
    if let Some(id) = &resume_id {
        argv.push("--session".to_string());
        argv.push(id.clone());
    }
    // El rol va como `instructions` (system) en el config → no consume un turno. Solo inyectamos
    // la TAREA (worker) por PTY al arrancar; el router queda idle esperando al usuario.
    let inject = if resume_id.is_some() {
        None
    } else {
        task.map(|t| t.to_string())
    };
    Ok(LaunchSpec {
        argv,
        env: vec![("OPENCODE_CONFIG".to_string(), cfg)],
        inject_task: inject,
        capture: resume_id.is_none(),
        session_id: resume_id,
        resumed: true, // lo decide build_agent
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Recursos mínimos para que build_agent funcione en tests. RES_DIR es un OnceLock global del
    // proceso: se setea UNA vez a un temp dir con el rol y un mcp.mjs de mentira (nada más lo
    // setea en los tests, así que no le pisamos el dir a nadie).
    fn res_dir_de_test() {
        static UNA_VEZ: std::sync::Once = std::sync::Once::new();
        UNA_VEZ.call_once(|| {
            let dir = std::env::temp_dir().join(format!("hyprdesk-res-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("worker-role.md"), "rol de test").unwrap();
            std::fs::write(dir.join("hyprdesk-mcp.mjs"), "// mcp de test").unwrap();
            set_res_dir(dir);
        });
    }

    // EL bug: claude escapa TODO carácter no-alfanumérico a `-`, no solo separadores. El punto de
    // `.worktrees` —donde viven TODOS los workers— sobrevivía en nuestro cálculo pero no en el de
    // claude, y ningún worker encontraba su transcript. Fixture del formato real de esta máquina.
    #[test]
    fn el_escapado_del_project_dir_coincide_con_el_de_claude() {
        let dir = claude_project_dir(r"C:\Users\x\HyprDesk/.worktrees\h\u");
        assert_eq!(
            dir.file_name().unwrap().to_string_lossy(),
            "C--Users-x-HyprDesk--worktrees-h-u",
            "el `\\.` de .worktrees son DOS guiones, no `-.`"
        );
    }

    // Secuela del bug: el resume degradaba, build_claude generaba un id fresco y el frontend lo
    // persistía PISANDO el viejo → tiles que apuntan a ids sin transcript. Pero el transcript real
    // sigue en el project-dir del worktree, solo: un worktree aloja UN worker, así que un único
    // .jsonl ES su conversación y se rescata. Con ambigüedad (0 o >1) no se adivina.
    #[test]
    fn un_transcript_unico_en_el_worktree_rescata_la_sesion_huerfana() {
        let _h = crate::workspace::tests::TempHome::new();
        let cwd = crate::worktree::worktrees_dir().join("819617c").join("worker-1");
        let cwd = cwd.to_string_lossy().to_string();
        let dir = claude_project_dir(&cwd);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("id-real.jsonl"), "{}").unwrap();

        assert_eq!(
            resolve_resume("claude", &cwd, "id-pisado".into()),
            Some("id-real".into()),
            "el tile apunta a un id pisado, pero el único transcript del worktree es SU conversación"
        );

        std::fs::write(dir.join("otro.jsonl"), "{}").unwrap();
        assert_eq!(resolve_resume("claude", &cwd, "id-pisado".into()), None, "dos transcripts: no se adivina");

        // Fuera de un worktree de HyprDesk el rescate no aplica: una carpeta cualquiera con un
        // solo transcript no dice nada sobre este tile.
        let afuera = crate::home_dir().join("proyecto-suelto").to_string_lossy().to_string();
        let dir2 = claude_project_dir(&afuera);
        std::fs::create_dir_all(&dir2).unwrap();
        std::fs::write(dir2.join("solo.jsonl"), "{}").unwrap();
        assert_eq!(resolve_resume("claude", &afuera, "id-x".into()), None);
    }

    // El rol viaja por ARCHIVO en los tres motores. Cuando iba por la línea de comandos, el rol
    // compuesto (base + memoria + persona + skills) caminaba a 12-15 KB contra el techo de ~32.767
    // chars de CreateProcess: reventaba SOLO en Windows y SOLO con ciertos perfiles — o sea, con un
    // usuario adelante. Lo que este test fija no es un número, es que el argv NO CREZCA con el rol.
    #[test]
    fn un_rol_gigante_no_se_va_por_la_linea_de_comandos() {
        let _h = crate::workspace::tests::TempHome::new();
        res_dir_de_test();
        let cwd = crate::home_dir().join("proyecto").to_string_lossy().to_string();
        let persona = "Sos un agente con una persona interminable. ".repeat(1200); // ~50 KB
        let opts = AgentOpts { persona: Some(&persona), ..Default::default() };

        for engine in ["claude", "codex", "opencode"] {
            let spec = build_agent(engine, 0, "w1", "worker", &cwd, Some("r1"), None, None, &opts).unwrap();
            let largo: usize = spec.argv.iter().map(|a| a.len() + 1).sum();
            assert!(
                largo < 4096,
                "{engine}: el argv quedó en {largo} chars con un rol de {} — está viajando por ahí",
                persona.len()
            );
            assert!(
                !spec.argv.iter().any(|a| a.contains("interminable")),
                "{engine}: el texto del rol aparece en el argv"
            );
        }

        // Y el rol tiene que LLEGAR. Claude **no falla con un flag que no conoce** —lo ignora—, así
        // que un nombre mal escrito acá no da error: arranca un agente sin rol, genérico y mudo
        // sobre por qué. Por eso se fija el nombre exacto y que el archivo que apunta tenga el rol.
        let spec = build_agent("claude", 0, "w1", "worker", &cwd, Some("r1"), None, None, &opts).unwrap();
        let i = spec.argv.iter().position(|a| a == "--append-system-prompt-file").expect(
            "claude tiene que recibir el rol por --append-system-prompt-file \
             (--system-prompt-file NO: ese REEMPLAZA el prompt de fábrica en vez de sumarse)",
        );
        let escrito = std::fs::read_to_string(&spec.argv[i + 1]).expect("el archivo del rol existe");
        assert!(escrito.contains("interminable"), "el archivo que recibe claude no tiene el rol adentro");
    }

    // La degradación NO es silenciosa: resumed=false viaja al frontend y la tarea original entra
    // como prompt inicial (antes el worker revivía fresco Y mudo: welcome screen sin consigna).
    // Y el resume que HOY funciona sigue idéntico: resumed=true, sin task extra en el argv.
    #[test]
    fn la_degradacion_reinyecta_la_tarea_y_no_es_silenciosa() {
        let _h = crate::workspace::tests::TempHome::new();
        res_dir_de_test();
        let cwd = crate::home_dir().join("proyecto").to_string_lossy().to_string();
        let tarea = "armá la API".to_string();

        // resume pedido, transcript ausente → degrada: fresco, ruidoso y con su consigna
        let spec = build_agent(
            "claude", 0, "w1", "worker", &cwd, Some("r1"),
            Some("id-sin-transcript".into()), Some(&tarea), &AgentOpts::default(),
        ).unwrap();
        assert!(!spec.resumed, "degradó: el frontend tiene que enterarse");
        assert!(spec.argv.contains(&tarea), "la tarea original entra como prompt inicial");
        assert!(spec.argv.contains(&"--session-id".into()), "arranca fresco");
        assert!(!spec.argv.contains(&"--resume".into()));

        // resume pedido, transcript PRESENTE → el contrato de siempre, intacto
        let dir = claude_project_dir(&cwd);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("id-real.jsonl"), "{}").unwrap();
        let spec = build_agent(
            "claude", 0, "w1", "worker", &cwd, Some("r1"),
            Some("id-real".into()), Some(&tarea), &AgentOpts::default(),
        ).unwrap();
        assert!(spec.resumed);
        assert!(spec.argv.contains(&"--resume".into()));
        assert!(!spec.argv.contains(&tarea), "una conversación resumida ya tiene su tarea: no se duplica");
    }

    // `with_skills` ignora en silencio una skill que no existe (best-effort, para no tumbar el
    // lanzamiento). El precio era que un nombre mal escrito en un playbook lanzaba un worker sin
    // NADA y el router seguía creyendo que iba equipado. Los nombres muertos tienen que volver.
    #[test]
    fn una_skill_que_no_existe_se_reporta_en_vez_de_desaparecer() {
        // Un nombre inventado, un vacío y un duplicado del inventado: solo el inventado vuelve, y
        // una sola vez. El vacío no es una skill faltante — es ruido, y reportarlo sería una
        // falsa alarma que enseña al router a ignorar el aviso.
        let basura = "no-existe-esta-skill".to_string();
        let faltan = unknown_skills(&[basura.clone(), "   ".into(), basura.clone(), "No-Existe-Esta-Skill.md".into()]);
        assert_eq!(faltan, vec![basura.clone()], "el dedup es por stem: casing y .md son la misma skill");

        // Y las que SÍ existen nunca se reportan: si el aviso tuviera falsos positivos, un router
        // que lo lee dos veces mal deja de creerle. `list_skills` es la fuente de nombres válidos
        // que ve el router, así que es exactamente contra esa lista que hay que no equivocarse.
        let reales: Vec<String> = list_skills().into_iter().map(|s| s.name).collect();
        if !reales.is_empty() {
            assert!(unknown_skills(&reales).is_empty(), "ninguna skill listada puede figurar como faltante");
            // Reportar no cambia lo que se inyecta: la válida sigue entrando en el rol del worker.
            let rol = with_skills("ROL".into(), &[reales[0].clone(), basura], "worker");
            assert!(rol.contains(&format!("SKILL DE DOMINIO ({})", reales[0])), "la skill válida se sigue inyectando");
        }
    }
}
