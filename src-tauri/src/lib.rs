pub mod columnizers;
pub mod encoding;
pub mod etl;
pub mod etl_parser;
pub mod evtx;
pub mod evtx_parser;
pub mod filtro;
pub mod fsbrowse;
pub mod index;
pub mod model;
pub mod parser;
mod tail;

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::index::{EntryTable, Filters, LogSet, Source};
use crate::model::Row;
use crate::parser::{
    AutoParser, BasicParser, DsvParser, LogParser, LogfmtParser, PatternParser, Role,
};
use crate::columnizers::{
    ClfParser, GlassfishParser, JsonParser, Log4jXmlParser, SquareBracketParser, WebsphereParser,
};

const HEAD: usize = 64 * 1024;
const CHUNK: usize = 1024 * 1024;

/// Error del núcleo hacia la interfaz: un JSON compacto
/// `{"code":"<código>","params":{"nombre":"valor"}}`. La interfaz compone la
/// frase visible con la clave `error.<código>` del catálogo de textos, así que
/// aquí no se guarda texto traducible. Los parámetros son siempre cadenas.
///
/// Los fallos del sistema (`std::io`, `serde`…) se envían como
/// `{"code":"io","params":{"message":"texto original"}}` para no perder el
/// detalle que solo el sistema sabe explicar.
pub(crate) fn error_json(code: &str, params: &[(&str, &str)]) -> String {
    let mut objeto = serde_json::Map::new();
    let mut valores = serde_json::Map::new();
    for (nombre, valor) in params {
        valores.insert(
            (*nombre).to_string(),
            serde_json::Value::String((*valor).to_string()),
        );
    }
    objeto.insert(
        "code".to_string(),
        serde_json::Value::String(code.to_string()),
    );
    objeto.insert("params".to_string(), serde_json::Value::Object(valores));
    serde_json::Value::Object(objeto).to_string()
}

/// Envuelve el mensaje de una operación del sistema sin reinterpretarlo.
pub(crate) fn error_io(message: impl ToString) -> String {
    let texto = message.to_string();
    error_json("io", &[("message", texto.as_str())])
}

pub struct Session {
    pub id: String,
    /// Primer fichero de la sesión: junto a él se escribe la exportación.
    pub path: PathBuf,
    /// Todas las fuentes de la sesión, en el mismo orden que
    /// `LogSet::sources`: es lo que sigue el tail en vivo.
    pub paths: Vec<PathBuf>,
    pub set: Arc<Mutex<LogSet>>,
    pub tail_stop: Arc<AtomicBool>,
    pub tail_running: Arc<AtomicBool>,
}

impl Session {
    fn new(id: String, paths: Vec<PathBuf>, set: LogSet) -> Arc<Session> {
        let path = paths.first().cloned().unwrap_or_default();
        Arc::new(Session {
            id,
            path,
            paths,
            set: Arc::new(Mutex::new(set)),
            tail_stop: Arc::new(AtomicBool::new(false)),
            tail_running: Arc::new(AtomicBool::new(false)),
        })
    }
}

fn lock_set(session: &Session) -> std::sync::MutexGuard<'_, LogSet> {
    match session.set.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

#[derive(Default)]
pub struct AppState {
    sessions: Mutex<HashMap<String, Arc<Session>>>,
}

#[derive(Debug, Deserialize)]
pub struct OpenOptions {
    pub path: String,
    /// `auto` (por defecto), `basic`, `dsv` o `pattern`.
    pub parser: Option<String>,
    pub pattern: Option<String>,
    pub delimiter: Option<String>,
    /// Papel de cada sub-línea de la entrada, fijado a mano:
    /// `time | level | thread | tag | logger | message | ignore`.
    pub mapping: Option<Vec<String>>,
    /// Codificación del fichero: `auto` (por defecto) o una forzada.
    #[serde(default)]
    pub encoding: Option<String>,
    /// Zona horaria del fichero: desplazamiento fijo en minutos respecto de UTC
    /// (`zonaHoraria: 120` = UTC+2, `-300` = UTC-5). Ausente o `null` = la zona
    /// del equipo. No cambia los dígitos que se muestran: solo el instante real
    /// con el que se ordenan y se combinan las fuentes.
    #[serde(default, rename = "zonaHoraria")]
    pub zona_horaria: Option<i32>,
}

