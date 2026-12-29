# Detección automática de ficheros delimitados (CSV/TSV/pipe/`;`)

El parser `auto` nunca detecta ficheros delimitados por `;`, `,`, tabulador o
`|`: hoy se abren como texto plano aunque existe el parser `dsv`. Se añade la
detección automática y la fusión de columnas fecha + hora separadas.

## Specs

- S1 — El usuario pide, literalmente: «he intentado abrir
  `K:\Traductor\logs\traductor.log` pero no me detecta el formato csv con ";"
  de separador com un formato de fichero de log».
- S2 — El fichero observado contiene, en dos líneas (CRLF), seis columnas
  separadas por `;`: fecha, hora, nivel, campo vacío, módulo y mensaje:
  `2026-12-29;11:37:09;info;;test_logging_csv.py;arranque`.
- S3 — **Detección automática del delimitador.** Cuando el parser `auto` llega a
  la rama «sin instante al principio de línea» (`con_instante == 0` en
  `build_parser`), antes de caer en texto plano debe probar `detect_delimiter`:
  para cada delimitador candidato en orden `;`, tabulador, `|`, `,`, cuenta las
  columnas de cada línea. Un delimitador encaja cuando al menos el 60 % de las
  líneas lo contiene (≥ 2 columnas) y la cantidad de columnas más repetida cubre
  al menos el 80 % de esas líneas. Para la coma se exige además ≥ 3 columnas, para
  no confundir la coma de los milisegundos de log4net (`08:19:59,826`). Si encaja,
  se abre con `DsvParser::with_detection(delim, &sample)`. Los columnizers
  (json, clf, log4jxml, glassfish, websphere, squarebracket) y logfmt se prueban
  antes y mantienen prioridad.
- S4 — **Fusión fecha + hora.** En `DsvParser`, una columna de solo fecha
  (`2026-12-29`) seguida inmediatamente de una columna de solo hora (`11:37:09`)
  debe producir un único instante correcto con la fecha del fichero, nunca la
  fecha de hoy. La columna de fecha no se emite como campo visible.
- S5 — **Sin regresiones.** Las líneas log4net y el texto libre/YAML no deben
  detectarse como `dsv`. El parser `dsv` con una única columna de instante
  completo (p. ej. calibre con `2026-07-07 12:09:30 | INFO | …`) sigue
  funcionando igual.
- S6 — El nivel de la columna `info` se reconoce como `Info`.
- S7 — Sin cambio de contrato: el nombre `dsv`, la opción manual `delimiter` y
  los nombres de parser de `OpenOptions` quedan como están.

## Tasks

- T1 — `detect_delimiter` en `parser.rs` + pruebas unitarias (S3, S5).
- T2 — Fusión fecha + hora en `DsvParser` (papel `Date`, helpers de fecha y hora)
  + pruebas unitarias (S4, S5, S6, S7).
- T3 — Enganchar la detección en `build_parser` (rama `con_instante == 0`) y
  prueba de integración con el contenido exacto de S2 (S2, S3, S6).
- T4 — `cargo test` y `npm run build` en verde; nota en `CHANGELOG.md`
  (`[Unreleased]` → `### Añadido`) y ajuste en `SPEC.md` si la tabla de parsers
  lo pide (S1–S7).

## Log

- L1 — 2026-12-29: «he intentado abrir K:\Traductor\logs\traductor.log pero no
  me detecta el formato csv con ";" de separador com un formato de fichero de
  log». Evidencia: dos líneas `2026-12-29;11:37:09;info;;test_logging_csv.py;arranque`.
- L2 — Implementado T1–T4 por el writer (RED 5 fallos → GREEN). Verificador
  independiente: correcto, sin regresiones; pidió prueba de prioridad de
  columnizers/logfmt, añadida. Verificación: `cargo test --lib` 102 passed y
  `npm run build` en verde.
- L3 — Commit `8fcabc9` en `feat/deteccion-dsv`.
