// memory.rs — memoria del router entre sesiones. El router mantiene un doc conciso por-workspace
// (decisiones, convenciones, plan, qué está hecho/pendiente) que se le RE-INYECTA al rol al reabrir
// el workspace. Se guarda centralizado (no ensucia repos externos) bajo ~/HyprDesk/.memory/<hash>.md.
//
// Multi-sesión: la memoria es POR CARPETA, compartida entre todas las sesiones de un mismo proyecto
// — decisión del usuario (lo aprendido sobre el proyecto vale para todos sus routers). Por eso estas
// firmas NO llevan `session` aunque el dato ya viaja hasta acá (HYPRDESK_SESSION → save_memory →
// control.rs). Si algún día se quiere memoria por sesión, el switch es: aceptar `session` acá y
// clavear con paths::session_key en vez de hash_key.
use std::path::PathBuf;

fn memory_path(ws: &str) -> PathBuf {
    crate::home_dir()
        .join("HyprDesk/.memory")
        .join(format!("{}.md", crate::paths::hash_key(ws)))
}

// Memoria actual del workspace (None si no hay o está vacía).
pub fn read(ws: &str) -> Option<String> {
    std::fs::read_to_string(memory_path(ws))
        .ok()
        .filter(|s| !s.trim().is_empty())
}

// El router persiste/actualiza su memoria del workspace (sobrescribe el doc completo).
pub fn write(ws: &str, content: &str) -> Result<(), String> {
    let p = memory_path(ws);
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(p, content).map_err(|e| e.to_string())
}
