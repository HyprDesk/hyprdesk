// Los tests corren en node, sin DOM — a propósito: lo que vale la pena probar del frontend es la
// lógica de los stores, y montar jsdom para eso sería traer un navegador entero para leer una clave.
// Lo único que hace falta es `localStorage`, porque uiStore lo lee AL IMPORTARSE (layout persistido)
// y cualquier test que toque un store lo arrastra por la cadena de imports.
const guardado = new Map<string, string>();
globalThis.localStorage = {
  getItem: (k: string) => guardado.get(k) ?? null,
  setItem: (k: string, v: string) => void guardado.set(k, String(v)),
  removeItem: (k: string) => void guardado.delete(k),
  clear: () => guardado.clear(),
  key: (i: number) => [...guardado.keys()][i] ?? null,
  get length() { return guardado.size; },
} as Storage;
