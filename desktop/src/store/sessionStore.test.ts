// El tile de navegador que maneja un agente (open_url). Es lógica de store pura, sin DOM: se puede
// probar entera, y conviene, porque las tres reglas de acá se pagaron con bugs de verdad.
import { describe, expect, it, beforeEach } from "vitest";
import { useSessionStore } from "./sessionStore";
import { MAX_TILES, agentBrowserId } from "./sessionModel";
import type { Term, WsSession } from "../types";

const sesion = (routerId: string, terms: Term[] = []): WsSession =>
  ({
    meta: { id: "ws1", name: "ws", folder: "/proj", lastOpened: 0, managed: false, session: "" },
    terms, routerId, activeId: routerId, routerWidth: 50, maxId: null, needsRouter: false,
    launchError: null, profiles: [],
  }) as unknown as WsSession;

const terms = () => useSessionStore.getState().sessions[0].terms;

describe("openAgentBrowser", () => {
  beforeEach(() => {
    useSessionStore.setState({ sessions: [sesion("r1")], currentId: "ws1" });
  });

  it("abre el tile del agente en la sesión de SU router", () => {
    useSessionStore.getState().openAgentBrowser("r1", "w1", "http://localhost:3100");
    expect(terms()).toHaveLength(1);
    expect(terms()[0].id).toBe(agentBrowserId("w1"));
    expect(terms()[0].kind).toBe("browser");
    expect(terms()[0].url).toBe("http://localhost:3100");
  });

  // El id es determinístico porque el backend le habla a la webview `browser-<id>` sin preguntar
  // cuál se creó. Si el id dependiera de la url o de un uuid, read_page no encontraría nada.
  it("un agente que navega varias veces reusa SU tile, no acumula uno por url", () => {
    const open = useSessionStore.getState().openAgentBrowser;
    open("r1", "w1", "http://localhost:3100");
    open("r1", "w1", "http://localhost:1420");
    open("r1", "w1", "http://localhost:5173");
    expect(terms()).toHaveLength(1);
    expect(terms()[0].url).toBe("http://localhost:5173");
  });

  // `gen` es el truco de revivir: cambiarlo remonta el tile. Remontar DESTRUYE la webview nativa, y
  // volver a crearla es la carrera que dejaba el tile mudo para siempre (browser_close aterrizando
  // después de browser_open). La navegación la hace el backend sobre la webview viva.
  it("re-navegar NO toca `gen` — remontar el tile mataría la webview", () => {
    const open = useSessionStore.getState().openAgentBrowser;
    open("r1", "w1", "http://localhost:3100");
    const gen = terms()[0].gen;
    open("r1", "w1", "http://localhost:1420");
    expect(terms()[0].gen).toBe(gen);
  });

  // Un agente de OTRO workspace no puede abrir un tile en este: el evento se rutea por routerId.
  it("ignora a un agente cuyo router no es el de esta sesión", () => {
    useSessionStore.getState().openAgentBrowser("otro-router", "w1", "http://localhost:3100");
    expect(terms()).toHaveLength(0);
  });

  // Sin lugar no se abre nada y el backend contesta su propio error: es preferible a tirar un tile
  // del usuario para hacerle sitio a un agente.
  it("respeta el techo de tiles en vez de desalojar a alguien", () => {
    const llenos = Array.from({ length: MAX_TILES }, (_, i) => ({ id: `t${i}`, title: "t", role: "worker" }) as Term);
    useSessionStore.setState({ sessions: [sesion("r1", llenos)], currentId: "ws1" });
    useSessionStore.getState().openAgentBrowser("r1", "w1", "http://localhost:3100");
    expect(terms()).toHaveLength(MAX_TILES);
    expect(terms().some((t) => t.id === agentBrowserId("w1"))).toBe(false);
  });
});
