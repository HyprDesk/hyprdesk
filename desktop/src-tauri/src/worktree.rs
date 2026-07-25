// worktree.rs — aislamiento de workers en git worktrees. Cada worker (en un workspace git) trabaja
// en su propia rama/worktree para no pisar a los demás; el router luego mergea a la rama principal.
use std::path::PathBuf;

pub struct Worktree {
    pub path: String,
    pub branch: String,
}

// Corre git en `cwd` con el PATH real del usuario. None si falla. Único wrapper de git de la app
// (engines.rs tenía su propia copia SIN el PATH → no encontraba git al lanzarse desde el Finder).
pub fn git(cwd: &str, args: &[&str]) -> Option<String> {
    let out = crate::hidden_command("git")
        .args(args)
        .current_dir(cwd)
        .env("PATH", crate::user_path())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

pub fn is_git_repo(cwd: &str) -> bool {
    git(cwd, &["rev-parse", "--is-inside-work-tree"])
        .map(|s| s.trim() == "true")
        .unwrap_or(false)
}

// pub(crate): engines.rs lo usa para saber si un cwd es un worktree nuestro (rescate de
// transcripts huérfanos) — duplicar el path acá y allá es la forma clásica de que diverjan.
pub(crate) fn worktrees_dir() -> PathBuf {
    crate::home_dir().join("HyprDesk/.worktrees")
}

fn worktrees_root(ws: &str) -> PathBuf {
    worktrees_dir().join(crate::paths::hash_key(ws))
}

// El hash NO se invierte, así que la carpeta lleva adentro a qué workspace pertenece. Sin esto, al
// recolectar un huérfano no sabríamos en qué repo correr `git worktree prune` y le dejaríamos los
// metadatos podridos. (Mismo criterio que el state file, que lleva su `folder`.)
const WS_MARKER: &str = ".workspace";

// GC de worktrees huérfanos. Una raíz cuyo workspace ya NO está en el índice es basura: el workspace
// se borró, o su carpeta desapareció (list_workspaces poda esos). Se corre al arrancar.
//
// Solo borra raíces ENTERAS de workspaces muertos. Los worktrees de un workspace VIVO no se tocan
// aunque su worker haya muerto: ese trabajo se preserva a propósito (es revisable y mergeable).
//
// Multi-sesión no cambia nada acá: N sesiones de la misma carpeta colapsan al MISMO hash(folder)
// en `vivos`, así que la raíz sigue viva mientras quede UNA sesión de esa carpeta. No lo re-clavees
// por sesión: convertiría los worktrees existentes en huérfanos instantáneos (rm -rf con trabajo
// sin mergear adentro).
pub fn gc_orphans() {
    let Ok(entries) = std::fs::read_dir(worktrees_dir()) else { return };
    let vivos: std::collections::HashSet<String> = crate::workspace::list_workspaces()
        .iter()
        .map(|w| crate::paths::hash_key(&w.folder))
        .collect();

    for e in entries.flatten() {
        let p = e.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else { continue };
        if !p.is_dir() || vivos.contains(name) {
            continue;
        }
        let ws = std::fs::read_to_string(p.join(WS_MARKER)).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&p);
        // El repo puede seguir existiendo (borrar un workspace enlazado NO borra la carpeta del
        // usuario): dejarle metadatos de worktrees que ya no están sería ensuciarle el repo.
        let ws = ws.trim();
        if !ws.is_empty() && std::path::Path::new(ws).is_dir() {
            let _ = git(ws, &["worktree", "prune"]);
        }
    }
}

