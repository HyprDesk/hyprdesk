// browser.rs — navegador nativo embebido para tiles de tipo "browser" que apuntan a sitios EXTERNOS.
// Un <iframe> no puede cargar sitios con X-Frame-Options (casi toda web en producción); una webview
// nativa sí. Se posiciona como hija de la ventana, sincronizada al rect del tile por el frontend.
// Feature `unstable` de Tauri (multiwebview) — API WIP.
use std::path::PathBuf;
use std::sync::mpsc::sync_channel;
use std::time::{Duration, Instant};
use tauri::webview::WebviewBuilder;
use tauri::{AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Webview, WebviewUrl, Window};

fn find(window: &Window, label: &str) -> Option<Webview> {
    window.webviews().into_iter().find(|w| w.label() == label)
}

fn parse_url(url: &str) -> Result<tauri::Url, String> {
    url.parse::<tauri::Url>().map_err(|e| format!("url inválida: {e}"))
}

// Async por el deadlock conocido al crear webviews desde comandos sync.
#[tauri::command]
pub async fn browser_open(window: Window, label: String, url: String, x: f64, y: f64, w: f64, h: f64) -> Result<(), String> {
    if let Some(wv) = find(&window, &label) {
        let _ = wv.close(); // no se pueden duplicar labels
    }
    let builder = WebviewBuilder::new(&label, WebviewUrl::External(parse_url(&url)?));
    window
        .add_child(builder, LogicalPosition::new(x, y), LogicalSize::new(w, h))
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn browser_bounds(window: Window, label: String, x: f64, y: f64, w: f64, h: f64) -> Result<(), String> {
    if let Some(wv) = find(&window, &label) {
        wv.set_position(LogicalPosition::new(x, y)).map_err(|e| e.to_string())?;
        wv.set_size(LogicalSize::new(w, h)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

// Cambiar de página NAVEGA la webview. Cerrarla y volver a abrirla —que es lo que se hacía— son dos
// comandos async independientes, y el cierre del tile viejo podía aterrizar DESPUÉS de la apertura
// del nuevo: la webview recién creada moría al nacer y el tile quedaba mudo para siempre, porque el
// loop de bounds ya la daba por abierta y nunca la reabría.
#[tauri::command]
pub async fn browser_navigate(window: Window, label: String, url: String) -> Result<(), String> {
    match find(&window, &label) {
        Some(wv) => wv.navigate(parse_url(&url)?).map_err(|e| e.to_string()),
        None => Err(format!("no existe la webview {label}")),
    }
}

#[tauri::command]
pub async fn browser_close(window: Window, label: String) -> Result<(), String> {
    if let Some(wv) = find(&window, &label) {
        wv.close().map_err(|e| e.to_string())?;
    }
    Ok(())
}

// ── Lo que un AGENTE ve del tile ────────────────────────────────────────────────────────────────
// open_url / read_page / screenshot NO le hablan a la página: le hablan a la WEBVIEW, desde Rust.
//
// El camino obvio —un eval() que hace fetch de vuelta al control server— obliga a meter el token
// ADENTRO de la página, y eso reabre exactamente el agujero que ya se cerró: cualquier sitio
// abierto en el tile podía disparar POST /spawn_worker y arrancar un agente con los permisos
// bypasseados (docs/POSTMORTEMS.md). Acá la página no puede INICIAR nada — solo contesta cuando
// Rust le pregunta, y la respuesta vuelve por el callback de Tauri, no por HTTP. El control server
// sigue sin contestar OPTIONS y sin una sola ruta que un navegador pueda alcanzar.
//
// OJO: estas funciones BLOQUEAN al hilo que las llama, y el eval se despacha AL hilo de UI. Se
// llaman desde los hilos del control server; llamarlas desde el hilo de UI es un deadlock.

// El id del tile lo arma el frontend (`agentBrowserId` en store/sessionModel.ts) y BrowserTile
// bautiza su webview `browser-<id>`. No hay handshake: si cambia uno, cambia el otro.
fn label(agent: &str) -> String { format!("browser-agent-{agent}") }

const SIN_TILE: &str = "ese agente no tiene un tile de navegador abierto — abrilo primero con open_url";

// El JS que mandamos DEBE devolver un string, y va siempre envuelto en try/catch: es lo único que
// las tres plataformas serializan igual (WebView2 devuelve el JSON del valor y DESCARTA la
// excepción — un throw vuelve como "null", sin decir por qué).
fn eval(app: &AppHandle, agent: &str, js: &str, timeout: Duration) -> Result<serde_json::Value, String> {
    let wv = app.get_webview(&label(agent)).ok_or(SIN_TILE)?;
    let (tx, rx) = sync_channel(1);
    wv.eval_with_callback(js, move |raw| { let _ = tx.try_send(raw); }).map_err(|e| e.to_string())?;
    let raw = rx.recv_timeout(timeout).map_err(|_| "la página no contestó a tiempo".to_string())?;
    let texto: String = serde_json::from_str(&raw)
        .map_err(|_| format!("la webview devolvió algo que no es un string: {raw:.200}"))?;
    serde_json::from_str(&texto).map_err(|e| format!("respuesta ilegible de la página: {e}"))
}

const JS_ESTADO: &str = r#"(function(){try{return JSON.stringify({state:document.readyState,title:document.title,url:location.href})}catch(e){return JSON.stringify({state:"error",error:String(e)})}})()"#;

// Le pide al frontend el tile y espera a que la página esté cargada. Son dos esperas distintas a
// propósito: que la webview aparezca depende de NOSOTROS (el frontend tiene que montar el tile) y
// si no pasa es un error de verdad; que la página termine de cargar depende del sitio, y ahí
// preferimos contestar con lo que haya —el agente puede leerla igual— antes que fallar por un
// recurso colgado.
pub fn abrir(app: &AppHandle, agent: &str, router: &str, url: &str, timeout: Duration) -> Result<serde_json::Value, String> {
    // LA TRAMPA: mientras la página nueva carga, la VIEJA sigue contestando "complete". Sin esta
    // foto previa, open_url devolvía el título de la página ANTERIOR y un read_page inmediato leía
    // la página anterior — sin un solo error a la vista, que es la peor forma de estar equivocado.
    let previa = eval(app, agent, JS_ESTADO, Duration::from_secs(3)).ok().and_then(|v| url_de(&v));
    // El evento SIEMPRE se emite (el frontend crea el tile si falta y guarda la url para persistir),
    // pero si la webview ya existe la navegamos desde acá: el tile pudo haber quedado en otra página
    // —el usuario también navega— y entonces la url del store no cambia y el frontend no haría nada.
    let _ = app.emit("agent-browser", serde_json::json!({ "agentId": agent, "router": router, "url": url }));
    // Una url sin esquema ("localhost:3100") no parsea acá; esa la completa el frontend al montar
    // el tile, así que en ese caso no navegamos nosotros y el camino sigue siendo el suyo.
    if let (Some(wv), Ok(destino)) = (app.get_webview(&label(agent)), url.parse()) {
        wv.navigate(destino).map_err(|e| e.to_string())?;
    }

    let limite = Instant::now() + timeout;
    let mut ultimo: Option<serde_json::Value> = None;
    loop {
        // Que el eval falle mientras esperamos es lo NORMAL: la webview todavía no existe. Y su
        // error ("abrilo con open_url") sería absurdo como respuesta AL open_url, así que lo
        // descartamos: el fallo lo reporta el bloque de abajo, que sabe qué pasó de verdad.
        if let Ok(v) = eval(app, agent, JS_ESTADO, Duration::from_secs(3)) {
            // Cargada Y es OTRA página: o coincide con la pedida (el caso normal, y también el de
            // reabrir la misma URL), o al menos ya no es la de antes (un redirect aterriza en una
            // URL que no pedimos y es igual de válido).
            let cargada = v.get("state").and_then(|s| s.as_str()) == Some("complete");
            let ahora = url_de(&v);
            if cargada && (ahora != previa || ahora.as_deref().is_some_and(|u| es_la_pedida(u, url))) {
                return Ok(v);
            }
            ultimo = Some(v);
        }
        if Instant::now() >= limite {
            // Se acabó el tiempo. Si el tile está en la página pedida pero todavía cargando,
            // contestamos con eso — se puede leer igual. Si quedó en OTRA, es un fallo y hay que
            // decirlo: devolver ok con una página que no es la que se pidió es mentir en silencio.
            let quedo = ultimo.as_ref().and_then(url_de);
            return match (ultimo, quedo) {
                (Some(v), Some(u)) if es_la_pedida(&u, url) => Ok(v),
                (Some(_), Some(u)) => Err(format!("el tile no llegó a {url}: quedó en {u}")),
                _ => Err("el tile de navegador no llegó a abrirse (¿el workspace ya tiene sus 9 tiles?)".to_string()),
            };
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn url_de(v: &serde_json::Value) -> Option<String> {
    v.get("url").and_then(|u| u.as_str()).map(str::to_string)
}

// El agente puede pedir "localhost:3100" y el frontend completarlo a "http://localhost:3100/": se
// comparan sin esquema ni barra final, y por prefijo porque el navegador agrega el path raíz.
fn es_la_pedida(actual: &str, pedida: &str) -> bool {
    let pelar = |s: &str| {
        s.trim().trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/').to_lowercase()
    };
    pelar(actual).starts_with(&pelar(pedida))
}

const JS_TEXTO: &str = r#"(function(){try{
var el=__SEL__;
if(!el)return JSON.stringify({ok:false,error:"ningún elemento coincide con ese selector"});
var t=(el.innerText||"").replace(/[ \t]+\n/g,"\n").replace(/\n{3,}/g,"\n\n").trim();
return JSON.stringify({ok:true,title:document.title,url:location.href,text:t});
}catch(e){return JSON.stringify({ok:false,error:String(e)})}})()"#;

// Recorta como recorta review_worker: el contexto del agente es lo caro, y una landing entera son
// decenas de KB de menú y footer que no le dicen nada.
const MAX_TEXTO: usize = 6 * 1024;

// Devuelve (prefijo, total) si hubo que recortar. Busca el límite de carácter hacia atrás porque
// `&texto[..n]` con n en medio de un UTF-8 es un PANIC, y esto corre en un hilo del control server:
// el agente no vería el panic, vería "la página no contestó a tiempo".
fn recortar(texto: &str) -> Option<(String, usize)> {
    if texto.len() <= MAX_TEXTO { return None; }
    let corte = (0..=MAX_TEXTO).rev().find(|i| texto.is_char_boundary(*i)).unwrap_or(0);
    Some((texto[..corte].to_string(), texto.len()))
}

pub fn leer(app: &AppHandle, agent: &str, selector: Option<&str>) -> Result<serde_json::Value, String> {
    let sel = match selector.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => format!("document.querySelector({})", serde_json::Value::from(s)),
        None => "document.body".to_string(),
    };
    let mut v = eval(app, agent, &JS_TEXTO.replace("__SEL__", &sel), Duration::from_secs(10))?;
    if let Some((recortado, total)) = recortar(v.get("text").and_then(|t| t.as_str()).unwrap_or("")) {
        v["text"] = recortado.into();
        v["cut"] = total.into();
    }
    Ok(v)
}

// Captura la webview a un PNG. Tauri v2 NO expone captura (ni wry): hay que bajar a la API nativa
// de cada sistema, así que esto es lo único del módulo que se escribe tres veces.
pub fn capturar(app: &AppHandle, agent: &str, destino: PathBuf, timeout: Duration) -> Result<(), String> {
    let wv = app.get_webview(&label(agent)).ok_or(SIN_TILE)?;
    if let Some(dir) = destino.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("no pude crear {}: {e}", dir.display()))?;
    }
    let (tx, rx) = sync_channel::<Result<(), String>>(1);
    // El closure corre en el hilo de UI y NO puede esperar el resultado adentro: la captura termina
    // en un callback que necesita ESE MISMO hilo libre para poder correr. Por eso el que espera es
    // el hilo del control server, acá abajo.
    wv.with_webview(move |pw| {
        if let Err(e) = disparar_captura(pw, destino, tx.clone()) { let _ = tx.try_send(Err(e)); }
    })
    .map_err(|e| e.to_string())?;
    rx.recv_timeout(timeout).map_err(|_| "la captura no terminó a tiempo".to_string())?
}

#[cfg(windows)]
fn disparar_captura(pw: tauri::webview::PlatformWebview, destino: PathBuf, tx: std::sync::mpsc::SyncSender<Result<(), String>>) -> Result<(), String> {
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG;
    use webview2_com::CapturePreviewCompletedHandler;
    use windows::core::HSTRING;
    use windows::Win32::System::Com::{STGM_CREATE, STGM_WRITE};
    use windows::Win32::UI::Shell::SHCreateStreamOnFileEx;

    let core = unsafe { pw.controller().CoreWebView2() }.map_err(|e| e.to_string())?;
    // El PNG se escribe DIRECTO al archivo: el stream vive dentro del handler y se libera —cerrando
    // el archivo— cuando la captura termina. Un stream en memoria sería una copia de más.
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    let stream = unsafe {
        SHCreateStreamOnFileEx(&HSTRING::from(destino.as_os_str()), STGM_CREATE.0 | STGM_WRITE.0, FILE_ATTRIBUTE_NORMAL, true, None)
    }
    .map_err(|e| format!("no pude abrir {}: {e}", destino.display()))?;
    unsafe {
        core.CapturePreview(
            COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
            &stream,
            // El handler recibe el HRESULT ya convertido a Result por webview2-com.
            &CapturePreviewCompletedHandler::create(Box::new(move |hr| {
                let _ = tx.try_send(hr.map_err(|e| format!("la captura falló: {e}")));
                Ok(())
            })),
        )
    }
    .map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
fn disparar_captura(pw: tauri::webview::PlatformWebview, destino: PathBuf, tx: std::sync::mpsc::SyncSender<Result<(), String>>) -> Result<(), String> {
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
    use objc2_foundation::{NSDictionary, NSError};
    use objc2_web_kit::WKWebView;

    // pw.inner() es el WKWebView (Tauri lo entrega como puntero pelado).
    let wv: &WKWebView = unsafe { &*(pw.inner() as *const WKWebView) };
    let bloque = block2::RcBlock::new(move |img: *mut NSImage, err: *mut NSError| {
        let r = match unsafe { img.as_ref() } {
            None => Err(match unsafe { err.as_ref() } {
                Some(e) => format!("la captura falló: {}", e.localizedDescription()),
                None => "la captura no devolvió imagen".to_string(),
            }),
            // NSImage no sabe escribir PNG: hay que pasar por su representación TIFF y de ahí a un
            // NSBitmapImageRep, que sí.
            Some(img) => match img.TIFFRepresentation().and_then(|t| NSBitmapImageRep::imageRepWithData(&t)) {
                None => Err("no pude convertir la captura a bitmap".to_string()),
                Some(rep) => match unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) } {
                    None => Err("no pude codificar la captura a PNG".to_string()),
                    Some(png) => std::fs::write(&destino, png.to_vec()).map_err(|e| format!("no pude escribir {}: {e}", destino.display())),
                },
            },
        };
        let _ = tx.try_send(r);
    });
    unsafe { wv.takeSnapshotWithConfiguration_completionHandler(None, &bloque) };
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn disparar_captura(_pw: tauri::webview::PlatformWebview, _destino: PathBuf, _tx: std::sync::mpsc::SyncSender<Result<(), String>>) -> Result<(), String> {
    Err("screenshot todavía no está implementado en esta plataforma".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Una página en español cae en el corte justo en medio de un carácter multibyte una de cada
    // cuatro veces. `&texto[..MAX]` a secas sería un panic en un hilo del control server: el agente
    // no vería el panic, vería "la página no contestó a tiempo" y no sabría nunca por qué.
    // Es la guarda contra la lectura vieja: re-navegar destruye la webview y crea otra, y hasta que
    // eso pasa la ANTERIOR contesta "complete". Si esto diera true de más, open_url volvería a
    // devolver el título de la página que el agente acaba de dejar.
    #[test]
    fn reconoce_la_pagina_pedida_aunque_el_navegador_la_complete() {
        assert!(es_la_pedida("http://localhost:3100/", "localhost:3100"), "sin esquema y con barra agregada");
        assert!(es_la_pedida("http://localhost:3100/", "http://localhost:3100"));
        assert!(es_la_pedida("https://ejemplo.com/docs", "https://ejemplo.com"), "el path que agrega el sitio no la descalifica");
        assert!(!es_la_pedida("http://localhost:1420/", "http://localhost:3100"), "la página anterior NO cuenta");
        assert!(!es_la_pedida("http://localhost:3100/", "http://localhost:31001"), "un puerto que es prefijo de otro no es el mismo");
    }

    #[test]
    fn el_recorte_no_parte_un_caracter_multibyte() {
        assert!(recortar("una página corta").is_none(), "lo que entra, entra entero");
        for desplazamiento in 0..4 {
            let texto = "a".repeat(MAX_TEXTO - 3 + desplazamiento) + "ñññ";
            let (corte, total) = recortar(&texto).expect("pasa el máximo");
            assert!(corte.len() <= MAX_TEXTO, "el recorte no puede quedar más largo que el máximo");
            assert_eq!(total, texto.len(), "el total que se le informa al agente es el real");
            assert!(texto.starts_with(&corte), "el recorte es un prefijo, no un texto reconstruido");
        }
    }
}
