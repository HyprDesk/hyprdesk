import { useState } from "react";
import { BrandMark } from "./BrandMark";
import { WindowControls } from "./layout/WindowControls";
import { isMac } from "./platform";
import { dragWindow } from "./layout/drag";
import { type WorkspaceMeta, ago, groupByFolder, groupName, sessionLabel, useWorkspaces } from "./store/workspaces";
import { useSessionStore } from "./store/sessionStore";
import ambientSvg from "./assets/brand/ambient.svg?raw";

export function WorkspaceManager({ onOpen }: { onOpen: (m: WorkspaceMeta) => void }) {
  const { list, create, link, newSession, rename, remove } = useWorkspaces();
  const openSessions = useSessionStore((s) => s.sessions); // keep-alive: puede haber sesiones vivas
  const [name, setName] = useState("");
  const [creating, setCreating] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editName, setEditName] = useState("");
  const [confirmId, setConfirmId] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<string[]>([]); // carpetas con el grupo plegado

  const doCreate = async () => {
    if (!name.trim() || creating) return;
    setCreating(true);
    try { onOpen(await create(name)); } catch (e) { setError(String(e)); setCreating(false); }
  };

  // Abre una carpeta EXTERNA existente (proyecto real) como workspace enlazado.
  const openFolder = async () => {
    try {
      const meta = await link();
      if (meta) onOpen(meta);
    } catch (e) { setError(String(e)); }
  };

  const saveRename = async (id: string) => {
    setEditingId(null);
    await rename(id, editName);
  };

  const doRemove = async (id: string) => {
    setConfirmId(null);
    await remove(id);
  };

  // Nueva sesión sobre la misma carpeta: se abre limpia (sin state → selector de router).
  const addSession = async (id: string) => {
    try { onOpen(await newSession(id)); } catch (e) { setError(String(e)); }
  };

  const toggleFolder = (folder: string) =>
    setCollapsed((c) => (c.includes(folder) ? c.filter((f) => f !== folder) : [...c, folder]));

  // Acciones hover de un item (fila plana y sesión anidada comparten renombrar/eliminar; la fila
  // plana suma "nueva sesión" — en los grupos ese acceso es el + siempre visible del header).
  const itemActions = (w: WorkspaceMeta, withNew: boolean) => (
    confirmId === w.id ? (
      <span className="welcome__item-actions welcome__item-actions--show">
        <span className="welcome__confirm-txt">¿Borrar?</span>
        <button className="welcome__act welcome__act--del" title="Confirmar"
          onClick={(e) => { e.stopPropagation(); doRemove(w.id); }}>
          <svg width="14" height="14" viewBox="0 0 16 16" fill="none"><path d="M3 8.5l3.5 3.5L13 4.5" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round"/></svg>
        </button>
        <button className="welcome__act" title="Cancelar"
          onClick={(e) => { e.stopPropagation(); setConfirmId(null); }}>
          <svg width="14" height="14" viewBox="0 0 16 16" fill="none"><path d="M4 4l8 8M12 4l-8 8" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round"/></svg>
        </button>
      </span>
    ) : (
      <span className="welcome__item-actions">
        {withNew && (
          <button className="welcome__act" title="Nueva sesión sobre esta carpeta"
            onClick={(e) => { e.stopPropagation(); addSession(w.id); }}>
            <svg width="14" height="14" viewBox="0 0 16 16" fill="none"><path d="M8 3v10M3 8h10" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round"/></svg>
          </button>
        )}
        <button className="welcome__act" title="Renombrar"
          onClick={(e) => { e.stopPropagation(); setEditingId(w.id); setEditName(w.name); }}>
          <svg width="14" height="14" viewBox="0 0 16 16" fill="none"><path d="M11.5 2.5l2 2L6 12l-2.5.5L4 10l7.5-7.5z" stroke="currentColor" strokeWidth="1.3" strokeLinejoin="round"/></svg>
        </button>
        <button className="welcome__act welcome__act--del" title="Eliminar"
          onClick={(e) => { e.stopPropagation(); setConfirmId(w.id); }}>
          <svg width="14" height="14" viewBox="0 0 16 16" fill="none"><path d="M3 4.5h10M6 4.5V3h4v1.5M5 4.5l.5 8h5l.5-8" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" strokeLinejoin="round"/></svg>
        </button>
      </span>
    )
  );

  const renameInput = (w: WorkspaceMeta) => (
    <input
      className="welcome__rename"
      autoFocus
      value={editName}
      onChange={(e) => setEditName(e.target.value)}
      onKeyDown={(e) => {
        if (e.key === "Enter") saveRename(w.id);
        if (e.key === "Escape") setEditingId(null);
      }}
      onBlur={() => saveRename(w.id)}
    />
  );

  // Item plano: carpeta con una sola sesión — el workspace de siempre, sin ruido extra.
  const flatItem = (w: WorkspaceMeta) => (
    <div key={w.id} className="welcome__item">
      {editingId === w.id ? renameInput(w) : (
        <button className="welcome__item-open" onClick={() => onOpen(w)} title={w.folder}>
          <span className="welcome__item-icon">
            <svg width="15" height="15" viewBox="0 0 16 16" fill="none"><path d="M2 5.5A1.5 1.5 0 013.5 4H6l1.5 1.5H12.5A1.5 1.5 0 0114 7v4.5A1.5 1.5 0 0112.5 13h-9A1.5 1.5 0 012 11.5v-6z" stroke="currentColor" strokeWidth="1.3" strokeLinejoin="round" /></svg>
          </span>
          <span className="welcome__item-name">{w.name}</span>
          {w.managed === false && <span className="welcome__ext" title={w.folder}>externo</span>}
          <span className="welcome__item-meta">{ago(w.lastOpened)}</span>
        </button>
      )}
      {itemActions(w, true)}
    </div>
  );

  // Sesión anidada dentro de un grupo: ● si está abierta ahora + "hace X".
  const childItem = (w: WorkspaceMeta) => {
    const isOpen = openSessions.some((s) => s.meta.id === w.id);
    return (
      <div key={w.id} className="welcome__item welcome__item--child">
        {editingId === w.id ? renameInput(w) : (
          <button className="welcome__item-open" onClick={() => onOpen(w)} title={w.folder}>
            <span className={`welcome__dot ${isOpen ? "welcome__dot--on" : ""}`} title={isOpen ? "Abierta ahora" : undefined} />
            <span className="welcome__item-name">{sessionLabel(w)}</span>
            <span className="welcome__item-meta">{ago(w.lastOpened)}</span>
          </button>
        )}
        {itemActions(w, false)}
      </div>
    );
  };

  return (
    <div className="welcome">
      <div className="welcome__ambient" aria-hidden dangerouslySetInnerHTML={{ __html: ambientSvg }} />
      {/* Franja de arrastre del home (no tiene titlebar). En Windows/Linux la ventana es frameless y
          además lleva los controles flotantes; en macOS los traffic lights son nativos, pero la franja
          hace falta IGUAL: WKWebView ignora `-webkit-app-region`, así que sin esto no había forma de
          mover la ventana desde el home. */}
      <div className="home-caption" onMouseDown={dragWindow} />
      {!isMac && <div className="home-wctl"><WindowControls /></div>}
      <div className="welcome__inner">
        <header className="welcome__hero">
          <div className="welcome__logo">
            <BrandMark size={30} />
          </div>
          <div>
            <h1 className="welcome__name">HyprDesk</h1>
            <p className="welcome__tag">Orquestá un equipo de agentes de IA de código, en tu escritorio.</p>
          </div>
        </header>

        <div className="welcome__cols">
          <section className="welcome__col">
            <h2 className="welcome__h">Empezar</h2>
            <div className="welcome__new">
              <input
                value={name}
                onChange={(e) => setName(e.target.value)}
                onKeyDown={(e) => { if (e.key === "Enter") doCreate(); }}
                placeholder="Nombre del nuevo workspace…"
                disabled={creating}
              />
              <button className="welcome__create" onClick={doCreate} disabled={creating || !name.trim()}>
                {creating ? "…" : "Crear"}
              </button>
            </div>
            <button className="welcome__action" onClick={openFolder}>
              <svg width="16" height="16" viewBox="0 0 16 16" fill="none"><path d="M2 5.5A1.5 1.5 0 013.5 4H6l1.5 1.5H12.5A1.5 1.5 0 0114 7v4.5A1.5 1.5 0 0112.5 13h-9A1.5 1.5 0 012 11.5v-6z" stroke="currentColor" strokeWidth="1.3" strokeLinejoin="round" /></svg>
              <span>Abrir una carpeta existente…</span>
            </button>
            <p className="welcome__note">Cada workspace es su propia carpeta con su router y sus workers.</p>
            {error && <div className="welcome__error">{error}</div>}
          </section>

          <section className="welcome__col">
            <h2 className="welcome__h">Reciente</h2>
            {list.length === 0 && <div className="welcome__empty">Todavía no tenés workspaces. Creá o abrí uno a la izquierda.</div>}
            <div className="welcome__list">
              {groupByFolder(list).map((g) => g.items.length === 1 ? flatItem(g.items[0]) : (
                <div key={g.folder} className="welcome__group">
                  <div className="welcome__group-head">
                    <button className="welcome__group-toggle" onClick={() => toggleFolder(g.folder)} title={g.folder}>
                      <svg className={`wsgroup__chev ${collapsed.includes(g.folder) ? "" : "wsgroup__chev--open"}`} width="11" height="11" viewBox="0 0 16 16" fill="none"><path d="M6 4l4 4-4 4" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" /></svg>
                      <span className="welcome__item-icon">
                        <svg width="15" height="15" viewBox="0 0 16 16" fill="none"><path d="M2 5.5A1.5 1.5 0 013.5 4H6l1.5 1.5H12.5A1.5 1.5 0 0114 7v4.5A1.5 1.5 0 0112.5 13h-9A1.5 1.5 0 012 11.5v-6z" stroke="currentColor" strokeWidth="1.3" strokeLinejoin="round" /></svg>
                      </span>
                      <span className="welcome__item-name">{groupName(g.items)}</span>
                      {g.items[0].managed === false && <span className="welcome__ext" title={g.folder}>externo</span>}
                    </button>
                    {/* + SIEMPRE visible: el acceso principal a "nueva sesión de esta carpeta" */}
                    <button className="welcome__act welcome__group-add" title="Nueva sesión de esta carpeta"
                      onClick={() => addSession(g.items[0].id)}>
                      <svg width="14" height="14" viewBox="0 0 16 16" fill="none"><path d="M8 3v10M3 8h10" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round"/></svg>
                    </button>
                  </div>
                  {!collapsed.includes(g.folder) && g.items.map(childItem)}
                </div>
              ))}
            </div>
          </section>
        </div>
      </div>
    </div>
  );
}
