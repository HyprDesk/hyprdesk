// control.rs — control server HTTP local (127.0.0.1) = el "hub" del túnel entre agentes.
//   POST /spawn_worker {prompt}  → crea un worker-tile vivo (emite "spawn-agent"), devuelve {workerId}
//   POST /message {to, from, text} → rutea el mensaje inyectándolo en el PTY del destino (pty_write)
// Cada agente (router / worker) corre un claude interactivo con este MCP conectado.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;

use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager};
use tiny_http::{Header, Method, Response, Server};

// CON QUÉ se lanzó un agente. Antes esto se quemaba en el system prompt y se descartaba: nadie
// podía ver la persona de un worker que había diseñado el router, y —peor— al reabrir el workspace
// el worker revivía con las opciones VACÍAS, o sea sin su rol. Ahora es un dato que viaja y se
// persiste, y por eso se puede inspeccionar y guardar como perfil.
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct AgentIdentity {
    #[serde(default)]
    pub name: Option<String>, // nombre pelado del agente (el title le agrega " · motor")
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub persona: Option<String>,
    #[serde(default)]
    pub task: Option<String>, // la consigna con la que lo lanzaron
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default, rename = "profileId")]
    pub profile_id: Option<String>, // de qué perfil es instancia, si vino de uno
    #[serde(default)]
    pub color: Option<String>,
}

impl AgentIdentity {
    pub fn opts(&self) -> crate::engines::AgentOpts<'_> {
        crate::engines::AgentOpts {
            model: self.model.as_deref(),
            effort: self.effort.as_deref(),
            persona: self.persona.as_deref(),
            skills: &self.skills,
            session: None, // solo el router lleva sesión (los workers no la usan)
        }
    }
}

// Info de un worker vivo (roster que el router consulta con list_workers para reutilizar en vez de crear).
#[derive(Clone, Serialize)]
pub struct WorkerInfo {
    pub id: String,
    pub engine: String,
    pub name: String,
    #[serde(rename = "routerId")]
    pub router_id: String,
    pub cwd: String, // cwd del agente (el worktree si aplica)
    #[serde(rename = "wsRoot")]
    pub ws_root: String, // carpeta del workspace (para el merge)
    pub branch: Option<String>, // rama del worktree, si el ws es git
    #[serde(default)]
    pub dead: bool, // el PTY murió: preservamos su worktree para review/merge/recuperación
    // Puerto propio para el dev server de este worker (ver `registrar_worker`).
    #[serde(rename = "devPort")]
    pub dev_port: u16,
    // La identidad (persona/skills/task) NO se guarda acá: viaja en el evento spawn-agent, el
    // frontend la persiste en el tile, y vuelve en worker_launch al revivirlo. Una copia en el
    // roster sería un dato muerto que se desincroniza.
}

// Perfil de agente (del workspace) que el router puede consultar (list_profiles) y usar al delegar.
#[derive(Clone, Serialize, Deserialize)]
pub struct ProfileInfo {
    pub id: String,
    pub name: String,
    pub engine: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub persona: String,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>, // skills de dominio fijas de este perfil (se inyectan al lanzarlo)
}

// Con qué workspace corre un router. `ws_key` = session_key(folder, session): con multi-sesión el
// cwd solo ya no identifica al workspace — dos sesiones de la misma carpeta comparten cwd pero son
// workspaces distintos, cada uno con su propio router.
#[derive(Clone, PartialEq)]
pub struct RouterInfo {
    pub cwd: String,    // carpeta real del workspace (donde nacen sus workers)
    pub ws_key: String, // identidad del workspace: session_key(folder, session)
}

// Registra un router evictando SOLO al router previo de SU MISMO workspace (mismo ws_key). Antes la
// eviction era por cwd: al abrir una segunda sesión de la misma carpeta, su router evictaba al de la
// primera — y esa sesión quedaba sin router en el hub (mensajes de sus workers sin destino).
pub fn register_router(map: &mut HashMap<String, RouterInfo>, id: &str, cwd: &str, ws_key: &str) {
    map.retain(|_, v| v.ws_key != ws_key);
    map.insert(id.to_string(), RouterInfo { cwd: cwd.to_string(), ws_key: ws_key.to_string() });
}

#[derive(Clone)]
pub struct ControlState {
    pub port: u16,
    // R3: hub por-workspace. Antes había singletons globales (router_id/active_cwd) que se pisaban
    // con varios workspaces vivos. Ahora un mapa router_id → info de su workspace: cada router lleva
    // su carpeta y su ws_key, y el destino "router" de un mensaje se resuelve vía el worker emisor.
    pub routers: Arc<Mutex<HashMap<String, RouterInfo>>>,
    pub workers: Arc<Mutex<HashMap<String, WorkerInfo>>>, // workers vivos (para list_workers)
    pub profiles: Arc<Mutex<HashMap<String, Vec<ProfileInfo>>>>, // perfiles por router_id (para list_profiles)
    pub questions: Arc<Mutex<HashMap<String, std::sync::mpsc::SyncSender<String>>>>, // ask_user pendientes
    // Agentes cuyo MCP ya completó el handshake = su túnel EXISTE y sus tools están en la mesa.
    // El servidor MCP nos lo avisa (POST /mcp_ready). Hasta que no llega esa señal, un worker no
    // puede reportar ni consultar: hablarle antes es hablarle a un agente sordo.
    pub tunnels: Arc<Mutex<std::collections::HashSet<String>>>,
    pub tunnel_waiters: Arc<Mutex<HashMap<String, std::sync::mpsc::SyncSender<()>>>>,
}

fn puerto_libre(p: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", p)).is_ok()
}

// Un worker recién creado (worktree + comando armado + ya inscripto en el roster).
pub struct SpawnedWorker {
    pub id: String,
    pub engine: String,
    pub title: String,
    pub cwd: String,
    pub branch: Option<String>,
    pub spec: crate::engines::LaunchSpec,
    pub identity: AgentIdentity,
}

// Título del tile. ÚNICA fuente: antes el router producía "nombre · motor" y el lanzado-desde-perfil
// el nombre pelado — el mismo perfil se veía distinto según quién lo había lanzado.
pub fn title_for(name: &Option<String>, engine: &str) -> String {
    match name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => format!("{n} · {engine}"),
        None => format!("worker · {engine}"),
    }
}

