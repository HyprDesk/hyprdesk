import { useState } from "react";
import { type WorkspaceMeta, ago, groupByFolder, groupName, sessionLabel, useWorkspaces } from "./store/workspaces";
import { useSessionStore } from "./store/sessionStore";

// Panel de workspaces en la sidebar: lista switcheable + crear/renombrar/eliminar inline.
// Carpetas con UNA sesión = fila plana (como siempre); con VARIAS = grupo colapsable con sus
// sesiones anidadas — la agrupación es la que comunica "esto comparte carpeta", sin chips.
export function WorkspacesPanel({
  activeId, onSwitch,
}: {
  activeId?: string;
  onSwitch: (m: WorkspaceMeta) => void;
}) {
  const { list, create, link, newSession, rename, remove } = useWorkspaces();
  const openSessions = useSessionStore((s) => s.sessions); // para el ● de "abierta ahora"
  const [newName, setNewName] = useState("");
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editName, setEditName] = useState("");
  const [confirmId, setConfirmId] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<string[]>([]); // carpetas con el grupo plegado

  const doCreate = async () => {
    if (!newName.trim()) return;
    const n = newName;
    setNewName("");
    try { onSwitch(await create(n)); } catch { /* ignore */ }
  };

  const saveRename = async (id: string) => {
    setEditingId(null);
    await rename(id, editName);
  };

  const del = async (id: string) => {
    setConfirmId(null);
    await remove(id);
  };

  const openFolder = async () => {
    try {
      const m = await link();
      if (m) onSwitch(m);
    } catch { /* ignore */ }
  };

  // Nueva sesión sobre la misma carpeta: se abre limpia (sin state → selector de router).
  const addSession = async (id: string) => {
    try { onSwitch(await newSession(id)); } catch { /* ignore */ }
  };

  const toggleFolder = (folder: string) =>
    setCollapsed((c) => (c.includes(folder) ? c.filter((f) => f !== folder) : [...c, folder]));

  // Acciones hover de una fila (compartidas entre fila plana y sesión anidada). `withNew`: solo la
  // fila plana ofrece "nueva sesión" acá; en los grupos ese acceso es el + siempre visible del header.
  const rowActions = (w: WorkspaceMeta, withNew: boolean) => (
    confirmId === w.id ? (
      <span className="wsrow__actions wsrow__actions--show">
        <button className="wsrow__act wsrow__act--del" title="Confirmar" onClick={() => del(w.id)}>
          <svg width="13" height="13" viewBox="0 0 16 16" fill="none"><path d="M3 8.5l3.5 3.5L13 4.5" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" /></svg>
        </button>
        <button className="wsrow__act" title="Cancelar" onClick={() => setConfirmId(null)}>
          <svg width="13" height="13" viewBox="0 0 16 16" fill="none"><path d="M4 4l8 8M12 4l-8 8" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" /></svg>
        </button>
      </span>
    ) : (
      <span className="wsrow__actions">
        {withNew && (
          <button className="wsrow__act" title="Nueva sesión sobre esta carpeta" onClick={(e) => { e.stopPropagation(); addSession(w.id); }}>
            <svg width="13" height="13" viewBox="0 0 16 16" fill="none"><path d="M8 3v10M3 8h10" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" /></svg>
          </button>
        )}
        <button className="wsrow__act" title="Renombrar" onClick={(e) => { e.stopPropagation(); setEditingId(w.id); setEditName(w.name); }}>
          <svg width="13" height="13" viewBox="0 0 16 16" fill="none"><path d="M11.5 2.5l2 2L6 12l-2.5.5L4 10l7.5-7.5z" stroke="currentColor" strokeWidth="1.3" strokeLinejoin="round" /></svg>
        </button>
        <button className="wsrow__act wsrow__act--del" title="Eliminar" onClick={(e) => { e.stopPropagation(); setConfirmId(w.id); }}>
          <svg width="13" height="13" viewBox="0 0 16 16" fill="none"><path d="M3 4.5h10M6 4.5V3h4v1.5M5 4.5l.5 8h5l.5-8" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" strokeLinejoin="round" /></svg>
        </button>
      </span>
    )
  );

  const renameInput = (w: WorkspaceMeta) => (
    <input
      className="wsrow__rename" autoFocus value={editName}
      onChange={(e) => setEditName(e.target.value)}
      onKeyDown={(e) => { if (e.key === "Enter") saveRename(w.id); if (e.key === "Escape") setEditingId(null); }}
      onBlur={() => saveRename(w.id)}
    />
  );

  // Fila plana: carpeta con una sola sesión — exactamente el workspace de siempre.
  const flatRow = (w: WorkspaceMeta) => (
    <div key={w.id} className={`wsrow ${activeId === w.id ? "wsrow--active" : ""}`}>
      {editingId === w.id ? renameInput(w) : (
        <button className="wsrow__open" onClick={() => onSwitch(w)}>
          <svg width="15" height="15" viewBox="0 0 16 16" fill="none"><path d="M2 5.5A1.5 1.5 0 013.5 4H6l1.5 1.5H12.5A1.5 1.5 0 0114 7v4.5A1.5 1.5 0 0112.5 13h-9A1.5 1.5 0 012 11.5v-6z" stroke="currentColor" strokeWidth="1.2" strokeLinejoin="round" /></svg>
          <span className="wsrow__name">{w.name}</span>
          {w.managed === false && <span className="wsrow__ext" title={w.folder}>↗</span>}
        </button>
      )}
      {rowActions(w, true)}
    </div>
  );

  // Sesión anidada dentro de un grupo: ● si está abierta ahora + "hace X".
  const childRow = (w: WorkspaceMeta) => {
    const isOpen = openSessions.some((s) => s.meta.id === w.id);
    return (
      <div key={w.id} className={`wsrow wsrow--child ${activeId === w.id ? "wsrow--active" : ""}`}>
        {editingId === w.id ? renameInput(w) : (
          <button className="wsrow__open" onClick={() => onSwitch(w)}>
            <span className={`wsrow__dot ${isOpen ? "wsrow__dot--on" : ""}`} title={isOpen ? "Abierta ahora" : undefined} />
            <span className="wsrow__name">{sessionLabel(w)}</span>
            <span className="wsrow__meta">{ago(w.lastOpened)}</span>
          </button>
        )}
        {rowActions(w, false)}
      </div>
    );
  };

  return (
    <div className="sidebar">
      <div className="sidebar__head">Workspaces · {list.length}</div>
      <div className="sidebar__list">
        {groupByFolder(list).map((g) => g.items.length === 1 ? flatRow(g.items[0]) : (
          <div key={g.folder} className="wsgroup">
            <div className="wsgroup__head">
              <button className="wsgroup__toggle" onClick={() => toggleFolder(g.folder)} title={g.folder}>
                <svg className={`wsgroup__chev ${collapsed.includes(g.folder) ? "" : "wsgroup__chev--open"}`} width="11" height="11" viewBox="0 0 16 16" fill="none"><path d="M6 4l4 4-4 4" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" /></svg>
                <svg width="15" height="15" viewBox="0 0 16 16" fill="none"><path d="M2 5.5A1.5 1.5 0 013.5 4H6l1.5 1.5H12.5A1.5 1.5 0 0114 7v4.5A1.5 1.5 0 0112.5 13h-9A1.5 1.5 0 012 11.5v-6z" stroke="currentColor" strokeWidth="1.2" strokeLinejoin="round" /></svg>
                <span className="wsrow__name">{groupName(g.items)}</span>
                {g.items[0].managed === false && <span className="wsrow__ext" title={g.folder}>↗</span>}
              </button>
              {/* + SIEMPRE visible: el acceso principal a "nueva sesión de esta carpeta" */}
              <button className="wsrow__act wsgroup__add" title="Nueva sesión de esta carpeta" onClick={() => addSession(g.items[0].id)}>
                <svg width="13" height="13" viewBox="0 0 16 16" fill="none"><path d="M8 3v10M3 8h10" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" /></svg>
              </button>
            </div>
            {!collapsed.includes(g.folder) && g.items.map(childRow)}
          </div>
        ))}
      </div>
      <div className="sidebar__newws">
        <input
          value={newName}
          onChange={(e) => setNewName(e.target.value)}
          onKeyDown={(e) => { if (e.key === "Enter") doCreate(); }}
          placeholder="Nuevo workspace…"
        />
        <button onClick={doCreate} disabled={!newName.trim()} title="Crear workspace">
          <svg width="14" height="14" viewBox="0 0 16 16" fill="none"><path d="M8 3v10M3 8h10" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" /></svg>
        </button>
        <button onClick={openFolder} title="Abrir carpeta existente…">
          <svg width="14" height="14" viewBox="0 0 16 16" fill="none"><path d="M2 5.5A1.5 1.5 0 013.5 4H6l1.5 1.5H12.5A1.5 1.5 0 0114 7v4.5A1.5 1.5 0 0112.5 13h-9A1.5 1.5 0 012 11.5v-6z" stroke="currentColor" strokeWidth="1.2" strokeLinejoin="round" /></svg>
        </button>
      </div>
    </div>
  );
}