#[derive(Serialize)]
pub struct OpenResult {
    pub session_id: String,
    pub parser: String,
    /// Codificación con la que se ha leído, ya resuelta (`utf16le`, `windows1252`…).
    pub encoding: String,
    pub entries: usize,
    pub bytes: u64,
    /// Solo los campos que el fichero trae de verdad.
    pub fields: Vec<String>,
    /// Ficheros que forman la sesión (uno o varios si están combinados).
    pub sources: Vec<String>,
    pub merged: bool,
    /// Sub-líneas de la primera entrada, para el editor de columnas.
    pub sample_lines: Vec<String>,
    /// Propuesta de papel por sub-línea.
    pub proposed_mapping: Vec<String>,
    /// Zona horaria aplicada a las fuentes, en minutos respecto de UTC.
    /// `None` = la del equipo.
    pub zona_horaria: Option<i32>,
}

#[derive(Serialize)]
pub struct PageResult {
    pub total: usize,
    pub start: usize,
    pub rows: Vec<Row>,
}

#[derive(Serialize)]
pub struct Stats {
    pub entries: usize,
    pub bytes: u64,
    pub tailing: bool,
}

fn head_lines(head: &[u8], max: usize, encoding: crate::encoding::Encoding) -> Vec<String> {
    // Un log UTF-16 leído como UTF-8 da `2 4 / 1 0…`: hay que convertirlo antes
    // de mirar la cabecera, o la detección de formato no acierta nunca.
    let mut decoder = crate::encoding::Decoder::new(encoding, head);
    let texto = match decoder.decode(head) {
        Some(texto) => texto,
        None => String::from_utf8_lossy(head).into_owned(),
    };
    texto
        .split('\n')
        .map(|line| line.trim_end_matches('\r').trim_start_matches('\u{feff}').to_string())
        .filter(|line| !line.trim().is_empty())
        .take(max)
        .collect()
}

/// Codificación pedida en las opciones, ya resuelta contra la cabecera.
fn encoding_de(options: &OpenOptions) -> crate::encoding::Encoding {
    crate::encoding::Encoding::from_name(options.encoding.as_deref().unwrap_or("auto"))
}

fn build_parser(options: &OpenOptions, head: &[u8]) -> Result<Arc<dyn LogParser>, String> {
    // Por defecto, automático: agrupa entradas de varias líneas y, en logs de
    // una sola línea, se comporta como `basic`.
    let kind = options.parser.as_deref().unwrap_or("auto");
    let sample = head_lines(head, 30, encoding_de(options));
    match kind {
        "auto" => {
            if let Some(roles) = options.mapping.as_ref() {
                let mapping = roles
                    .iter()
                    .map(|role| Role::from_str(role))
                    .collect::<Vec<Role>>();
                return Ok(AutoParser::with_mapping(Some(mapping)));
            }
            // Sin instantes en las primeras líneas no hay forma de agrupar:
            // cada línea es una entrada (YAML de compilación, texto libre).
            let logfmt = sample
                .iter()
                .filter(|line| parser::looks_like_logfmt(line))
                .count();
            if !sample.is_empty() && logfmt * 2 >= sample.len() {
                return Ok(LogfmtParser::new());
            }

            let con_instante = sample.iter().filter(|line| parser::has_timestamp(line)).count();

            // Columnizers de LogExpert que necesitan parser propio. Se prueban
            // antes del parser genérico y ninguno pisa a los ya soportados.
            if !sample.is_empty() {
                let hits = |detector: fn(&str) -> bool| {
                    sample.iter().filter(|line| detector(line)).count()
                };
                let mitad = sample.len().div_ceil(2);

                if hits(columnizers::looks_like_json) >= mitad {
                    return Ok(JsonParser::new());
                }
                if hits(columnizers::looks_like_log4jxml) > 0 {
                    return Ok(Log4jXmlParser::new());
                }
                if hits(columnizers::looks_like_glassfish) >= mitad {
                    return Ok(GlassfishParser::new());
                }
                if hits(columnizers::looks_like_clf) >= mitad {
                    return Ok(ClfParser::new());
                }
                if hits(columnizers::looks_like_websphere) >= mitad {
                    return Ok(WebsphereParser::new());
                }
                if hits(columnizers::looks_like_square_bracket) >= mitad {
                    return Ok(SquareBracketParser::new());
                }
            }

            if con_instante == 0 {
                // Sin instante al principio puede seguir siendo un fichero
                // delimitado (CSV, TSV, pipe o `;`) con fecha y hora en
                // columnas separadas.
                if let Some(delim) = parser::detect_delimiter(&sample) {
                    return Ok(DsvParser::with_detection(delim, &sample));
                }
                Ok(AutoParser::plain())
            } else {
                Ok(AutoParser::new())
            }
        }
        "logfmt" => Ok(LogfmtParser::new()),
        "json" => Ok(JsonParser::new()),
        "clf" => Ok(ClfParser::new()),
        "squarebracket" => Ok(SquareBracketParser::new()),
        "log4jxml" => Ok(Log4jXmlParser::new()),
        "glassfish" => Ok(GlassfishParser::new()),
        "websphere" => Ok(WebsphereParser::new()),
        "basic" => Ok(BasicParser::new()),
        "pattern" => {
            let pattern = options
                .pattern
                .as_deref()
                .ok_or_else(|| error_json("pattern_missing", &[]))?;
            PatternParser::new(pattern)
        }
        "dsv" => {
            let delim = options
                .delimiter
                .as_deref()
                .and_then(|d| d.chars().next())
                .unwrap_or(',');
            Ok(DsvParser::with_detection(delim, &sample))
        }
        other => Err(error_json("unknown_parser", &[("parser", other)])),
    }
}

