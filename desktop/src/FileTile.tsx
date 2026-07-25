// Tile editor de archivos (tipo VSC). CodeMirror 6, LAZY-MOUNTED: el EditorView solo existe
// mientras el tile está visible (no montamos CM en tiles ocultos → evita el lag de antes). El
// buffer y el estado "sin guardar" persisten en refs, así ocultar/mostrar no pierde ediciones.
// Cargar: read_file · Guardar (⌘/Ctrl+S): write_file.
import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { hk } from "./platform";
import type { EditorView } from "@codemirror/view";
import { useUiStore } from "./store/uiStore";

type Props = {
  id: string;
  title: string;
  filePath: string;
  active: boolean;
  canClose: boolean;
  maximized: boolean;
  hidden?: boolean;
  onFocus: (id: string) => void;
  onClose: (id: string) => void;
  onToggleMax: (id: string) => void;
};

export function FileTile({ id, title, filePath, active, canClose, maximized, hidden, onFocus, onClose, onToggleMax }: Props) {
  const hostRef = useRef<HTMLDivElement>(null);
  const viewRef = useRef<EditorView | null>(null);
  const docRef = useRef<string>("");   // buffer actual (fuente de verdad cuando CM no está montado)
  const savedRef = useRef<string>(""); // último contenido guardado en disco
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [dirty, setDirty] = useState(false);
  const setToast = useUiStore((s) => s.setToast);
  // En un ref y no en las deps del efecto: cambiar de tile activo no tiene por qué remontar el
  // editor (perdería el undo y el scroll), pero el foco async sí necesita el valor de AHORA.
  const activeRef = useRef(active);
  activeRef.current = active;

  // Guardar a disco (⌘S o botón). Lee el buffer actual desde el ref.
  const doSave = useCallback(async () => {
    if (!filePath) return;
    const content = viewRef.current ? viewRef.current.state.doc.toString() : docRef.current;
    try {
      await invoke("write_file", { path: filePath, content });
      docRef.current = content;
      savedRef.current = content;
      setDirty(false);
      setToast(`Guardado ${title}`);
    } catch (e) {
      setToast(`No se pudo guardar: ${String(e)}`);
    }
  }, [filePath, title, setToast]);

  // Cargar el archivo cuando cambia la ruta.
  useEffect(() => {
    let cancelled = false;
    setLoaded(false);
    setError(null);
    invoke<string>("read_file", { path: filePath })
      .then((c) => { if (cancelled) return; docRef.current = c; savedRef.current = c; setDirty(false); setLoaded(true); })
      .catch((e) => { if (cancelled) return; setError(String(e)); });
    return () => { cancelled = true; };
  }, [filePath]);

  // Montar CodeMirror SOLO cuando el tile está visible; destruirlo (preservando el buffer) al ocultar.
  useEffect(() => {
    if (hidden || !loaded || error || !hostRef.current) return;
    const host = hostRef.current;
    let view: EditorView | null = null;
    let cancelled = false;

    import("./editor/codemirror").then(({ mount }) => {
      // Entre el `import()` y su resolución el tile pudo ocultarse o cerrarse. Sin esta guarda
      // montaríamos un editor sobre un host muerto y su cleanup ya habría pasado de largo: un
      // EditorView vivo, invisible y sin nadie que lo destruya.
      if (cancelled) return;
      view = mount({
        host,
        doc: docRef.current,
        path: filePath,
        onSave: () => void doSave(),
        onChange: (doc) => {
          docRef.current = doc;
          setDirty(doc !== savedRef.current);
        },
      });
      viewRef.current = view;
      // El foco llega ASÍNCRONO, así que puede aterrizar cuando el usuario ya está tipeando en
      // otro tile (cerrar la paleta desoculta este editor sin volverlo el activo). Solo lo tomamos
      // si el tile sigue siendo el activo: robar el teclado a mitad de una frase es peor que no
      // enfocar.
      if (activeRef.current) view.focus();
    }).catch((e) => {
      // Sin esto el chunk que no carga deja el tile en blanco con el botón de guardar activo: el
      // editor nunca aparece, no hay error, y el usuario cree que el archivo está vacío.
      if (!cancelled) setError(`No se pudo cargar el editor: ${String(e)}`);
    });

    return () => {
      cancelled = true;
      if (!view) return;
      docRef.current = view.state.doc.toString(); // preservar ediciones al desmontar/ocultar
      view.destroy();
      viewRef.current = null;
    };
  }, [hidden, loaded, error, filePath, doSave]);

  const cls = ["tile", "tile--code", "tile--file", active ? "tile--active" : ""].join(" ").trim();

  return (
    <div className={cls} onMouseDown={() => onFocus(id)}>
      <div className="tile__header" onDoubleClick={() => onToggleMax(id)}>
        <span className="tile__dots"><i /><i /><i /></span>
        <span className="tile__badge tile__badge--file">FILE</span>
        <span className="tile__title">{title}{dirty && <span className="tile__dirty" title="Sin guardar"> ●</span>}</span>
        <span className="tile__controls">
          <button className="tctl" title={`Guardar (${hk("S")})`} onClick={(e) => { e.stopPropagation(); void doSave(); }}>
            <svg width="11" height="11" viewBox="0 0 12 12" fill="none"><path d="M2 2h6l2 2v6H2z" stroke="currentColor" strokeWidth="1.2" strokeLinejoin="round" /><path d="M4 2v3h3M4 8h4" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" /></svg>
          </button>
          <button className="tctl" title={maximized ? "Restaurar" : "Maximizar"} onClick={(e) => { e.stopPropagation(); onToggleMax(id); }}>
            <svg width="11" height="11" viewBox="0 0 12 12" fill="none"><rect x="1.5" y="1.5" width="9" height="9" rx="2" stroke="currentColor" strokeWidth="1.3" /></svg>
          </button>
          <button className="tctl tctl--close" title="Cerrar" disabled={!canClose} onClick={(e) => { e.stopPropagation(); if (canClose) onClose(id); }}>
            <svg width="11" height="11" viewBox="0 0 12 12" fill="none"><path d="M3 3l6 6M9 3l-6 6" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" /></svg>
          </button>
        </span>
      </div>
      <div className="tile__body tile__body--file">
        {error
          ? <div className="filetile__err">No se pudo abrir el archivo (¿binario o no-UTF8?).<br />{error}</div>
          : <div className="filetile__cm" ref={hostRef} />}
      </div>
    </div>
  );
}
