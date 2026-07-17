// Consumo/cuota de los agentes de SUSCRIPCIÓN (Codex, Claude): leemos el token OAuth que el propio
// CLI ya guardó en disco y le pegamos al endpoint de usage del proveedor — el mismo mecanismo que usa
// el CLI. No se pide API key (a diferencia de GLM): si estás logueado en el CLI, el dato aparece; si
// no, None (y no se muestra chip). Nada sale a terceros: es tu token, tu disco, el API del proveedor.
// Patrón espejo de settings::glm_usage (curl vía hidden_command → sin flash, sin sumar deps).
use serde::Serialize;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Serialize, Default, Clone)]
pub struct AgentUsage {
    pub session: Option<f64>, // % USADO del ciclo de 5h
    pub weekly: Option<f64>,  // % USADO semanal
}

// ─────────────────────────── Cache del último dato bueno ───────────────────────────
// El endpoint de Anthropic devuelve 429 "Rate limited" bajo carga → el fetch daba None y el chip
// del header DESAPARECÍA justo cuando más importa (varios agentes quemando cuota a la vez). El
// cache guarda el último dato bueno por proveedor: ante cualquier fallo se devuelve ése, y tras un
// 429 ni siquiera se vuelve a la red por BACKOFF (devolvemos cache directo — insistirle a un
// rate-limit solo lo alarga). El chip solo queda oculto si NUNCA hubo dato.

const BACKOFF: Duration = Duration::from_secs(5 * 60);

// Resultado de un fetch, distinguiendo el 429 (que arranca el backoff) de cualquier otro fallo.
enum Fetched {
    Ok(AgentUsage),
    RateLimited,
    Err,
}

struct UsageCache {
    last: Option<AgentUsage>,       // último fetch exitoso
    backoff_until: Option<Instant>, // tras un 429, nada de red hasta acá
}

impl UsageCache {
    const fn new() -> Self {
        Self { last: None, backoff_until: None }
    }

    // Núcleo PURO del cache (testeable sin red): `now` y `fetch` inyectados. El lock del Mutex se
    // sostiene durante el fetch a propósito: serializa los fetches de un mismo proveedor (sin
    // estampida si el frontend consulta dos veces seguidas).
    fn get(&mut self, now: Instant, fetch: impl FnOnce() -> Fetched) -> Option<AgentUsage> {
        if self.backoff_until.is_some_and(|t| now < t) {
            return self.last.clone(); // en backoff: cache directo, sin tocar la red
        }
        match fetch() {
            Fetched::Ok(u) => {
                self.backoff_until = None;
                self.last = Some(u.clone());
                Some(u)
            }
            Fetched::RateLimited => {
                self.backoff_until = Some(now + BACKOFF);
                self.last.clone()
            }
            Fetched::Err => self.last.clone(),
        }
    }
}

// Uno por proveedor (GLM tiene su propio flujo en settings.rs y otro struct — no se cachea acá).
static CODEX_CACHE: Mutex<UsageCache> = Mutex::new(UsageCache::new());
static CLAUDE_CACHE: Mutex<UsageCache> = Mutex::new(UsageCache::new());

fn read_json(path: PathBuf) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

// curl -s GET con headers "K: V"; devuelve (status HTTP, body como JSON — Null si no parsea).
// None solo si curl no corrió. El status viaja con -w en la última línea: sin él no se distingue
// un 429 (que hay que backoffear) de cualquier otro fallo. 10s de timeout.
fn curl_json(url: &str, headers: &[String]) -> Option<(u16, Value)> {
    let mut cmd = crate::hidden_command("curl");
    cmd.args(["-s", "--max-time", "10", "-w", "\n%{http_code}"]);
    cmd.env("PATH", crate::user_path()); // sin esto no encuentra curl al lanzarse desde el Finder
    for h in headers {
        cmd.arg("-H").arg(h);
    }
    cmd.arg(url);
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    let (body, code) = raw.rsplit_once('\n')?;
    let status: u16 = code.trim().parse().ok()?;
    Some((status, serde_json::from_str(body).unwrap_or(Value::Null)))
}

// ─────────────────────────── Codex (ChatGPT) ───────────────────────────
// Token en $CODEX_HOME/auth.json (o ~/.codex/auth.json) → tokens.access_token + tokens.account_id.
fn codex_auth_path() -> PathBuf {
    if let Ok(h) = std::env::var("CODEX_HOME") {
        if !h.trim().is_empty() {
            return PathBuf::from(h).join("auth.json");
        }
    }
    crate::home_dir().join(".codex").join("auth.json")
}