/// Ruta del fichero de exportación: junto al log, con el nombre
/// `<stem>-seleccion.txt` y, si ese ya existe, `-2`, `-3`… Así una exportación
/// nunca pisa lo exportado antes ni el propio log.
fn ruta_exportacion(log: &Path) -> PathBuf {
    let carpeta = match log.parent() {
        Some(padre) => padre.to_path_buf(),
        None => PathBuf::new(),
    };
    let stem = log
        .file_stem()
        .map(|nombre| nombre.to_string_lossy().into_owned())
        .unwrap_or_else(|| String::from("log"));

    let mut intento = 1usize;
    loop {
        let nombre = if intento == 1 {
            format!("{stem}-seleccion.txt")
        } else {
            format!("{stem}-seleccion-{intento}.txt")
        };
        let candidato = carpeta.join(nombre);
        if !candidato.exists() {
            return candidato;
        }
        intento += 1;
    }
}

/// Carga un `.evtx` por la API de eventos de Windows: nunca con `File::open`,
/// que sobre los logs vivos de `winevt\Logs` devuelve acceso denegado (error 5).
fn load_evtx_source(path: &Path, options: &OpenOptions) -> Result<EntryTable, String> {
    let lineas = crate::evtx::read_events(&path.to_string_lossy())?;
    let mut table = EntryTable::with_encoding(
        crate::evtx_parser::EvtxParser::new(),
        crate::encoding::Encoding::Utf8,
    );
    table.set_zona(options.zona_horaria);
    if !lineas.is_empty() {
        let mut texto = lineas.join("\n");
        texto.push('\n');
        table.ingest_bytes(texto.as_bytes());
    }
    Ok(table)
}

/// Carga un `.etl` por la API de trazas de ETW (`OpenTrace`/`ProcessTrace`).
fn load_etl_source(path: &Path, options: &OpenOptions) -> Result<EntryTable, String> {
    let lineas = crate::etl::read_events(&path.to_string_lossy())?;
    let mut table = EntryTable::with_encoding(
        crate::etl_parser::EtlParser::new(),
        crate::encoding::Encoding::Utf8,
    );
    table.set_zona(options.zona_horaria);
    if !lineas.is_empty() {
        let mut texto = lineas.join("\n");
        texto.push('\n');
        table.ingest_bytes(texto.as_bytes());
    }
    Ok(table)
}

/// Carga un fichero por bloques: la cabecera primero, para deducir el parser.
fn load_source(path: &PathBuf, options: &OpenOptions) -> Result<EntryTable, String> {
    let extension = path.extension().and_then(|extension| extension.to_str());
    if extension.is_some_and(|extension| extension.eq_ignore_ascii_case("evtx")) {
        return load_evtx_source(path, options);
    }
    if extension.is_some_and(|extension| extension.eq_ignore_ascii_case("etl")) {
        return load_etl_source(path, options);
    }

    let mut file = std::fs::File::open(path)
        .map_err(|e| error_json("open_failed", &[("message", &e.to_string())]))?;

    let mut head = vec![0u8; HEAD];
    let read = file.read(&mut head).map_err(error_io)?;
    head.truncate(read);

    let parser = build_parser(options, &head)?;
    let mut table = EntryTable::with_encoding(parser, encoding_de(options));
    // La zona horaria se fija antes de ingerir: decide el instante real de cada
    // entrada, no los dígitos que se muestran.
    table.set_zona(options.zona_horaria);
    table.ingest_bytes(&head);

    let mut buf = vec![0u8; CHUNK];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => table.ingest_bytes(&buf[..n]),
            Err(e) => return Err(error_json("read_failed", &[("message", &e.to_string())])),
        }
    }
    Ok(table)
}