// Crea worktree + rama `hyprdesk/<short>` para el worker si el ws es git. None si no es git o falla.
pub fn create(ws: &str, worker_id: &str) -> Option<Worktree> {
    if !is_git_repo(ws) {
        return None;
    }
    let short = &worker_id[..worker_id.len().min(8)];
    let branch = format!("hyprdesk/{short}");
    let root = worktrees_root(ws);
    let _ = std::fs::create_dir_all(&root);
    let _ = std::fs::write(root.join(WS_MARKER), ws); // a quién pertenece (el hash no se invierte)
    let wt = root.join(worker_id);
    let wt_str = wt.to_string_lossy().to_string();
    git(ws, &["worktree", "add", &wt_str, "-b", &branch])?;
    Some(Worktree { path: wt_str, branch })
}

// Elimina el worktree (descarta lo no commiteado). La rama queda (se limpia al mergear).
pub fn remove(ws: &str, path: &str) {
    let _ = git(ws, &["worktree", "remove", "--force", path]);
}

// Limpia los worktrees de UNA sesión al borrarla. La raíz de worktrees es POR CARPETA (todas las
// sesiones colapsan al mismo hash(folder)), así que no se puede barrer entera al borrar una sesión:
// el mapa de qué worktree era de quién es el STATE de esa sesión — cada tile con `branch` + `cwd`
// bajo la raíz es un worker suyo. Con la ÚLTIMA sesión sí se barre la raíz completa (ya no queda
// nadie que reclame nada) y se poda la metadata git del repo. TODO best-effort: esto corre en un
// delete, y un state ilegible o un git ausente no pueden dejar el borrado a medias (paniqueando
// bajo el lock del índice, además). Las ramas quedan — mismo criterio que remove(): se limpian al
// mergear.
pub fn cleanup_session_worktrees(w: &crate::workspace::WorkspaceMeta, is_last: bool) {
    let root = worktrees_root(&w.folder);
    if let Some(state) = crate::workspace::load_state(&w.folder, &w.session) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&state) {
            for tile in v["tiles"].as_array().into_iter().flatten() {
                let Some(cwd) = tile["cwd"].as_str() else { continue };
                // Solo tiles con rama (workers en worktree) y SOLO bajo nuestra raíz: un cwd
                // cualquiera (la carpeta del usuario, p. ej.) jamás se le pasa a un remove --force.
                if tile["branch"].as_str().is_some() && std::path::Path::new(cwd).starts_with(&root) {
                    remove(&w.folder, cwd);
                }
            }
        }
    }
    if is_last {
        let _ = std::fs::remove_dir_all(&root);
        // El repo puede seguir existiendo (workspace enlazado): sin el prune le dejaríamos
        // metadatos de worktrees que ya no están. Mismo criterio que gc_orphans.
        if std::path::Path::new(&w.folder).is_dir() {
            let _ = git(&w.folder, &["worktree", "prune"]);
        }
    }
}

// Commitea el WIP del worktree (los agentes no commitean solos) para que el diff lo incluya.
// Idempotente: si no hay cambios el commit falla sin efecto. Devuelve el rango base..branch.
fn commit_wip_and_range(ws: &str, worktree_path: &str, branch: &str) -> Option<String> {
    let _ = git(worktree_path, &["add", "-A"]);
    let _ = git(worktree_path, &["commit", "-m", &format!("hyprdesk: review {branch}")]);
    let base = git(ws, &["merge-base", "HEAD", branch]).map(|s| s.trim().to_string())?;
    Some(format!("{base}..{branch}"))
}

// Recorta `s` a ~`max` bytes en un límite de char, con nota de que se cortó.
fn cap(mut s: String, max: usize, note: &str) -> String {
    if s.len() > max {
        let cut = s.char_indices().nth(max).map(|(i, _)| i).unwrap_or(max);
        s.truncate(cut);
        s.push_str(note);
    }
    s
}