fn fetch_codex() -> Fetched {
    let Some(auth) = read_json(codex_auth_path()) else { return Fetched::Err };
    let tokens = &auth["tokens"];
    let Some(access) = tokens["access_token"].as_str() else { return Fetched::Err };
    let mut headers = vec![
        format!("Authorization: Bearer {access}"),
        "User-Agent: HyprDesk".into(),
        "Accept: application/json".into(),
    ];
    if let Some(acc) = tokens["account_id"].as_str() {
        headers.push(format!("ChatGPT-Account-Id: {acc}")); // requerido para team/enterprise
    }
    let Some((status, v)) = curl_json("https://chatgpt.com/backend-api/wham/usage", &headers) else {
        return Fetched::Err;
    };
    if status == 429 {
        return Fetched::RateLimited;
    }
    let Some(rl) = v.get("rate_limit") else { return Fetched::Err };
    let (mut session, mut weekly) = (None, None);
    // Clasificar por duración del window (no asumir el orden): <1 día = ciclo de 5h, ≥1 día = semanal.
    for key in ["primary_window", "secondary_window"] {
        let Some(w) = rl.get(key) else { continue };
        let used = w.get("used_percent").and_then(Value::as_f64);
        let secs = w.get("limit_window_seconds").and_then(Value::as_f64).unwrap_or(0.0);
        if secs > 0.0 && secs < 86_400.0 {
            session = used;
        } else if secs >= 86_400.0 {
            weekly = used;
        }
    }
    if session.is_none() && weekly.is_none() {
        return Fetched::Err;
    }
    Fetched::Ok(AgentUsage { session, weekly })
}

#[tauri::command]
pub async fn codex_usage() -> Option<AgentUsage> {
    tauri::async_runtime::spawn_blocking(|| {
        CODEX_CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(Instant::now(), fetch_codex)
    })
    .await
    .ok()
    .flatten()
}

// ─────────────────────────── Claude (Anthropic) ───────────────────────────
// En Windows Claude Code guarda el token en texto en ~/.claude/.credentials.json (el Keychain es
// solo-macOS) → claudeAiOauth.accessToken. El endpoint gatea por anthropic-beta y User-Agent.
fn fetch_claude() -> Fetched {
    let Some(creds) = read_json(crate::home_dir().join(".claude").join(".credentials.json")) else {
        return Fetched::Err;
    };
    let Some(access) = creds["claudeAiOauth"]["accessToken"].as_str() else { return Fetched::Err };
    let headers = vec![
        format!("Authorization: Bearer {access}"),
        "anthropic-beta: oauth-2025-04-20".into(),
        "User-Agent: claude-code/2.1.0".into(),
        "Accept: application/json".into(),
        "Content-Type: application/json".into(),
    ];
    let Some((status, v)) = curl_json("https://api.anthropic.com/api/oauth/usage", &headers) else {
        return Fetched::Err;
    };
    if status == 429 {
        return Fetched::RateLimited;
    }
    // utilization = % USADO; la identidad del window viene por el nombre de la key (no hay duración).
    let pct = |k: &str| v.get(k).and_then(|w| w.get("utilization")).and_then(Value::as_f64);
    let (session, weekly) = (pct("five_hour"), pct("seven_day"));
    if session.is_none() && weekly.is_none() {
        return Fetched::Err;
    }
    Fetched::Ok(AgentUsage { session, weekly })
}

#[tauri::command]
pub async fn claude_usage() -> Option<AgentUsage> {
    tauri::async_runtime::spawn_blocking(|| {
        CLAUDE_CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(Instant::now(), fetch_claude)
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    // El chip desaparecía justo bajo carga: el endpoint contesta 429 y el fetch daba None. El
    // cache devuelve el último dato BUENO ante cualquier fallo, y tras un 429 ni siquiera vuelve
    // a la red hasta que pasa el backoff.
    #[test]
    fn un_fallo_devuelve_el_ultimo_bueno_y_el_429_frena_la_red() {
        let mut c = UsageCache::new();
        let t0 = Instant::now();

        // nunca hubo dato → fallo = None (el chip queda oculto, como siempre)
        assert!(c.get(t0, || Fetched::Err).is_none());

        // primer dato bueno → se sirve y queda cacheado
        let u = c.get(t0, || Fetched::Ok(AgentUsage { session: Some(10.0), weekly: Some(20.0) }));
        assert_eq!(u.unwrap().session, Some(10.0));

        // fallo cualquiera → el último bueno, no un chip vacío
        assert_eq!(c.get(t0, || Fetched::Err).unwrap().session, Some(10.0));

        // 429 → el último bueno, y arranca el backoff…
        assert_eq!(c.get(t0, || Fetched::RateLimited).unwrap().session, Some(10.0));
        // …durante el cual NO se toca la red (el closure reventaría si se llamara)
        let en_backoff = c.get(t0 + Duration::from_secs(60), || {
            unreachable!("en backoff no se va a la red")
        });
        assert_eq!(en_backoff.unwrap().session, Some(10.0));

        // pasado el backoff se vuelve a la red y un dato nuevo pisa al viejo
        let u = c.get(t0 + BACKOFF + Duration::from_secs(1), || {
            Fetched::Ok(AgentUsage { session: Some(55.0), weekly: None })
        });
        assert_eq!(u.unwrap().session, Some(55.0));
    }
}