/// Carga una o varias fuentes y las combina en orden de instante. Cada fichero
/// lleva su propio parser, así que se pueden mezclar formatos distintos.
fn load_sources(paths: &[PathBuf], options: &OpenOptions) -> Result<LogSet, String> {
    let mut sources: Vec<Source> = Vec::with_capacity(paths.len());
    let combinando = paths.len() > 1;
    for path in paths {
        let table = load_source(path, options)?;
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());

        // Al combinar, una fuente sin instante no se puede intercalar: acabaría
        // amontonada al final y el orden dejaría de tener sentido. Se rechaza
        // en vez de devolver una vista combinada que engaña. Un fichero vacío
        // no es un problema: no aporta líneas.
        if combinando && !table.is_empty() && !table.has_timestamps() {
            return Err(error_json(
                "combine_without_timestamps",
                &[("file", &name)],
            ));
        }

        sources.push(Source { name, table });
    }
    Ok(LogSet::new(sources))
}

/// Atajo público para que los tests usen exactamente la misma detección que la
/// aplicación al abrir un fichero.
pub fn deteccion_automatica(head: &[u8]) -> Arc<dyn LogParser> {
    let options = OpenOptions {
        path: String::new(),
        parser: None,
        pattern: None,
        delimiter: None,
        mapping: None,
        encoding: None,
        zona_horaria: None,
    };
    build_parser(&options, head).unwrap_or_else(|_| AutoParser::new())
}

fn get_session(state: &AppState, id: &str) -> Result<Arc<Session>, String> {
    let sessions = match state.sessions.lock() {
        Ok(s) => s,
        Err(p) => p.into_inner(),
    };
    sessions
        .get(id)
        .cloned()
        .ok_or_else(|| error_json("no_session", &[("id", id)]))
}

#[tauri::command]
fn open_files(
    state: State<'_, AppState>,
    paths: Vec<String>,
    options: OpenOptions,
) -> Result<OpenResult, String> {
    if paths.is_empty() {
        return Err(error_json("no_file_selected", &[]));
    }

    let mut files: Vec<PathBuf> = Vec::with_capacity(paths.len());
    for raw in &paths {
        let path = PathBuf::from(raw);
        if !path.is_file() {
            return Err(error_json("not_a_file", &[("path", raw)]));
        }
        files.push(path);
    }

    let set = load_sources(&files, &options)?;
    let id = uuid::Uuid::new_v4().to_string();

    // Primera entrada troceada, para que la UI pueda proponer y editar el mapeo.
    let first_raw = if set.len() > 0 {
        set.row(0).raw
    } else {
        String::new()
    };
    let sample_lines: Vec<String> = first_raw.split('\n').map(|line| line.to_string()).collect();
    let proposed_mapping = if sample_lines.len() > 1 {
        let refs: Vec<&str> = sample_lines.iter().map(|line| line.as_str()).collect();
        parser::propose_mapping(&refs)
            .iter()
            .map(|role| role.as_str().to_string())
            .collect()
    } else {
        Vec::new()
    };

    let result = OpenResult {
        session_id: id.clone(),
        parser: set.parser_name(),
        encoding: set.encoding_name(),
        entries: set.len(),
        bytes: set.consumed(),
        fields: set.present_fields(200),
        sources: set.source_names(),
        merged: set.is_merged(),
        sample_lines,
        proposed_mapping,
        zona_horaria: options.zona_horaria,
    };

    let session = Session::new(id.clone(), files, set);
    let mut sessions = match state.sessions.lock() {
        Ok(s) => s,
        Err(p) => p.into_inner(),
    };
    sessions.insert(id, session);
    Ok(result)
}

#[tauri::command]
fn open_file(state: State<'_, AppState>, options: OpenOptions) -> Result<OpenResult, String> {
    let path = options.path.clone();
    open_files(state, vec![path], options)
}

#[tauri::command]
fn read_page(
    state: State<'_, AppState>,
    session_id: String,
    start: usize,
    count: usize,
    filters: Option<Filters>,
) -> Result<PageResult, String> {
    let session = get_session(&state, &session_id)?;
    let filters = filters.unwrap_or_default();
    let set = lock_set(&session);
    let visible = set.visible(&filters);
    let rows = set.page(&visible, start, count);
    Ok(PageResult {
        total: visible.len(),
        start,
        rows,
    })
}