// Revisión BARATA (C2): commitea el WIP y devuelve (resumen --stat, diff-inline). El --stat lista
// los archivos cambiados (barato). El diff completo va inline SOLO si es chico (≤ INLINE); si es
// grande, diff = "" y el router pide archivos puntuales con review_file → no revienta su contexto.
// None si no es git o falla.
pub fn review(ws: &str, worktree_path: &str, branch: &str) -> Option<(String, String)> {
    let range = commit_wip_and_range(ws, worktree_path, branch)?;
    let stat = git(ws, &["diff", "--stat", &range]).unwrap_or_default();
    let diff = git(ws, &["diff", &range]).unwrap_or_default();
    const INLINE: usize = 6_000; // diffs chicos van inline; los grandes se piden por archivo
    let diff = if diff.len() <= INLINE { diff } else { String::new() };
    Some((stat, diff))
}

// Review on-demand (C2): diff de UN archivo de la rama del worker vs la principal. El router lo
// llama tras ver el --stat, para inspeccionar archivos puntuales sin volcar todo el diff.
// Se recorta a ~40KB como red de seguridad (un solo archivo enorme). None si no es git o falla.
pub fn review_file(ws: &str, worktree_path: &str, branch: &str, file: &str) -> Option<String> {
    let range = commit_wip_and_range(ws, worktree_path, branch)?;
    let diff = git(ws, &["diff", &range, "--", file]).unwrap_or_default();
    Some(cap(diff, 40_000, "\n\n… (archivo recortado — es enorme; revisalo con shell si necesitás el resto)"))
}

// Commitea lo que haya en el worktree y mergea su rama a la principal del ws.
// Ok(()) si mergeó; Err(conflictos) si hubo conflicto (se aborta el merge).
pub fn merge(ws: &str, worktree_path: &str, branch: &str) -> Result<(), Vec<String>> {
    // Serializa TODOS los merges del proceso. Con multi-sesión, dos routers de dos sesiones de la
    // misma carpeta pueden mergear A LA VEZ sobre el mismo repo: el `git merge` de B falla por el
    // index.lock de A… y el `git merge --abort` de B (paso 3) corre en el MISMO repo, así que puede
    // ABORTAR el merge EN CURSO de A — trabajo integrado a medias, sin que nadie vea un error.
    // Un lock global (no por-repo) es más ancho de lo necesario, pero un merge dura milisegundos.
    static MERGE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _g = MERGE.lock().unwrap_or_else(|e| e.into_inner());
    // 1) commitear WIP del worktree (si hay cambios) — los agentes no commitean solos
    let _ = git(worktree_path, &["add", "-A"]);
    let _ = git(worktree_path, &["commit", "-m", &format!("hyprdesk: merge {branch}")]);
    // 2) mergear la rama a la principal del ws
    if git(ws, &["merge", "--no-ff", "-m", &format!("Merge {branch} (hyprdesk)"), branch]).is_some() {
        return Ok(());
    }
    // 3) conflicto → listar archivos en conflicto y abortar (no dejar el árbol roto)
    let conflicts: Vec<String> = git(ws, &["diff", "--name-only", "--diff-filter=U"])
        .unwrap_or_default()
        .lines()
        .map(|s| s.to_string())
        .collect();
    let _ = git(ws, &["merge", "--abort"]);
    Err(conflicts)
}

#[cfg(test)]
mod tests {
    use super::*;

    // El GC tiene que ser QUIRÚRGICO: los worktrees de un workspace vivo se preservan a propósito
    // (aunque su worker haya muerto, ese trabajo es revisable y mergeable). Solo se recolectan las
    // raíces de workspaces que ya no existen — que es lo que se acumulaba para siempre.
    #[test]
    fn recolecta_solo_los_worktrees_de_workspaces_muertos() {
        let _g = crate::workspace::tests::TempHome::new();
        crate::workspace::ensure_root();

        let vivo = crate::workspace::create_workspace("vivo").unwrap();
        let raiz_viva = worktrees_root(&vivo.folder);
        std::fs::create_dir_all(raiz_viva.join("worker-a")).unwrap();

        // Una raíz cuyo workspace no está en el índice: el hash de una carpeta que no existe.
        let raiz_huerfana = worktrees_dir().join(crate::paths::hash_key("C:/borrado/hace/meses"));
        std::fs::create_dir_all(raiz_huerfana.join("worker-b")).unwrap();

        gc_orphans();

        assert!(raiz_viva.join("worker-a").is_dir(), "el trabajo de un workspace VIVO se preserva");
        assert!(!raiz_huerfana.exists(), "la raíz huérfana se recolecta");
    }

