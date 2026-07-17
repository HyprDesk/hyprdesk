// Dispatch de las acciones de menú, compartido por el menú nativo de macOS (useNativeMenu) y el
// menú custom del titlebar frameless en Windows/Linux (TitleMenu). Camino único: casi todo rutea al
// registro de comandos; "open-folder" abre un diálogo del SO y "new-window" invoca al backend.
import { invoke } from "@tauri-apps/api/core";
import { runCommand } from "./registry";
import { useSessionStore } from "../store/sessionStore";
import { type WorkspaceMeta, notifyWorkspacesChanged, pickFolderAsWorkspace } from "../store/workspaces";

const MENU_TO_COMMAND: Record<string, string> = {
  "new-workspace": "panel-workspaces",
  "close-workspace": "close-ws",
  "toggle-sidebar": "toggle-sidebar",
  "palette": "toggle-palette",
  "settings": "settings",
};

// Sesión nueva sobre la carpeta del workspace ACTUAL, abierta al toque. Camino único compartido por
// el "+" de la barra de tabs y el menú Archivo. Invoke DIRECTO (nada de useWorkspaces: es un hook
// con estado local por-componente y acá no hay componente); el notify avisa a los paneles montados.
export async function newSessionOfCurrent() {
  const st = useSessionStore.getState();
  const cur = st.sessions.find((s) => s.meta.id === st.currentId);
  if (!cur) return;
  try {
    const meta = await invoke<WorkspaceMeta>("create_session", { sourceId: cur.meta.id });
    notifyWorkspacesChanged();
    await st.openWorkspace(meta);
  } catch { /* ignore */ }
}

export function runMenuAction(action: string) {
  if (action === "open-folder") {
    pickFolderAsWorkspace()
      .then((meta) => { if (meta) useSessionStore.getState().openWorkspace(meta); })
      .catch(() => {});
    return;
  }
  if (action === "new-session") { void newSessionOfCurrent(); return; }
  if (action === "new-window") { invoke("new_window").catch(() => {}); return; }
  const id = MENU_TO_COMMAND[action];
  if (id) runCommand(id);
}