/// Exporta a un fichero de texto las líneas seleccionadas en la vista. Los
/// índices son posiciones dentro del conjunto ya filtrado, que es lo que pagina
/// `read_page`; si el filtro cambió mientras tanto, los índices que ya no
/// existen se omiten en vez de escribir la línea equivocada.
#[tauri::command]
fn export_selection(
    state: State<'_, AppState>,
    session_id: String,
    indices: Vec<usize>,
    filters: Option<Filters>,
    with_line_numbers: bool,
) -> Result<String, String> {
    let session = get_session(&state, &session_id)?;

    let mut indices = indices;
    indices.sort_unstable();
    indices.dedup();
    if indices.is_empty() {
        return Err(error_json("export_empty", &[]));
    }

    let filters = filters.unwrap_or_default();
    let texto = {
        let set = lock_set(&session);
        let visible = set.visible(&filters);
        let mut lineas: Vec<String> = Vec::with_capacity(indices.len());
        for index in indices {
            let Some(&entrada) = visible.get(index) else {
                continue;
            };
            let row = set.row(entrada as usize);
            lineas.push(if with_line_numbers {
                format!("{}: {}", row.line_no, row.raw)
            } else {
                row.raw
            });
        }
        if lineas.is_empty() {
            return Err(error_json("export_empty", &[]));
        }
        // Una línea por fila y salto final, como un fichero de texto normal.
        let mut texto = lineas.join("\n");
        texto.push('\n');
        texto
    };

    let destino = ruta_exportacion(&session.path);
    std::fs::write(&destino, texto.as_bytes())
        .map_err(|e| error_json("export_failed", &[("message", &e.to_string())]))?;
    Ok(destino.to_string_lossy().into_owned())
}

#[tauri::command]
fn start_tail(app: AppHandle, state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    let session = get_session(&state, &session_id)?;
    // Sin fuentes no hay nada que seguir: una sesión combinada vacía no arranca
    // el hilo, pero tampoco es un error para la interfaz.
    if session.paths.is_empty() {
        return Ok(());
    }
    if session
        .tail_running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Ok(());
    }
    session.tail_stop.store(false, Ordering::SeqCst);
    tail::spawn(app, Arc::clone(&session));
    Ok(())
}

#[tauri::command]
fn stop_tail(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    let session = get_session(&state, &session_id)?;
    session.tail_stop.store(true, Ordering::SeqCst);
    Ok(())
}

#[tauri::command]
fn stats(state: State<'_, AppState>, session_id: String) -> Result<Stats, String> {
    let session = get_session(&state, &session_id)?;
    let (entries, bytes) = {
        let set = lock_set(&session);
        (set.len(), set.consumed())
    };
    Ok(Stats {
        entries,
        bytes,
        tailing: session.tail_running.load(Ordering::SeqCst),
    })
}

#[tauri::command]
fn close_session(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    let session = get_session(&state, &session_id)?;
    session.tail_stop.store(true, Ordering::SeqCst);
    let mut sessions = match state.sessions.lock() {
        Ok(s) => s,
        Err(p) => p.into_inner(),
    };
    sessions.remove(&session_id);
    Ok(())
}

#[tauri::command]
fn list_dir(path: String) -> Result<fsbrowse::DirListing, String> {
    fsbrowse::list_dir(std::path::Path::new(&path))
}

