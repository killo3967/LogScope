# Soporte de ficheros `.etl` (ETW / Event Tracing for Windows)

Los `.etl` son trazas ETW binarias, distintas de los `.evtx`. Se leen por
`OpenTrace`/`ProcessTrace` (advapi32) y se decodifican con TDH (`tdh.dll`).
Hoy LogScope los trata como texto y salen basura.

## Specs

- S1 — El usuario pide, literalmente: «¿has incluido los etl tambien?» y «las
  mismas opciones que con los evtx» (tail en vivo desde el principio y columnas
  completas), y para el mensaje: «Decodificación completa (como tracerpt)».
  Fichero de partida: `C:\Windows\System32\LogFiles\WMI\NetCore.etl`.
- S2 — Lectura por `OpenTrace`/`ProcessTrace` de `advapi32.dll` con callback de
  `EVENT_RECORD`; decodificación con TDH de `tdh.dll` (`TdhGetEventInformation`,
  `TdhGetPropertySize`, `TdhFormatProperty` y, si hace falta para WPP,
  `TdhLoadManifest`/`TdhGetWppProperty`). FFI crudo, sin dependencias nuevas.
- S3 — Columnas completas: `Time`, `Level` (nombre), `Provider` (nombre),
  `EventId`, `Task`, `Opcode`, `Keyword`, `Process`, `Thread`, `Message`
  (mensaje/propiedades formateados).
- S4 — Tail en vivo por **sondeo** (releer el `.etl` y añadir eventos con marca
  de tiempo posterior a la última vista), no hay push como en `.evtx`.
- S5 — Errores legibles del catálogo + i18n (6 idiomas).
- S6 — Pruebas: unitarias del parser/columnas y de integración `#[ignore]`
  contra un `.etl` real.

## Tasks

- T1 — Spike + FFI de lectura (`OpenTrace`/`ProcessTrace`) y decodificación TDH
  sobre `NetCore.etl`; decide el formato canónico de línea (S2, S3).
- T2 — `EtlParser` + columnas (parsea la línea canónica) + pruebas (S3, S6).
- T3 — Integración de apertura en `lib.rs` (detección `.etl`) (S2).
- T4 — Tail por sondeo en `tail.rs` (S4).
- T5 — Errores + i18n (S5).
- T6 — Documentación (`README.md`, `CHANGELOG.md`, `SPEC.md`) (S1-S6).

## Log

- L1 — 2026-12-29: «¿has incluido los etl tambien?» … «las mismas opciones que
  con los evtx» … «Decodificación completa (como tracerpt)». Fichero de partida
  `C:\Windows\System32\LogFiles\WMI\NetCore.etl`.
- L2 — Implementado T1-T6. Verificador independiente: apto tras un ajuste
  (error de `ProcessTrace` envuelto en `etl_open_failed` y test de tail robusto
  ante traza circular viva); corregido. Verificación final: `cargo test --lib`
  130 passed y `npm run build` en verde.
- L3 — Commit `fadcc4f` en `feat/soporte-evtx` (un solo commit de ~1790 líneas
  autorizadas: FFI + parser van juntos por interdependencia).