    // Un repo git real mínimo (git worktree add necesita al menos un commit).
    fn repo_git(dir: &str) {
        git(dir, &["init"]).expect("git init (¿está git en el PATH?)");
        std::fs::write(std::path::Path::new(dir).join("a.txt"), "x").unwrap();
        git(dir, &["add", "-A"]).unwrap();
        // -c: el HOME de los tests es un temp dir sin .gitconfig → sin esto el commit falla.
        git(dir, &["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-m", "init"]).unwrap();
    }

    // La raíz de worktrees es por CARPETA, compartida entre sesiones. Borrar una sesión solo puede
    // llevarse LOS SUYOS (los que su state reclama por tile) — barrer la raíz entera destruiría el
    // trabajo sin mergear de los workers de la otra sesión. La última sesión sí barre todo.
    #[test]
    fn borrar_una_sesion_no_toca_los_worktrees_de_otra() {
        let h = crate::workspace::tests::TempHome::new();
        crate::workspace::ensure_root();

        // Carpeta externa con repo git real: el caso donde los worktrees existen de verdad.
        let repo = {
            let p = crate::workspace::root().parent().unwrap().join("repo-multi-sesion");
            std::fs::create_dir_all(&p).unwrap();
            p.to_string_lossy().to_string()
        };
        repo_git(&repo);

        let a = crate::workspace::link_workspace(&repo, None).unwrap();
        let b = crate::workspace::create_session(&a.id, None).unwrap();

        // Los worktrees se crean contra `a.folder`, NO contra `repo`: link_workspace normaliza la
        // ruta, y la raíz de worktrees es hash(folder). En macOS el temp dir es /var/… y su forma
        // canónica /private/var/…, así que hashear la ruta cruda daba OTRA raíz y el cleanup no
        // matcheaba nada — el test pasaba en Windows y Linux y fallaba solo en la Mac. La app usa
        // siempre la carpeta normalizada del índice; el test tiene que hacer lo mismo.
        let wt_a = create(&a.folder, &uuid::Uuid::new_v4().to_string()).expect("worktree del worker de A");
        let wt_b = create(&a.folder, &uuid::Uuid::new_v4().to_string()).expect("worktree del worker de B");

        // Cada sesión reclama su worker en su state (tile con branch + cwd), como hace el frontend.
        let tile = |wt: &Worktree| format!(r#"{{"tiles":[{{"branch":{:?},"cwd":{:?}}}]}}"#, wt.branch, wt.path);
        crate::workspace::save_state(&a.folder, &a.session, &tile(&wt_a)).unwrap();
        crate::workspace::save_state(&b.folder, &b.session, &tile(&wt_b)).unwrap();

        crate::workspace::delete_workspace(&b.id).unwrap();
        assert!(std::path::Path::new(&wt_a.path).is_dir(), "el worktree de la OTRA sesión sigue intacto");
        assert!(!std::path::Path::new(&wt_b.path).exists(), "el de la sesión borrada se limpió");
        assert!(worktrees_root(&a.folder).is_dir(), "quedaba otra sesión: la raíz sigue");

        crate::workspace::delete_workspace(&a.id).unwrap();
        assert!(!worktrees_root(&a.folder).exists(), "la ÚLTIMA sesión barre la raíz entera");
        assert!(std::path::Path::new(&repo).is_dir(), "la carpeta del usuario (enlazada) NUNCA se toca");
        drop(h);
    }
}