#[tauri::command]
fn list_roots() -> Vec<fsbrowse::DirEntryInfo> {
    fsbrowse::list_roots()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            open_file,
            open_files,
            read_page,
            export_selection,
            start_tail,
            stop_tail,
            stats,
            close_session,
            list_dir,
            list_roots
        ])
        .run(tauri::generate_context!())
        .expect("error al arrancar LogScope");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn escribe(nombre: &str, contenido: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("logscope-combinar-{nombre}.log"));
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(contenido.as_bytes()).unwrap();
        path
    }

    fn opciones() -> OpenOptions {
        OpenOptions {
            path: String::new(),
            parser: None,
            pattern: None,
            delimiter: None,
            mapping: None,
            encoding: None,
            zona_horaria: None,
        }
    }

    #[test]
    fn rechaza_combinar_una_fuente_sin_instante() {
        let con = escribe("con", "2026-10-22 10:00:00 INFO con hora\n");
        let sin = escribe("sin", "linea suelta sin instante\n");

        // LogSet no implementa Debug, así que expect_err no vale aquí.
        let error = match load_sources(&[con.clone(), sin.clone()], &opciones()) {
            Ok(_) => panic!("una fuente sin instante no se puede intercalar"),
            Err(error) => error,
        };

        assert!(
            error.contains("combine_without_timestamps"),
            "el error debe llevar el código: {error}"
        );
        assert!(
            error.contains("logscope-combinar-sin"),
            "el error debe nombrar el fichero: {error}"
        );

        let _ = std::fs::remove_file(con);
        let _ = std::fs::remove_file(sin);
    }

    #[test]
    fn combina_dos_fuentes_con_instante() {
        let a = escribe("a", "2026-10-22 10:00:00 INFO primera\n");
        let b = escribe("b", "2026-10-22 10:00:01 INFO segunda\n");

        let set = load_sources(&[a.clone(), b.clone()], &opciones()).expect("deberia combinar");
        assert_eq!(set.len(), 2);
        assert!(set.is_merged());
        // Orden cronológico entre fuentes distintas.
        assert!(set.row(0).raw.contains("primera"));
        assert!(set.row(1).raw.contains("segunda"));

        let _ = std::fs::remove_file(a);
        let _ = std::fs::remove_file(b);
    }

    #[test]
    fn la_exportacion_no_pisa_un_fichero_existente() {
        let log = escribe("destino", "2026-10-22 10:00:00 INFO hola\n");

        let primera = ruta_exportacion(&log);
        assert_eq!(
            primera.file_name().unwrap(),
            "logscope-combinar-destino-seleccion.txt"
        );

        // Lo exportado antes se queda como está: el nombre nuevo lleva número.
        std::fs::write(&primera, "previo\n").unwrap();
        let segunda = ruta_exportacion(&log);
        assert_eq!(
            segunda.file_name().unwrap(),
            "logscope-combinar-destino-seleccion-2.txt"
        );
        assert_eq!(std::fs::read_to_string(&primera).unwrap(), "previo\n");

        let _ = std::fs::remove_file(primera);
        let _ = std::fs::remove_file(segunda);
        let _ = std::fs::remove_file(log);
    }

    #[test]
    fn un_fichero_suelto_sin_instante_se_sigue_abriendo() {
        // La validación es solo al combinar: abrir un log sin fecha y hora debe
        // seguir funcionando, que es el caso de los logs de texto libre.
        let sin = escribe("solo", "linea suelta sin instante\n");
        let set = load_sources(&[sin.clone()], &opciones()).expect("un fichero suelto se abre");
        assert_eq!(set.len(), 1);
        assert!(!set.is_merged());
        let _ = std::fs::remove_file(sin);
    }

    #[test]
    fn abre_fichero_delimitado_con_auto_y_fusiona_fecha_y_hora() {
        let log = escribe(
            "dsv",
            "2026-12-29;11:37:09;info;;test_logging_csv.py;arranque\r\n2026-12-29;11:37:10;warn;;test_logging_csv.py;parada\r\n",
        );

        let table = load_source(&log, &opciones()).expect("debe abrir el fichero delimitado");
        assert_eq!(table.parser_name(), "dsv");
        assert_eq!(table.len(), 2);

        let row = table.row(0);
        let esperado = chrono::NaiveDate::from_ymd_opt(2026, 12, 29)
            .unwrap()
            .and_hms_opt(11, 37, 9)
            .unwrap()
            .and_utc()
            .timestamp_millis();
        assert_eq!(row.ts_ms, Some(esperado));
        assert_eq!(row.level, crate::model::Level::Info);
        assert!(row
            .fields
            .iter()
            .any(|field| field.name == "Message" && field.value.contains("arranque")));

        let _ = std::fs::remove_file(log);
    }

    #[test]
    fn auto_no_confunde_log4net_ni_texto_libre_con_dsv() {
        let log4net = escribe("log4net", "2026-10-22 08:19:59,826 [12] WARN App - x\n");
        let tabla = load_source(&log4net, &opciones()).unwrap();
        assert_ne!(tabla.parser_name(), "dsv");

        let libre = escribe("libre", "events:\n  - uno\ndefino las variables\n");
        let tabla = load_source(&libre, &opciones()).unwrap();
        assert_ne!(tabla.parser_name(), "dsv");

        let _ = std::fs::remove_file(log4net);
        let _ = std::fs::remove_file(libre);
    }

    #[test]
    fn columnizers_y_logfmt_mantienen_prioridad_sobre_detect_delimiter() {
        let casos = [
            (
                "json",
                "{\"timestamp\":\"2026-12-29T11:37:09Z\",\"level\":\"INFO\",\"message\":\"arranque\"}\n",
            ),
            (
                "clf",
                "127.0.0.1 - - [29/Dec/2026:11:37:09 +0000] \"GET / HTTP/1.1\" 200 12 \"http://example.com/a;b\" \"Mozilla/5.0; test\"\n",
            ),
            (
                "glassfish",
                "[#|2026-12-29T11:37:09.000+0000|INFO|glassfish|_ThreadID=1;_ThreadName=main;|arranque|#]\n",
            ),
            (
                "logfmt",
                "timestamp=2026-12-29T11:37:09Z level=INFO message=\"arranque; prueba\" run=abc\n",
            ),
        ];

        for (esperado, muestra) in casos {
            let parser = deteccion_automatica(muestra.as_bytes());
            assert_eq!(
                parser.name(),
                esperado,
                "la muestra {esperado} no debe caer en el parser dsv"
            );
        }
    }

    /// Escribe el texto como UTF-16LE con BOM, que es como lo hace eMule.
    fn escribe_utf16(nombre: &str, contenido: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("logscope-utf16-{nombre}.log"));
        let mut bytes = vec![0xFF, 0xFE];
        for unidad in contenido.encode_utf16() {
            bytes.extend_from_slice(&unidad.to_le_bytes());
        }
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn la_zona_horaria_del_fichero_llega_a_la_tabla() {
        let path = escribe("zona", "2026-10-22 10:00:00 INFO hola\n");

        // El nombre JSON es `zonaHoraria`, en minutos respecto de UTC.
        let mut opciones: OpenOptions = serde_json::from_str(
            r#"{"path":"x","zonaHoraria":120}"#,
        )
        .expect("deserializar opciones");
        assert_eq!(opciones.zona_horaria, Some(120));

        let set = load_sources(&[path.clone()], &opciones).expect("debería abrirse");
        let tabla = &set.sources[0].table;
        assert_eq!(tabla.zona(), Some(120));

        // Los dígitos que se muestran no cambian con la zona…
        let row = set.row(0);
        assert_eq!(row.fecha.as_deref(), Some("2026-10-22"));
        assert_eq!(row.hora.as_deref(), Some("10:00:00.000"));
        // …pero el instante real sí: lo escrito en UTC+2 son dos horas menos.
        assert_eq!(tabla.instant_at(0), tabla.ts_at(0) - 2 * 3_600_000);

        // Sin `zonaHoraria` manda la zona del equipo.
        opciones.zona_horaria = None;
        let sin_zona = load_sources(&[path.clone()], &opciones).expect("debería abrirse");
        assert_eq!(sin_zona.sources[0].table.zona(), None);

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn abre_un_log_utf16le_sin_espacios_entre_letras() {
        // Caso real: eMule_Verbose.log. Leído como UTF-8 se veía
        // `C l i e n t   r o w` y no se reconocían ni el instante ni el nivel.
        let contenido = concat!(
            "24/10/2026 10:55:36: Client row update event dropped because target is stale.\r\n",
            "24/10/2026 10:55:40: Stopping Kadmelia\r\n",
            "24/10/2026 10:55:41: ERROR no se pudo guardar la sesión\r\n",
        );
        let path = escribe_utf16("emule", contenido);

        let set = load_sources(&[path.clone()], &opciones()).expect("debería abrirse");
        assert_eq!(set.len(), 3, "una entrada por línea");

        let primera = set.row(0);
        assert!(
            primera.raw.contains("Client row update event dropped"),
            "el texto debe llegar sin ceros intercalados: {:?}",
            primera.raw
        );
        assert!(!primera.raw.contains('\u{0}'), "sin NUL en el texto");
        assert!(primera.ts_ms.is_some(), "debe reconocer el instante");
        assert_eq!(set.row(2).level, crate::model::Level::Error);

        let _ = std::fs::remove_file(path);
    }

    /// Escribe los bytes tal cual, para probar codificaciones forzadas.
    fn escribe_bytes(nombre: &str, bytes: &[u8]) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("logscope-encoding-{nombre}.log"));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn abre_un_log_cp850_cuando_se_fuerza_la_codificacion() {
        // Página OEM de consola: la ó es 0xA2, no 0xF3 ni la de UTF-8.
        let mut bytes = b"2026-10-24 10:00:00 INFO sesi".to_vec();
        bytes.push(0xA2);
        bytes.extend_from_slice(b"n creada\r\n");
        let path = escribe_bytes("cp850", &bytes);

        let mut opciones = opciones();
        opciones.encoding = Some("cp850".to_string());
        let set = load_sources(&[path.clone()], &opciones).expect("debería abrirse");

        assert_eq!(set.len(), 1);
        assert!(
            set.row(0).raw.contains("sesión creada"),
            "texto mal decodificado: {:?}",
            set.row(0).raw
        );
        assert_eq!(set.encoding_name(), "cp850");

        let _ = std::fs::remove_file(path);
    }

    /// Lee un `.evtx` real del sistema: lee miles de eventos y tarda varios
    /// segundos, así que queda fuera de la suite normal.
    #[test]
    #[ignore]
    fn abre_un_evtx_real_del_sistema() {
        let ruta = PathBuf::from(r"C:\Windows\System32\winevt\Logs\System.evtx");
        let set = load_sources(&[ruta], &opciones())
            .expect("System.evtx debe abrirse vía la API de eventos");

        let tabla = &set.sources[0].table;
        assert_eq!(tabla.parser_name(), "evtx");
        assert!(tabla.len() > 0, "System.evtx no debería estar vacío");

        let first = set.row(0);
        assert!(first.ts_ms.is_some(), "la primera fila debe tener instante");
        assert_ne!(
            first.level,
            crate::model::Level::Unknown,
            "la primera fila debe tener nivel conocido"
        );
        let ejemplo = (0..tabla.len()).find_map(|i| {
            set.row(i)
                .fields
                .iter()
                .find(|field| field.name == "Message" && !field.value.is_empty())
                .map(|field| field.value.clone())
        });
        println!(
            "parser={} eventos={} ejemplo={:?}",
            tabla.parser_name(),
            tabla.len(),
            ejemplo
        );
        assert!(ejemplo.is_some(), "alguna fila debe traer Message no vacío");
    }

    /// Lee un `.etl` real del sistema: decodifica eventos ETW con TDH y tarda
    /// varios segundos, así que queda fuera de la suite normal.
    #[test]
    #[ignore]
    fn abre_un_etl_real_del_sistema() {
        let ruta = PathBuf::from(r"C:\Windows\System32\LogFiles\WMI\NetCore.etl");
        let set = load_sources(&[ruta], &opciones())
            .expect("NetCore.etl debe abrirse vía OpenTrace/ProcessTrace");

        let tabla = &set.sources[0].table;
        assert_eq!(tabla.parser_name(), "etl");
        assert!(tabla.len() > 0, "NetCore.etl no debería estar vacío");

        let first = set.row(0);
        assert!(first.ts_ms.is_some(), "la primera fila debe tener instante");
        assert_ne!(
            first.level,
            crate::model::Level::Unknown,
            "la primera fila debe tener nivel conocido"
        );
        let ejemplo = first
            .fields
            .iter()
            .find(|field| field.name == "Message")
            .map(|field| field.value.clone())
            .unwrap_or_default();
        println!(
            "parser={} eventos={} ejemplo={:?}",
            tabla.parser_name(),
            tabla.len(),
            ejemplo
        );
        assert!(!ejemplo.is_empty(), "la primera fila debe traer Message no vacío");
    }

    #[test]
    fn abre_un_log_utf32le() {
        let mut bytes = vec![0xFF, 0xFE, 0x00, 0x00];
        for caracter in "2026-10-24 10:00:00 INFO primera\r\n2026-10-24 10:00:01 ERROR segunda\r\n"
            .chars()
        {
            bytes.extend_from_slice(&(caracter as u32).to_le_bytes());
        }
        let path = escribe_bytes("utf32le", &bytes);

        let set = load_sources(&[path.clone()], &opciones()).expect("debería abrirse");
        assert_eq!(set.len(), 2, "una entrada por línea");
        assert!(set.row(0).raw.contains("primera"), "{:?}", set.row(0).raw);
        assert!(set.row(0).ts_ms.is_some(), "debe reconocer el instante");
        assert_eq!(set.row(1).level, crate::model::Level::Error);
        assert_eq!(set.encoding_name(), "utf32le");

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn una_linea_utf8_con_un_byte_roto_conserva_sus_acentos() {
        // Mezcla real: texto UTF-8 y un byte suelto que no lo es. Antes la línea
        // entera se decodificaba como Windows-1252 y salía «sesiÃ³n».
        let mut bytes = "2026-10-24 10:00:00 INFO sesión con acentos ".as_bytes().to_vec();
        bytes.push(0xFF);
        bytes.extend_from_slice(b" y mas texto\r\n");
        let path = escribe_bytes("utf8-roto", &bytes);

        let set = load_sources(&[path.clone()], &opciones()).expect("debería abrirse");
        let raw = set.row(0).raw.clone();
        assert!(raw.contains("sesión con acentos"), "{raw:?}");
        assert!(!raw.contains("sesiÃ³n"), "no debe reinterpretarse como 1252: {raw:?}");

        let _ = std::fs::remove_file(path);
    }
}
