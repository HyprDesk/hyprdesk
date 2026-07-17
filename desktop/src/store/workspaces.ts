// Capa de datos de los workspaces: el tipo + el CRUD contra el backend. La comparten el home
// (WorkspaceManager) y el panel lateral (WorkspacesPanel), que antes tenían cada uno su propia copia
// de las mismas 5 llamadas. La UI (renombrar inline, confirmar borrado) queda en cada componente:
// lo que se comparte son los DATOS, no el chrome.
import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";

// `session`: nombre de la sesión sobre la carpeta ("" o undefined = la default). Varias entradas
// pueden compartir `folder` con distinto id/session: cada una guarda su propio estado (tiles, router).
export type WorkspaceMeta = { id: string; name: string; folder: string; lastOpened: number; managed?: boolean; session?: string };

// Diálogo del SO → enlaza la carpeta elegida como workspace. null si el usuario canceló.
export async function pickFolderAsWorkspace(): Promise<WorkspaceMeta | null> {
  const picked = await open({ directory: true, multiple: false, title: "Abrir carpeta como workspace" });
  if (!picked || typeof picked !== "string") return null;
  return invoke<WorkspaceMeta>("link_workspace", { folder: picked });
}

// basename de una ruta (Windows "\" o POSIX "/") — para mostrar la carpeta sin la ruta entera.
export function folderBase(folder: string): string {
  return folder.split(/[\\/]/).filter(Boolean).pop() || folder;
}

// Agrupa la lista por carpeta PRESERVANDO el orden de entrada (lastOpened desc): la posición del
// grupo la fija su sesión más reciente. La UI decide cómo pintar 1 sesión (fila plana) vs N (grupo).
export function groupByFolder(list: WorkspaceMeta[]): { folder: string; items: WorkspaceMeta[] }[] {
  const byFolder = new Map<string, WorkspaceMeta[]>();
  const groups: { folder: string; items: WorkspaceMeta[] }[] = [];
  for (const w of list) {
    let items = byFolder.get(w.folder);
    if (!items) { items = []; byFolder.set(w.folder, items); groups.push({ folder: w.folder, items }); }
    items.push(w);
  }
  // Dentro del grupo, la sesión default primero (es "el workspace"); el resto queda por lastOpened.
  for (const g of groups) g.items.sort((a, b) => (a.session ? 1 : 0) - (b.session ? 1 : 0));
  return groups;
}

// Nombre del grupo: el de la sesión default (session === "") o, si no existe, el basename del folder.
export function groupName(items: WorkspaceMeta[]): string {
  return items.find((w) => !w.session)?.name ?? folderBase(items[0].folder);
}

// Etiqueta de una sesión DENTRO de un grupo: la default se lee "principal" (su nombre ya es el
// título del grupo; repetirlo sería ruido).
export function sessionLabel(w: WorkspaceMeta): string {
  return w.session ? w.name : "principal";
}

// "hace X" compacto para timestamps (lo usan el home y la sidebar en las sesiones agrupadas).
export function ago(ms: number): string {
  if (!ms) return "";
  const s = Math.floor((Date.now() - ms) / 1000);
  if (s < 60) return "hace instantes";
  if (s < 3600) return `hace ${Math.floor(s / 60)} min`;
  if (s < 86400) return `hace ${Math.floor(s / 3600)} h`;
  return `hace ${Math.floor(s / 86400)} d`;
}

// Las mutaciones hechas FUERA de useWorkspaces (el "+" de la barra de tabs, el menú Archivo) avisan
// por acá para que los paneles montados (sidebar/home) recarguen su copia local de la lista.
const WS_CHANGED = "hyprdesk:workspaces-changed";
export function notifyWorkspacesChanged() {
  window.dispatchEvent(new Event(WS_CHANGED));
}

export function useWorkspaces() {
  const [list, setList] = useState<WorkspaceMeta[]>([]);

  const reload = useCallback(() => {
    invoke<WorkspaceMeta[]>("list_workspaces")
      .then((l) => setList([...l].sort((a, b) => b.lastOpened - a.lastOpened)))
      .catch(() => setList([]));
  }, []);
  useEffect(() => {
    reload();
    // recarga cuando otro componente crea una sesión (tabs/menú) — el estado del hook es local.
    window.addEventListener(WS_CHANGED, reload);
    return () => window.removeEventListener(WS_CHANGED, reload);
  }, [reload]);

  const create = useCallback(async (name: string) => {
    const m = await invoke<WorkspaceMeta>("create_workspace", { name: name.trim() });
    reload();
    return m;
  }, [reload]);

  const link = useCallback(async () => {
    const m = await pickFolderAsWorkspace();
    if (m) reload();
    return m;
  }, [reload]);

  // Nueva sesión sobre la MISMA carpeta de un workspace existente. El backend le pone nombre
  // default ("Nombre · n") y devuelve la meta con `session` seteado, lista para abrir.
  const newSession = useCallback(async (id: string) => {
    const m = await invoke<WorkspaceMeta>("create_session", { sourceId: id });
    reload();
    return m;
  }, [reload]);

  const rename = useCallback(async (id: string, name: string) => {
    if (name.trim()) await invoke("rename_workspace", { id, name: name.trim() }).catch(() => {});
    reload();
  }, [reload]);

  const remove = useCallback(async (id: string) => {
    await invoke("delete_workspace", { id }).catch(() => {});
    reload();
  }, [reload]);

  return { list, reload, create, link, newSession, rename, remove };
}
