# Soporte nativo de `.evtx` (visor de eventos de Windows)

Los ficheros `.evtx` de `C:\Windows\System32\winevt\Logs\` dan error 5 al
abrirlos con `File::open` (el servicio los bloquea). Se añade lectura por la
API de Windows (`wevtapi.dll`) y tail en vivo, con columnas completas.

## Specs

- S1 — El usuario pide, literalmente: «¿puede abrir este programa ficheros de
  eventos de windows?» y «me gustaria … me dice que los ficheros dan acceso
  denegado (os error 5). lo que he intentado abrir estan en la ruta
  "C:\Windows\System32\winevt\Logs\"».
- S2 — Acceso por la API de eventos (`EvtQuery`/`EvtNext`/`EvtRender`/
  `EvtFormatMessage` de `wevtapi.dll`), nunca `File::open`. FFI crudo, sin
  dependencias nuevas (mismo patrón que `fsbrowse.rs`).
- S3 — Al abrir un `.evtx`, cada evento se renderiza a una línea XML
  (`EvtRenderEventXml`) con un `<Message>` inyectado (salida de
  `EvtFormatMessage`, escapada). `parser_name()` devuelve `"evtx"`.
- S4 — Columnas completas: `Time`, `Level`, `Id`, `Provider`, `Channel`,
  `Task`, `Opcode`, `Keywords`, `Computer`, `User`, `Process`, `Thread`,
  `Message`. Mapeo de nivel numérico → LogScope: 1→Fatal, 2→Error, 3→Warn,
  4→Info, 5→Trace, 0→Info.
- S5 — Tail en vivo desde el principio. Mecanismo a decidir en el spike:
  sondeo con marcador (`EvtCreateBookmark`/`EvtSeek`) o `EvtSubscribe` por
  canal. Emite `log://appended` como el tail de texto.
- S6 — `Security.evtx` sin permisos de administrador → error legible del
  catálogo, no un `io` genérico.
- S7 — Pruebas: unitarias del parser y del mapeo (en CI); integración contra
  un `.evtx` real con `#[ignore]` (como `formatos_reales.rs`).

## Tasks

- T1 — `evtx.rs`: FFI a wevtapi + `read_events(path)` + spike que decide el
  mecanismo de tail (S2, S3, S5).
- T2 — `evtx_parser.rs`: `EvtxParser` (LogParser) + mapeo de nivel + pruebas
  unitarias (S3, S4, S7).
- T3 — `lib.rs`: detectar `.evtx` y cargar vía API en vez de `File::open`
  (S2, S3).
- T4 — `tail.rs`: tail en vivo para fuentes `.evtx` (S5).
- T5 — Errores en `src/textos.ts` + 6 idiomas (S6).
- T6 — Documentación (`README.md`, `CHANGELOG.md`, `SPEC.md`) + prueba de
  integración `#[ignore]` (S7).

## Log

- L1 — 2026-12-29: «¿puede abrir este programa ficheros de eventos de windows?»
  … «me gustaria … acceso denegado (os error 5) … C:\Windows\System32\winevt\Logs\».
  Decisiones: tail en vivo desde el principio y columnas completas.
- L2 — Implementado T1-T6. Verificador independiente: 2 bloqueantes en evtx.rs
  (fallback al canal vivo ante fichero corrupto; sin traducir `%4`→`/`) y 1 fuga
  de handles en error; corregidos. Verificación final: `cargo test --lib`
  118 passed y `npm run build` en verde.
- L3 — Commit `1649717` en `feat/soporte-evtx` (un solo commit de ~1470 líneas
  autorizadas: la FFI de `evtx.rs` y el parser van juntos por interdependencia).