impl ControlState {
    // Espera a que EL TÚNEL DE ESE AGENTE exista (su MCP completó el handshake), hasta `timeout`.
    // Devuelve true si el túnel está vivo; false si se agotó la espera (el llamador decide seguir
    // igual — un agente sin túnel sirve para trabajar, solo que no puede reportar).
    //
    // Antes de esto había un `sleep(6s)` a ojo: una carrera contra el arranque del MCP que opencode
    // perdía, y sus workers arrancaban SIN las tools del túnel — mudos para toda la sesión.
    pub fn wait_for_tunnel(&self, agent: &str, timeout: std::time::Duration) -> bool {
        let (tx, rx) = std::sync::mpsc::sync_channel::<()>(1);
        self.tunnel_waiters.lock().unwrap().insert(agent.to_string(), tx);
        // Registrar el waiter ANTES de mirar el set: si el aviso llegó en el medio, /mcp_ready ya
        // metió al agente en `tunnels` y lo vemos acá. Sin este orden, el aviso se puede perder.
        let listo = self.tunnels.lock().unwrap().contains(agent) || rx.recv_timeout(timeout).is_ok();
        self.tunnel_waiters.lock().unwrap().remove(agent);
        listo
    }

    // Inscribe al worker en el roster y le reserva su puerto de dev server, TODO bajo el mismo
    // lock. El worktree aísla ARCHIVOS y nada más: dos workers corriendo `npm run dev` se pelean
    // por el 3000 y el segundo muere con EADDRINUSE — el modo de falla aparece justo cuando el
    // paralelismo funciona.
    //
    // Elegir y después insertar son DOS pasos, y entre ellos otro spawn concurrente elige el mismo
    // número: el router pide varios workers en la misma tanda de tool calls y cada request corre en
    // su hilo. Por eso la reserva vive acá adentro y no en un método aparte.
    //
    // El rango es fijo y fuera del efímero (el kernel reparte 32768+ como puerto de ORIGEN, así que
    // un puerto pedido con bind(:0) puede estar tomado para cuando el worker por fin levante su
    // server, minutos después de que se lo dimos). `dev_port` se conserva mientras el worker esté
    // en el roster: un worker muerto lo retiene a propósito, porque `unregister_worker` lo marca
    // `dead` pero no lo saca — su worktree sigue siendo revisable y puede revivir.
    pub(crate) fn registrar_worker(&self, mut info: WorkerInfo) -> u16 {
        const BASE: u16 = 3100;
        let mut map = self.workers.lock().unwrap();
        let tomados: std::collections::HashSet<u16> = map.values().map(|w| w.dev_port).collect();
        // `puerto_libre` descarta además lo que ya esté escuchando en la máquina del usuario: sus
        // propios servers no tienen por qué cederle el número a un agente.
        let port = (BASE..BASE + 512)
            .find(|p| !tomados.contains(p) && puerto_libre(*p))
            .unwrap_or(BASE);
        info.dev_port = port;
        map.insert(info.id.clone(), info);
        port
    }

    // Si hay UN solo router vivo, es ese. Con varios es ambiguo → None (el llamador decide).
    pub fn sole_router(&self) -> Option<String> {
        let map = self.routers.lock().unwrap();
        if map.len() == 1 { map.keys().next().cloned() } else { None }
    }

    // Crea un worker: worktree aislado si el ws es git, arma su comando y lo inscribe en el roster.
    // ÚNICA implementación — la usan tanto el comando Tauri (perfil lanzado por el usuario) como el
    // handler HTTP (worker spawneado por el router). Antes eran dos copias que podían divergir.
    pub fn spawn_worker(&self, engine: &str, ws_root: &str, router: &str, ident: AgentIdentity) -> Result<SpawnedWorker, String> {
        let id = uuid::Uuid::new_v4().to_string();
        // ws git → worktree/rama propia (aislamiento); si no → comparte la carpeta del workspace.
        let (cwd, branch) = match crate::worktree::create(ws_root, &id) {
            Some(wt) => (wt.path, Some(wt.branch)),
            None => (ws_root.to_string(), None),
        };
        let mut spec = crate::engines::build_agent(
            engine, self.port, &id, "worker", &cwd, Some(router), None,
            ident.task.as_deref(), &ident.opts(),
        )?;
        let title = title_for(&ident.name, engine);
        // Solo los WORKERS reciben puerto propio. El router trabaja en la carpeta real del usuario:
        // moverle el dev server del 3000 le cambiaría su flujo de siempre sin haberlo pedido.
        let port = self.registrar_worker(WorkerInfo {
            id: id.clone(), engine: engine.to_string(), name: title.clone(), router_id: router.to_string(),
            cwd: cwd.clone(), ws_root: ws_root.to_string(), branch: branch.clone(), dead: false,
            dev_port: 0,
        });
        spec.env.push(("PORT".into(), port.to_string()));
        Ok(SpawnedWorker { id, engine: engine.to_string(), title, cwd, branch, spec, identity: ident })
    }

    // Mergea la rama del worker a la principal. ÚNICA implementación (comando Tauri = botón del
    // usuario; handler HTTP = merge_worker del router). Un worker muerto ya integrado se limpia acá.
    pub fn merge(&self, id: &str) -> serde_json::Value {
        let info = self.workers.lock().unwrap().get(id).cloned();
        let Some(w) = info else {
            return json!({ "ok": false, "error": "no encuentro ese worker" });
        };
        let Some(branch) = w.branch.clone() else {
            return json!({ "ok": false, "error": "el worker no tiene worktree (workspace no-git o restaurado)" });
        };
        match crate::worktree::merge(&w.ws_root, &w.cwd, &branch) {
            Ok(_) => {
                if w.dead {
                    crate::worktree::remove(&w.ws_root, &w.cwd);
                    self.workers.lock().unwrap().remove(id);
                }
                json!({ "ok": true, "branch": branch })
            }
            Err(conflicts) => json!({ "ok": false, "branch": branch, "conflicts": conflicts }),
        }
    }
}

// El Enter va como keystroke SEPARADO tras una pausa: pegado al texto, claude lo trata como un
// "paste" y no lo envía. Es una constante de TIEMPO contra un TUI que dibuja — o sea, una perilla:
// si algún motor tarda más en estar listo para recibir, se sube acá.
const ENTER_DELAY: std::time::Duration = std::time::Duration::from_millis(350);

