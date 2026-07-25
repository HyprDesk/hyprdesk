// CodeMirror vive acá y NO en FileTile a propósito: este módulo entra por `import()` dinámico, así
// que Vite lo saca del bundle inicial — 636 KB que antes pagaba en el arranque TODO el mundo,
// incluidos los que nunca abren un archivo. Si volvés a importar algo de @codemirror/* con un
// import normal desde un componente, el code-splitting se deshace EN SILENCIO: el bundler no avisa,
// el chunk simplemente vuelve a engordar. (`import type` sí es seguro: TS lo borra al compilar.)
import {
  EditorView, keymap, lineNumbers, highlightActiveLine, highlightActiveLineGutter,
  drawSelection, dropCursor,
} from "@codemirror/view";
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { indentOnInput, bracketMatching } from "@codemirror/language";
import { oneDark } from "@codemirror/theme-one-dark";
import { javascript } from "@codemirror/lang-javascript";
import { css as cssLang } from "@codemirror/lang-css";
import { html } from "@codemirror/lang-html";
import { json } from "@codemirror/lang-json";
import { markdown } from "@codemirror/lang-markdown";
import { python } from "@codemirror/lang-python";
import { rust } from "@codemirror/lang-rust";
import type { Extension } from "@codemirror/state";

type MountOpts = {
  host: HTMLElement;
  doc: string;
  path: string;
  onSave: () => void;
  onChange: (doc: string) => void;
};

// Lenguaje CodeMirror por extensión (solo los lang-* instalados; resto sin resaltado).
function langFor(path: string): Extension {
  const ext = (path.split(".").pop() || "").toLowerCase();
  switch (ext) {
    case "js": case "jsx": case "cjs": case "mjs": return javascript({ jsx: true });
    case "ts": return javascript({ typescript: true });
    case "tsx": return javascript({ typescript: true, jsx: true });
    case "css": return cssLang();
    case "html": case "htm": return html();
    case "json": return json();
    case "md": case "markdown": return markdown();
    case "py": return python();
    case "rs": return rust();
    default: return [];
  }
}

export function mount({ host, doc, path, onSave, onChange }: MountOpts): EditorView {
  return new EditorView({
    doc,
    parent: host,
    extensions: [
      lineNumbers(),
      highlightActiveLineGutter(),
      highlightActiveLine(),
      history(),
      drawSelection(),
      dropCursor(),
      indentOnInput(),
      bracketMatching(),
      keymap.of([
        { key: "Mod-s", preventDefault: true, run: () => { onSave(); return true; } },
        ...defaultKeymap,
        ...historyKeymap,
        indentWithTab,
      ]),
      oneDark,
      langFor(path),
      EditorView.updateListener.of((u) => {
        if (u.docChanged) {
          onChange(u.state.doc.toString());
        }
      }),
    ],
  });
}