// Serializa TODA inyección. El mensaje son DOS escrituras (texto, y 350ms después el Enter) y en
// ese hueco entraba otra: dos workers que terminaban a la vez le escribían al MISMO PTY del router,
// sus textos quedaban pegados en un solo renglón, y el PRIMER Enter los enviaba como un mensaje
// único — el segundo reporte se perdía adentro del primero. El segundo Enter mandaba un renglón
// vacío. Nadie veía un error: el /message de los dos respondía ok. Aparecía justo cuando el
// paralelismo funcionaba (varios workers en worktrees terminando juntos), que es el caso que importa.
//
// ponytail: un solo lock global — serializa los mensajes a TODOS los agentes, no solo a un mismo
// destino. A 350ms cada uno, cinco reportes simultáneos son ~1.75s en el peor caso: barato al lado
// de perder uno. Si alguna vez molesta, un lock por destino.
static INJECT: Mutex<()> = Mutex::new(());

// Inyecta un mensaje en el PTY de un agente, como si lo tipeara el usuario. false si el PTY no
// existe (agente muerto) → el llamador NO finge éxito.
pub fn inject(app: &AppHandle, target: &str, text: &str) -> bool {
    let pty = app.state::<crate::PtyManager>();
    inject_serial(target, text, ENTER_DELAY, |id, data| pty.write(id, data))
}

// El ORDEN de las escrituras, separado del PTY para poder probarlo: texto → pausa → Enter, todo
// bajo el lock. Un panic en otro hilo no debe dejar el túnel trabado para siempre → into_inner().
fn inject_serial(target: &str, text: &str, delay: std::time::Duration, write: impl Fn(&str, &str) -> bool) -> bool {
    let clean = text.replace(['\n', '\r'], " ");
    let _guard = INJECT.lock().unwrap_or_else(|e| e.into_inner());
    if !write(target, &clean) {
        return false; // PTY muerto: ni siquiera mandamos el Enter suelto
    }
    thread::sleep(delay);
    write(target, "\r");
    true
}

#[derive(Serialize, Clone)]
struct SpawnAgentEvent {
    #[serde(rename = "agentId")]
    agent_id: String,
    engine: String,
    router: String, // id del router que lo spawneó (para asignar el worker a su workspace)
    title: String,
    cwd: String,
    argv: Vec<String>,
    env: Vec<(String, String)>,
    #[serde(rename = "injectTask")]
    inject_task: Option<String>,
    capture: bool,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    branch: Option<String>, // rama del worktree (para el badge)
    // Con qué se lanzó (persona/skills/modelo/task): el frontend lo persiste, lo muestra en el
    // detalle del agente, y lo devuelve al revivirlo. Antes nada de esto cruzaba al frontend.
    #[serde(flatten)]
    identity: AgentIdentity,
}

#[derive(Deserialize)]
struct SpawnBody {
    prompt: String,
    #[serde(default)]
    engine: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    profile: Option<String>, // id o nombre de un perfil del workspace (opcional)
    #[serde(default)]
    router: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    skills: Option<Vec<String>>, // skills de dominio a inyectar en el worker (opt-in)
    // El router puede DISEÑAR el agente, no solo darle una tarea: si no usa un perfil existente,
    // puede definirle persona/modelo/effort. Antes solo podía elegir motor y nombre → los agentes
    // que creaba el router no tenían personalidad propia.
    #[serde(default)]
    persona: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
}

#[derive(Deserialize)]
struct MessageBody {
    to: String,
    from: String,
    text: String,
}

pub fn start(app: AppHandle) -> ControlState {
    let server = Server::http("127.0.0.1:0").expect("no pude iniciar el control server");
    let port = server
        .server_addr()
        .to_ip()
        .map(|a| a.port())
        .expect("el control server no expuso puerto IP");
    // Publicamos el túnel a disco para que una terminal ABIERTA A MANO (fuera de la app) pueda
    // conectarse como router si el usuario quiere: el MCP lo lee como fallback cuando no tiene las
    // env del agente. El token ya vive en disco en los configs por-agente de temp (ver
    // engines::claude_mcp_config), así que esto NO amplía la exposición. Se reescribe en cada
    // arranque porque el puerto es nuevo.
    let tunnel = crate::home_dir().join("HyprDesk").join("tunnel.json");
    if let Some(dir) = tunnel.parent() { let _ = std::fs::create_dir_all(dir); }
    let _ = std::fs::write(&tunnel, serde_json::json!({ "port": port, "token": token() }).to_string());
    let state = ControlState {
        port,
        routers: Arc::new(Mutex::new(HashMap::new())),
        workers: Arc::new(Mutex::new(HashMap::new())),
        profiles: Arc::new(Mutex::new(HashMap::new())),
        questions: Arc::new(Mutex::new(HashMap::new())),
        tunnels: Arc::new(Mutex::new(std::collections::HashSet::new())),
        tunnel_waiters: Arc::new(Mutex::new(HashMap::new())),
    };
    let state_srv = state.clone();
    thread::spawn(move || {
        for req in server.incoming_requests() {
            let app = app.clone();
            let state = state_srv.clone();
            thread::spawn(move || handle_request(req, app, state));
        }
    });

    state
}

fn read_body(req: &mut tiny_http::Request) -> String {
    let mut body = String::new();
    let _ = std::io::Read::read_to_string(req.as_reader(), &mut body);
    body
}

fn json_response(body: String) -> Response<std::io::Cursor<Vec<u8>>> {
    let header = Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).unwrap();
    Response::from_string(body).with_header(header)
}

// Secreto compartido entre la app y los MCP de sus agentes. Se genera una vez por proceso y viaja
// a cada agente por env (HYPRDESK_TOKEN, ver engines::mcp_env) — nunca sale de la máquina.
//
// Sin esto, el control server no tenía NINGUNA autenticación: escuchaba en 127.0.0.1 con un puerto
// efímero y su única defensa era que nadie supiera el puerto. Cualquier página web —incluida una
// abierta en el propio tile navegador de HyprDesk— podía barrer el localhost y disparar un
// POST /spawn_worker: el navegador no la deja LEER la respuesta, pero el POST se EJECUTA igual. Y un
// worker arranca con los permisos bypasseados a propósito. O sea: ejecución de código, servida por
// una pestaña. Ahora toda ruta exige el token en un header propio, que además fuerza el preflight
// CORS que el navegador no puede pasar (no contestamos OPTIONS) — dos cerraduras, no una.
static TOKEN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
pub fn token() -> &'static str {
    TOKEN.get_or_init(|| uuid::Uuid::new_v4().to_string())
}

const TOKEN_HEADER: &str = "x-hyprdesk-token";

fn autorizado(req: &tiny_http::Request) -> bool {
    req.headers().iter().any(|h| {
        h.field.equiv(TOKEN_HEADER) && h.value.as_str() == token()
    })
}

fn handle_request(mut req: tiny_http::Request, app: AppHandle, state: ControlState) {
    if !autorizado(&req) {
        let _ = req.respond(Response::from_string("forbidden").with_status_code(403));
        return;
    }
    let routers = &state.routers;
    let workers = &state.workers;
    let profiles = &state.profiles;
    let questions = &state.questions;
    let url = req.url().to_string();
    if req.method() != &Method::Post {
        let _ = req.respond(Response::from_string("not found").with_status_code(404));
        return;
    }

    match url.as_str() {
        // El MCP de un agente completó el handshake → su túnel EXISTE. Es la señal que espera
        // pty_spawn para recién ahí inyectarle la tarea a un worker (ver ControlState::wait_for_tunnel).
        "/mcp_ready" => {
            let body = read_body(&mut req);
            let v = serde_json::from_str::<serde_json::Value>(&body).unwrap_or(json!({}));
            let agent = v.get("agent").and_then(|a| a.as_str()).unwrap_or("").to_string();
            if !agent.is_empty() {
                state.tunnels.lock().unwrap().insert(agent.clone());
                // Insertar en `tunnels` ANTES de avisar: si el que espera se despierta primero, igual
                // encuentra la marca. El send falla si nadie espera (agente sin tarea) — es normal.
                if let Some(tx) = state.tunnel_waiters.lock().unwrap().get(&agent) {
                    let _ = tx.try_send(());
                }
                let _ = app.emit("mcp-ready", agent);
            }
            let _ = req.respond(json_response(json!({ "ok": true }).to_string()));
        }
        "/list_workers" => {
            let body = read_body(&mut req);
            let router = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v.get("router").and_then(|r| r.as_str()).map(String::from))
                .unwrap_or_default();
            let list: Vec<WorkerInfo> = workers
                .lock()
                .unwrap()
                .values()
                .filter(|w| router.is_empty() || w.router_id == router)
                .cloned()
                .collect();
            let _ = req.respond(json_response(serde_json::to_string(&list).unwrap_or_else(|_| "[]".into())));
        }
        "/merge_worker" => {
            let body = read_body(&mut req);
            let wid = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v.get("worker_id").and_then(|r| r.as_str()).map(String::from))
                .unwrap_or_default();
            let result = state.merge(&wid);
            let _ = app.emit("merge-result", result.clone());
            let _ = req.respond(json_response(result.to_string()));
        }
        "/review_worker" => {
            let body = read_body(&mut req);
            let wid = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v.get("worker_id").and_then(|r| r.as_str()).map(String::from))
                .unwrap_or_default();
            let info = workers.lock().unwrap().get(&wid).cloned();
            let result = match info {
                Some(w) if w.branch.is_some() => {
                    let branch = w.branch.clone().unwrap();
                    match crate::worktree::review(&w.ws_root, &w.cwd, &branch) {
                        Some((stat, diff)) => json!({ "ok": true, "branch": branch, "stat": stat, "diff": diff }),
                        None => json!({ "ok": false, "error": "no pude generar el diff de la rama" }),
                    }
                }
                // sin worktree (no-git): el worker escribió directo en la carpeta; no hay rama que revisar
                Some(_) => json!({ "ok": false, "error": "el worker no tiene worktree (no es repo git); revisá los archivos directo" }),
                None => json!({ "ok": false, "error": "no encuentro ese worker" }),
            };
            let _ = req.respond(json_response(result.to_string()));
        }
        "/review_file" => {
            let body = read_body(&mut req);
            let parsed = serde_json::from_str::<serde_json::Value>(&body).ok();
            let wid = parsed
                .as_ref()
                .and_then(|v| v.get("worker_id").and_then(|r| r.as_str()).map(String::from))
                .unwrap_or_default();
            let file = parsed
                .as_ref()
                .and_then(|v| v.get("file").and_then(|r| r.as_str()).map(String::from))
                .unwrap_or_default();
            let info = workers.lock().unwrap().get(&wid).cloned();
            let result = match info {
                Some(w) if w.branch.is_some() => {
                    let branch = w.branch.clone().unwrap();
                    match crate::worktree::review_file(&w.ws_root, &w.cwd, &branch, &file) {
                        Some(diff) => json!({ "ok": true, "branch": branch, "file": file, "diff": diff }),
                        None => json!({ "ok": false, "error": "no pude generar el diff del archivo" }),
                    }
                }
                Some(_) => json!({ "ok": false, "error": "el worker no tiene worktree (no es repo git); revisá los archivos directo" }),
                None => json!({ "ok": false, "error": "no encuentro ese worker" }),
            };
            let _ = req.respond(json_response(result.to_string()));
        }
        "/list_skills" => {
            // skills de dominio disponibles para que el router las elija al delegar (Ponytail no va acá)
            let _ = req.respond(json_response(json!({ "skills": crate::engines::list_skills() }).to_string()));
        }
        "/list_playbooks" => {
            // playbooks de orquestación (solo el router los ve; el worker no tiene la tool)
            let _ = req.respond(json_response(json!({ "playbooks": crate::engines::list_playbooks() }).to_string()));
        }
        "/load_playbook" => {
            let body = read_body(&mut req);
            let name = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v.get("name").and_then(|n| n.as_str()).map(String::from))
                .unwrap_or_default();
            // Un playbook que no existe DEBE ser un error explícito, no un texto vacío: la ausencia
            // silenciosa se lee como aprobación, y el router planifica creyendo que un playbook lo
            // respaldó. Devolvemos también los válidos para que corrija en el acto.
            let result = match crate::engines::read_playbook(&name) {
                Some(text) => json!({ "ok": true, "name": name, "text": text }),
                None => json!({
                    "ok": false,
                    "error": format!("no existe el playbook \"{name}\""),
                    "available": crate::engines::list_playbooks().iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
                }),
            };
            let _ = req.respond(json_response(result.to_string()));
        }
        "/spawn_worker" => {
            let body = read_body(&mut req);
            let parsed = match serde_json::from_str::<SpawnBody>(&body) {
                Ok(b) => b,
                Err(_) => { let _ = req.respond(Response::from_string("bad json").with_status_code(400)); return; }
            };
            // El router que spawnea manda su id y el cwd de SU workspace (R3). Fallback si no
            // vino el id: si hay UN solo router vivo, es ese; si no, "router".
            let router = parsed
                .router
                .clone()
                .filter(|r| !r.is_empty())
                .or_else(|| state.sole_router())
                .unwrap_or_else(|| "router".into());
            // Si el router pidió un PERFIL (por id o nombre), lo resolvemos → motor/modelo/effort/persona/color.
            let profile = parsed.profile.as_ref().and_then(|pid| {
                profiles.lock().unwrap().get(&router).and_then(|list| {
                    list.iter()
                        .find(|p| p.id == *pid || p.name.eq_ignore_ascii_case(pid))
                        .cloned()
                })
            });
            let engine = profile
                .as_ref()
                .map(|p| p.engine.clone())
                .or(parsed.engine.clone())
                .unwrap_or_else(|| "claude".into());
            // ws_root = cwd que mandó el router; fallback al cwd registrado de ESE router (R3,
            // por-workspace, no un global); último recurso, el home.
            let ws_root = parsed
                .cwd
                .clone()
                .filter(|c| !c.is_empty())
                .or_else(|| routers.lock().unwrap().get(&router).map(|r| r.cwd.clone()))
                .unwrap_or_else(|| crate::home_dir().to_string_lossy().into_owned());
            // Skills de dominio para este worker: las fijas del perfil (si usó uno) + las que el
            // router pidió en el spawn. Ponytail y las default-on se agregan solas en engines.
            let mut skills = profile.as_ref().map(|p| p.skills.clone()).unwrap_or_default();
            skills.extend(parsed.skills.clone().unwrap_or_default());
            // Las que no existen viajan de vuelta al router. `with_skills` las ignora en silencio
            // (best-effort a propósito), así que sin esto un nombre mal escrito en un playbook
            // lanzaba un worker sin NADA y el router seguía convencido de que iba equipado.
            let desconocidas = crate::engines::unknown_skills(&skills);
            // El perfil manda cuando lo hay (es la plantilla que definió el usuario); si no, vale lo
            // que el router haya diseñado en el spawn.
            let ident = AgentIdentity {
                name: profile.as_ref().map(|p| p.name.clone()).or_else(|| parsed.name.clone()),
                model: profile.as_ref().and_then(|p| p.model.clone()).or_else(|| parsed.model.clone()),
                effort: profile.as_ref().and_then(|p| p.effort.clone()).or_else(|| parsed.effort.clone()),
                persona: profile.as_ref().map(|p| p.persona.clone()).or_else(|| parsed.persona.clone()),
                task: Some(parsed.prompt.clone()),
                skills,
                profile_id: profile.as_ref().map(|p| p.id.clone()),
                color: profile.as_ref().and_then(|p| p.color.clone()),
            };
            match state.spawn_worker(&engine, &ws_root, &router, ident) {
                Ok(w) => {
                    let _ = app.emit(
                        "spawn-agent",
                        SpawnAgentEvent {
                            agent_id: w.id.clone(),
                            title: w.title,
                            engine: w.engine,
                            router,
                            cwd: w.cwd,
                            argv: w.spec.argv,
                            env: w.spec.env,
                            inject_task: w.spec.inject_task,
                            capture: w.spec.capture,
                            session_id: w.spec.session_id,
                            branch: w.branch,
                            identity: w.identity,
                        },
                    );
                    let _ = req.respond(json_response(
                        json!({ "workerId": w.id, "unknownSkills": desconocidas }).to_string(),
                    ));
                }
                Err(e) => {
                    let _ = app.emit("tunnel-error", format!("El router no pudo crear un worker: {e}"));
                    let _ = req.respond(Response::from_string(e).with_status_code(500));
                }
            }
        }
        "/list_profiles" => {
            let body = read_body(&mut req);
            let router = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v.get("router").and_then(|r| r.as_str()).map(String::from))
                .unwrap_or_default();
            let list: Vec<serde_json::Value> = profiles
                .lock()
                .unwrap()
                .get(&router)
                .map(|ps| {
                    ps.iter()
                        .map(|p| {
                            // desc corta (no mandamos la persona completa)
                            let desc: String = p.persona.chars().take(180).collect();
                            json!({ "id": p.id, "name": p.name, "engine": p.engine, "model": p.model, "effort": p.effort, "desc": desc })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let _ = req.respond(json_response(serde_json::to_string(&list).unwrap_or_else(|_| "[]".into())));
        }
        "/ask_user" => {
            let body = read_body(&mut req);
            let v = serde_json::from_str::<serde_json::Value>(&body).unwrap_or(json!({}));
            let question = v.get("question").and_then(|q| q.as_str()).unwrap_or("").to_string();
            let from = v.get("from").and_then(|f| f.as_str()).unwrap_or("router").to_string();
            let qid = uuid::Uuid::new_v4().to_string();
            let (tx, rx) = std::sync::mpsc::sync_channel::<String>(1);
            questions.lock().unwrap().insert(qid.clone(), tx);
            let _ = app.emit("ask-user", json!({ "questionId": qid, "question": question, "router": from }));
            // bloquea hasta que el usuario responda (o timeout 5 min).
            let answer = rx
                .recv_timeout(std::time::Duration::from_secs(300))
                .unwrap_or_else(|_| "(el usuario no respondió)".into());
            questions.lock().unwrap().remove(&qid);
            let _ = req.respond(json_response(json!({ "answer": answer }).to_string()));
        }
        "/save_memory" => {
            let body = read_body(&mut req);
            let v = serde_json::from_str::<serde_json::Value>(&body).unwrap_or(json!({}));
            let cwd = v.get("cwd").and_then(|c| c.as_str()).unwrap_or("").to_string();
            let content = v.get("content").and_then(|c| c.as_str()).unwrap_or("").to_string();
            // `session` viaja en el body (el MCP la manda desde HYPRDESK_SESSION) pero HOY se
            // ignora al derivar el path: la memoria es POR CARPETA, compartida entre sesiones
            // (decisión del usuario — ver memory.rs). Si algún día se quiere memoria por sesión,
            // este es el switch: pasarla a memory::write.
            let _session = v.get("session").and_then(|s| s.as_str()).unwrap_or("");
            let result = if cwd.is_empty() {
                json!({ "ok": false, "error": "sin cwd" })
            } else {
                match crate::memory::write(&cwd, &content) {
                    Ok(_) => json!({ "ok": true }),
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            };
            let _ = req.respond(json_response(result.to_string()));
        }
        "/message" => {
            let body = read_body(&mut req);
            let msg = match serde_json::from_str::<MessageBody>(&body) {
                Ok(m) => m,
                Err(_) => { let _ = req.respond(Response::from_string("bad json").with_status_code(400)); return; }
            };
            // Resolver el pty destino. "router" es ambiguo con varios workspaces (R3): lo resolvemos
            // vía el worker EMISOR → su router_id (workspace-correcto). Si el emisor no es un worker
            // conocido, caemos a: el único router vivo, si hay uno solo. Si no, el id tal cual.
            let target = if msg.to == "router" {
                workers.lock().unwrap().get(&msg.from).map(|w| w.router_id.clone())
                    .or_else(|| state.sole_router())
            } else {
                Some(msg.to.clone())
            };
            // Entrega = escribir en el PTY destino. Si el PTY no existe (agente muerto), `inject`
            // devuelve false → NO fingimos éxito: le devolvemos el fallo al emisor (R1: acks reales).
            let delivered = match &target {
                Some(target) => {
                    let wrote = inject(&app, target, &format!("Mensaje de {}: {}", msg.from, msg.text));
                    if wrote {
                        // avisar al frontend para que el tile destino "parpadee" (notificación)
                        let _ = app.emit("tile-activity", target.clone());
                    }
                    wrote
                }
                None => false,
            };
            if delivered {
                let _ = req.respond(json_response(json!({ "ok": true }).to_string()));
            } else {
                // dead-letter: avisar al usuario y devolver error al agente emisor.
                let _ = app.emit(
                    "tunnel-error",
                    format!("No se pudo entregar un mensaje a \"{}\" (el agente no está vivo).", msg.to),
                );
                let _ = req.respond(json_response(
                    json!({ "ok": false, "error": "destino no disponible (el agente pudo haber terminado su proceso)" }).to_string(),
                ));
            }
        }
        // ── El agente mira lo que construyó ────────────────────────────────────────────────────
        // Sin estas tres, un worker que quiere VER su página se instala Playwright por su cuenta:
        // de ahí salieron los cuatro chrome-headless-shell que quedaron pidiendo frames WebGL a
        // 60fps durante horas. El tile ya existía; lo que faltaba era que el agente lo alcanzara.
        "/open_url" => {
            let body = read_body(&mut req);
            let v = serde_json::from_str::<serde_json::Value>(&body).unwrap_or(json!({}));
            let agent = v.get("agent").and_then(|a| a.as_str()).unwrap_or("").to_string();
            let url = v.get("url").and_then(|u| u.as_str()).unwrap_or("").trim().to_string();
            // El tile se abre en la sesión del ROUTER del que pide: un worker no tiene workspace
            // propio, vive en el de su router. Un router pide para sí mismo.
            let router = if routers.lock().unwrap().contains_key(&agent) { Some(agent.clone()) } else { None }
                .or_else(|| workers.lock().unwrap().get(&agent).map(|w| w.router_id.clone()))
                .or_else(|| state.sole_router());
            let result = match router {
                _ if url.is_empty() => json!({ "ok": false, "error": "url vacía" }),
                None => json!({ "ok": false, "error": "no encuentro el workspace de ese agente" }),
                // El tile lo monta el FRONTEND al recibir el evento, así que esperar a que la
                // webview exista es parte del contrato de open_url. Si nunca aparece es que el
                // workspace ya tiene sus 9 tiles, o que ese agente no es de esa sesión.
                Some(router) => match crate::browser::abrir(&app, &agent, &router, &url, std::time::Duration::from_secs(20)) {
                    Ok(page) => json!({ "ok": true, "page": page }),
                    Err(e) => json!({ "ok": false, "error": e }),
                },
            };
            let _ = req.respond(json_response(result.to_string()));
        }
        "/read_page" => {
            let body = read_body(&mut req);
            let v = serde_json::from_str::<serde_json::Value>(&body).unwrap_or(json!({}));
            let agent = v.get("agent").and_then(|a| a.as_str()).unwrap_or("").to_string();
            let selector = v.get("selector").and_then(|s| s.as_str());
            let result = crate::browser::leer(&app, &agent, selector)
                .unwrap_or_else(|e| json!({ "ok": false, "error": e }));
            let _ = req.respond(json_response(result.to_string()));
        }
        "/screenshot" => {
            let body = read_body(&mut req);
            let v = serde_json::from_str::<serde_json::Value>(&body).unwrap_or(json!({}));
            let agent = v.get("agent").and_then(|a| a.as_str()).unwrap_or("").to_string();
            // El PNG va a disco y la tool devuelve la RUTA: los agentes leen rutas de imágenes (es
            // lo mismo que hace paste_clipboard con una imagen del portapapeles), y mandarle el
            // base64 por el túnel le comería el contexto que justamente queremos ahorrarle.
            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            // El id va en el NOMBRE del archivo, y no siempre es un uuid nuestro: una terminal
            // abierta a mano define su HYPRDESK_AGENT_ID a lo que quiera (ese es el fallback por
            // tunnel.json). Un id con `..` escribiría fuera de HyprDesk sin que nadie lo note.
            let limpio: String = agent.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
            let destino = crate::home_dir().join("HyprDesk").join("shots").join(format!("{limpio}-{ms}.png"));
            let result = match crate::browser::capturar(&app, &agent, destino.clone(), std::time::Duration::from_secs(20)) {
                Ok(()) => json!({ "ok": true, "path": destino.to_string_lossy() }),
                Err(e) => json!({ "ok": false, "error": e }),
            };
            let _ = req.respond(json_response(result.to_string()));
        }
        _ => { let _ = req.respond(Response::from_string("not found").with_status_code(404)); }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn estado() -> ControlState {
        ControlState {
            port: 0,
            routers: Arc::new(Mutex::new(HashMap::new())),
            workers: Arc::new(Mutex::new(HashMap::new())),
            profiles: Arc::new(Mutex::new(HashMap::new())),
            questions: Arc::new(Mutex::new(HashMap::new())),
            tunnels: Arc::new(Mutex::new(std::collections::HashSet::new())),
            tunnel_waiters: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    // Los tres tests de puertos reparten desde el MISMO rango fijo (3100+) sobre la máquina real, y
    // en paralelo se pisan: uno comprueba que 3100 está libre, otro se lo bindea en el medio, y el
    // primero revienta con AddrInUse. Fallaba ~2 de cada 5 corridas bajo carga — o sea, en CI.
    // Se serializan entre ellos; con el resto de la suite no compiten por nada.
    static PUERTOS: Mutex<()> = Mutex::new(());

    fn worker(id: &str, dev_port: u16) -> WorkerInfo {
        WorkerInfo {
            id: id.into(), engine: "claude".into(), name: id.into(), router_id: "r1".into(),
            cwd: "/tmp".into(), ws_root: "/tmp".into(), branch: None, dead: false, dev_port,
        }
    }

    // El worktree aísla archivos, no puertos: dos workers con `npm run dev` se peleaban por el 3000
    // y el segundo moría con EADDRINUSE. Cada worker tiene que salir con un puerto propio Y usable.
    #[test]
    fn cada_worker_recibe_un_puerto_propio_y_usable() {
        let _serial = PUERTOS.lock().unwrap_or_else(|e| e.into_inner());
        let st = estado();
        let mut vistos = std::collections::HashSet::new();

        for i in 0..5 {
            let p = st.registrar_worker(worker(&format!("w{i}"), 0));
            assert!(vistos.insert(p), "el puerto {p} se repartió dos veces");
            assert!(p >= 3100, "fuera del rango efímero: uno pedido con bind(:0) puede estar tomado \
                                para cuando el worker levante su server");
            // Libre de verdad en el momento de entregarlo.
            std::net::TcpListener::bind(("127.0.0.1", p)).expect("el puerto entregado tiene que ser bindeable");
        }
        assert_eq!(st.workers.lock().unwrap().len(), 5, "registrar también inscribe: es un solo paso");
    }

    // La exclusión tiene que venir del roster, no de la suerte: si el puerto de un worker vivo se
    // pudiera repartir de nuevo, el segundo moriría con EADDRINUSE — el bug original.
    #[test]
    fn un_puerto_de_un_worker_vivo_no_se_reparte_de_nuevo() {
        let _serial = PUERTOS.lock().unwrap_or_else(|e| e.into_inner());
        let st = estado();
        let ocupado = st.registrar_worker(worker("vivo", 0));

        // Un socket abierto en el puerto siguiente: el reparto tiene que saltearlo también, porque
        // el usuario puede tener sus propios servers andando.
        let suyo = std::net::TcpListener::bind(("127.0.0.1", ocupado + 1)).ok();

        for i in 0..3 {
            let p = st.registrar_worker(worker(&format!("w{i}"), 0));
            assert_ne!(p, ocupado, "el puerto de un worker vivo no se reparte");
            if suyo.is_some() {
                assert_ne!(p, ocupado + 1, "un puerto que ya está escuchando tampoco se reparte");
            }
        }
    }

    // Dos spawns concurrentes son el caso real: el router pide varios workers en la misma tanda de
    // tool calls y cada request corre en su hilo. Elegir y después insertar, en dos pasos, les da
    // el mismo número — por eso reserva e inscripción viven bajo el mismo lock.
    #[test]
    fn spawns_concurrentes_no_se_llevan_el_mismo_puerto() {
        let _serial = PUERTOS.lock().unwrap_or_else(|e| e.into_inner());
        let st = estado();
        let hilos: Vec<_> = (0..4)
            .map(|i| {
                let st = st.clone();
                std::thread::spawn(move || st.registrar_worker(worker(&format!("w{i}"), 0)))
            })
            .collect();
        let puertos: Vec<u16> = hilos.into_iter().map(|h| h.join().unwrap()).collect();

        let unicos: std::collections::HashSet<u16> = puertos.iter().copied().collect();
        assert_eq!(unicos.len(), puertos.len(), "puertos repetidos entre spawns concurrentes: {puertos:?}");
    }

    // Con multi-sesión, dos sesiones de la MISMA carpeta tienen dos routers con el MISMO cwd.
    // La eviction era por cwd: abrir la sesión B echaba del hub al router de la A, y los workers
    // de A se quedaban reportando a un destino que ya no existía. La identidad es ws_key, no cwd.
    #[test]
    fn el_router_de_una_sesion_no_evicta_al_de_otra_sesion_de_la_misma_carpeta() {
        let mut map = HashMap::new();
        let key_a = crate::paths::session_key("C:/proj", ""); // sesión default
        let key_b = crate::paths::session_key("C:/proj", "b1b1b1b1"); // otra sesión, misma carpeta

        register_router(&mut map, "router-a", "C:/proj", &key_a);
        register_router(&mut map, "router-b", "C:/proj", &key_b);
        assert_eq!(map.len(), 2, "misma carpeta, distinta sesión: los dos routers conviven");

        // Relanzar el router de la sesión A (reopen/resume) evicta SOLO al viejo de A.
        register_router(&mut map, "router-a2", "C:/proj", &key_a);
        assert!(!map.contains_key("router-a"), "el previo de SU workspace sí se evicta");
        assert!(map.contains_key("router-b"), "el de la otra sesión no se toca");
        assert!(map.contains_key("router-a2"));
        assert_eq!(map.len(), 2, "el mapa no crece sin límite por relanzamientos");
    }

    // El aviso llega MIENTRAS esperamos: el caso normal.
    #[test]
    fn esperar_el_tunel_se_destraba_cuando_el_mcp_avisa() {
        let s = estado();
        let s2 = s.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            s2.tunnels.lock().unwrap().insert("w1".into());
            if let Some(tx) = s2.tunnel_waiters.lock().unwrap().get("w1") { let _ = tx.try_send(()); }
        });
        assert!(s.wait_for_tunnel("w1", Duration::from_secs(3)));
    }

    // LA CARRERA: el MCP avisó ANTES de que nadie esperara. El aviso no se puede perder — si se
    // pierde, el worker se queda esperando 30s y arranca mudo, que es el bug que estamos matando.
    #[test]
    fn un_aviso_que_llego_antes_no_se_pierde() {
        let s = estado();
        s.tunnels.lock().unwrap().insert("w1".into()); // avisó antes de que llamáramos a esperar
        assert!(s.wait_for_tunnel("w1", Duration::from_millis(50)), "el aviso previo tiene que valer");
    }

    // Nadie avisa nunca (agente sin MCP): no colgamos para siempre, devolvemos false y el llamador
    // le da la tarea igual — un worker sin túnel trabaja, solo que no puede reportar.
    #[test]
    fn si_el_tunel_no_levanta_no_esperamos_para_siempre() {
        let s = estado();
        assert!(!s.wait_for_tunnel("fantasma", Duration::from_millis(80)));
        assert!(s.tunnel_waiters.lock().unwrap().is_empty(), "el waiter se limpia al salir");
    }

    // El frontend persiste la identidad y se la devuelve al backend al revivir al agente. Si alguien
    // renombra un campo de un lado, el agente revive SIN persona y NADIE se entera: no hay error, el
    // worker simplemente vuelve genérico. Es la peor forma de fallar, y es la que ya pasó una vez.
    #[test]
    fn la_identidad_sobrevive_la_ida_y_vuelta_con_el_frontend() {
        let del_frontend = r#"{"name":"backend","persona":"Sos el backend","skills":["backend"],"profileId":"p1","task":"hacé la API"}"#;
        let id: AgentIdentity = serde_json::from_str(del_frontend).unwrap();
        assert_eq!(id.name.as_deref(), Some("backend"));
        assert_eq!(id.persona.as_deref(), Some("Sos el backend"));
        assert_eq!(id.profile_id.as_deref(), Some("p1"), "profileId ↔ profile_id: el rename de serde");
        assert_eq!(id.skills, ["backend"]);

        // …y las opciones que se le inyectan al motor salen de ahí (antes acá iba un default vacío).
        let opts = id.opts();
        assert_eq!(opts.persona, Some("Sos el backend"));
        assert_eq!(opts.skills, ["backend"]);

        // De vuelta al frontend, con las MISMAS claves.
        let al_frontend = serde_json::to_value(&id).unwrap();
        assert_eq!(al_frontend["profileId"], "p1");
        assert_eq!(al_frontend["persona"], "Sos el backend");
    }

    // DOS WORKERS REPORTANDO A LA VEZ al mismo router. Un mensaje son dos escrituras (el texto, y
    // 350ms después el Enter). Sin serializar, los textos de los dos se pegaban en el MISMO renglón
    // del PTY del router y el primer Enter los mandaba GLUED como un mensaje solo: el segundo reporte
    // se perdía adentro del primero, y el /message de ambos respondía ok. Silencioso, y aparecía
    // justo cuando el paralelismo funcionaba.
    #[test]
    fn dos_mensajes_a_la_vez_no_se_pisan_en_el_mismo_pty() {
        let escrito: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let hilos: Vec<_> = ["worker-1", "worker-2"]
            .iter()
            .map(|msg| {
                let escrito = escrito.clone();
                let msg = msg.to_string();
                std::thread::spawn(move || {
                    inject_serial("router", &msg, Duration::from_millis(30), |_, data| {
                        escrito.lock().unwrap().push(data.to_string());
                        true
                    })
                })
            })
            .collect();
        for h in hilos {
            assert!(h.join().unwrap());
        }

        let log = escrito.lock().unwrap();
        assert_eq!(log.len(), 4, "dos textos y dos Enters");
        // La única forma correcta es texto,Enter,texto,Enter. La del bug era texto,texto,Enter,Enter.
        assert_eq!(log[1], "\r", "el Enter del primero va ANTES del texto del segundo");
        assert_eq!(log[3], "\r");
        assert_ne!(log[0], log[2], "los dos mensajes llegaron enteros, no fundidos en uno");
    }

    // Un PTY muerto no se lleva un Enter suelto: sin el guard, el agente destino (o peor, el que
    // reusara ese id) comía un submit vacío.
    #[test]
    fn a_un_pty_muerto_no_le_mandamos_el_enter() {
        let escrituras = Arc::new(Mutex::new(0));
        let e = escrituras.clone();
        let ok = inject_serial("fantasma", "hola", Duration::ZERO, move |_, _| {
            *e.lock().unwrap() += 1;
            false // el PTY no existe
        });
        assert!(!ok, "no fingimos éxito con un agente muerto");
        assert_eq!(*escrituras.lock().unwrap(), 1, "un intento, y nada más — ni el Enter");
    }

    // El salto de línea de un reporte multilínea NO puede viajar crudo: cada \n es un Enter, y el
    // agente manda el mensaje por la mitad.
    #[test]
    fn un_reporte_multilinea_no_se_envia_solo_a_la_mitad() {
        let escrito = Arc::new(Mutex::new(Vec::new()));
        let e = escrito.clone();
        inject_serial("router", "linea 1\nlinea 2\r\nlinea 3", Duration::ZERO, move |_, d| {
            e.lock().unwrap().push(d.to_string());
            true
        });
        let log = escrito.lock().unwrap();
        assert!(!log[0].contains('\n') && !log[0].contains('\r'), "el texto va aplanado");
        assert_eq!(log[1], "\r", "el ÚNICO Enter es el que mandamos nosotros, al final");
    }

    // Un agente sin identidad (worker viejo, guardado antes de este cambio) tiene que seguir
    // levantando: campos ausentes → default, no un error de deserialización.
    #[test]
    fn un_agente_sin_identidad_no_rompe() {
        let id: AgentIdentity = serde_json::from_str("{}").unwrap();
        assert!(id.persona.is_none() && id.skills.is_empty());
    }

    // Los dos caminos de spawn (el router y el perfil que lanza el usuario) tienen que dar el MISMO
    // título. Antes divergían: el mismo perfil se veía "backend · claude" o "backend" según quién lo
    // había lanzado.
    #[test]
    fn el_titulo_no_depende_de_quien_lanzo_al_agente() {
        assert_eq!(title_for(&Some("backend".into()), "claude"), "backend · claude");
        assert_eq!(title_for(&None, "codex"), "worker · codex");
        assert_eq!(title_for(&Some("   ".into()), "claude"), "worker · claude", "un nombre en blanco no es un nombre");
    }
}
