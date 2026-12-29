use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use tauri::{AppHandle, Emitter};

use crate::evtx;
use crate::index::EntryTable;
use crate::parser::NO_TS;
use crate::Session;

const POLL: Duration = Duration::from_millis(250);
const CHUNK: usize = 64 * 1024;
/// Releer un `.etl` grande es caro: como mucho una relectura por segundo.
const INTERVALO_ETL: Duration = Duration::from_secs(1);

/// ¿La ruta es un registro de eventos de Windows (`.evtx`)? La extensión se
/// compara sin distinguir mayúsculas.
pub fn es_evtx(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("evtx"))
        .unwrap_or(false)
}

/// ¿La ruta es una traza ETW (`.etl`)? La extensión se compara sin distinguir
/// mayúsculas.
pub fn es_etl(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("etl"))
        .unwrap_or(false)
}

/// Drena las líneas ya entregadas por una suscripción `.evtx` y las ingiere en
/// la tabla de su fuente. Cada evento llega como una línea XML sin salto, así
/// que se añade `\n` (es lo que espera `ingest_bytes` para cerrar la entrada).
/// Devuelve los bytes añadidos.
pub fn drenar_evtx(rx: &mpsc::Receiver<String>, table: &mut EntryTable) -> u64 {
    let mut appended = 0u64;
    loop {
        match rx.try_recv() {
            Ok(linea) => {
                let mut bytes = linea.into_bytes();
                bytes.push(b'\n');
                appended += bytes.len() as u64;
                table.ingest_bytes(&bytes);
            }
            Err(mpsc::TryRecvError::Empty) | Err(mpsc::TryRecvError::Disconnected) => break,
        }
    }
    appended
}

/// Lee desde `pos` hasta el final del fichero, ingiriendo lo nuevo.
/// Devuelve los bytes añadidos y actualiza `pos`.
pub fn pump(
    file: &mut std::fs::File,
    table: &mut EntryTable,
    pos: &mut u64,
    buf: &mut [u8],
) -> u64 {
    if file.seek(SeekFrom::Start(*pos)).is_err() {
        return 0;
    }
    let mut appended = 0u64;
    loop {
        match file.read(buf) {
            Ok(0) => break,
            Ok(n) => {
                *pos += n as u64;
                appended += n as u64;
                table.ingest_bytes(&buf[..n]);
            }
            Err(_) => break,
        }
    }
    appended
}

/// El fichero se ha acortado por debajo de lo ya consumido: truncado.
pub fn is_truncated(file_len: u64, pos: u64) -> bool {
    file_len < pos
}

/// Seguimiento de una fuente: su fichero abierto, la posición de lectura y la
/// identidad con la que se detecta la rotación. Una vista combinada lleva uno
/// por fichero.
struct Seguimiento {
    path: PathBuf,
    file: std::fs::File,
    pos: u64,
    identity: Option<std::time::SystemTime>,
}

impl Seguimiento {
    /// Abre el fichero y arranca desde lo ya ingerido al abrir la sesión.
    fn nuevo(path: PathBuf, consumido: u64) -> std::io::Result<Seguimiento> {
        let file = std::fs::File::open(&path)?;
        Ok(Seguimiento {
            identity: file_identity(&path),
            path,
            file,
            pos: consumido,
        })
    }

    /// Detecta rotación (otro fichero en la misma ruta) y truncado, y deja el
    /// fichero listo para leer desde el principio. Devuelve `true` si la tabla
    /// de esa fuente hay que reiniciarla.
    fn renovar(&mut self) -> bool {
        let mut reiniciar = false;

        let current_identity = file_identity(&self.path);
        if current_identity != self.identity {
            self.identity = current_identity;
            if let Ok(file) = std::fs::File::open(&self.path) {
                self.file = file;
            }
            self.pos = 0;
            reiniciar = true;
        }

        if let Ok(meta) = std::fs::metadata(&self.path) {
            if is_truncated(meta.len(), self.pos) {
                self.pos = 0;
                if self.file.seek(SeekFrom::Start(0)).is_err() {
                    if let Ok(file) = std::fs::File::open(&self.path) {
                        self.file = file;
                    }
                }
                reiniciar = true;
            }
        }

        reiniciar
    }
}

/// Máximo `ts_ms` (epoch ms) de las entradas ya cargadas en una tabla. Si no
/// hay ninguna con instante devuelve 0, para que la primera lectura del tail
/// devuelva todo lo que aparezca.
fn ultimo_ts(table: &EntryTable) -> i64 {
    (0..table.len())
        .map(|index| table.ts_at(index))
        .filter(|&ts| ts != NO_TS)
        .max()
        .unwrap_or(0)
}

/// Máximo `time` de las líneas JSON leídas de un `.etl`, sin bajar del valor
/// ya conocido.
fn max_time_de_lineas(lineas: &[String], actual: i64) -> i64 {
    lineas
        .iter()
        .filter_map(|linea| serde_json::from_str::<serde_json::Value>(linea).ok())
        .filter_map(|valor| valor.get("time").and_then(serde_json::Value::as_i64))
        .fold(actual, i64::max)
}

/// Metadatos que delatan que un `.etl` ha cambiado: fecha de modificación y
/// tamaño. Un `.etl` circular puede mantener el tamaño y cambiar la fecha; uno
/// que crece cambia el tamaño.
#[derive(PartialEq, Eq)]
struct MetaEtl {
    modified: Option<std::time::SystemTime>,
    len: u64,
}

/// Estado del tail por sondeo de una fuente `.etl`.
struct SondeoEtl {
    path: PathBuf,
    last_seen_ms: i64,
    /// Última lectura conocida. `None` al arrancar para no perder eventos
    /// aparecidos entre la carga inicial y el inicio del tail.
    meta: Option<MetaEtl>,
    ultima_lectura: Option<std::time::Instant>,
}

impl SondeoEtl {
    fn nuevo(path: PathBuf, last_seen_ms: i64) -> SondeoEtl {
        SondeoEtl {
            path,
            last_seen_ms,
            meta: None,
            ultima_lectura: None,
        }
    }

    fn meta_actual(&self) -> Option<MetaEtl> {
        let meta = std::fs::metadata(&self.path).ok()?;
        Some(MetaEtl {
            modified: meta.modified().ok(),
            len: meta.len(),
        })
    }

    /// Devuelve los metadatos actuales si toca releer: cambiaron respecto a la
    /// última lectura y ha pasado el intervalo mínimo entre relecturas.
    fn toca_releer(&self) -> Option<MetaEtl> {
        let actual = self.meta_actual()?;
        if self.meta.as_ref() == Some(&actual) {
            return None;
        }
        if let Some(ultima) = self.ultima_lectura {
            if ultima.elapsed() < INTERVALO_ETL {
                return None;
            }
        }
        Some(actual)
    }
}

/// Sigue en un hilo propio **todas** las fuentes de la sesión: sondeo del
/// tamaño de cada fichero, detección de truncado y de rotación por fuente e
/// ingesta incremental.
///
/// Las fuentes `.evtx` no se leen por bytes: se abre una suscripción en vivo
/// (`EvtSubscribe`, push) a su canal y se drena el `mpsc` en cada vuelta. No
/// tienen rotación ni truncado: el canal lo gestiona el sistema.
///
/// Las fuentes `.etl` no tienen push: se releen por sondeo cuando cambian sus
/// metadatos y se añaden solo los eventos con `time` posterior al último visto.
/// Tampoco tienen rotación ni truncado.
///
/// Con **una sola fuente** se comporta como siempre: `sync_single_source`, que
/// empuja índices al final porque el orden de lectura ya es el de instante.
/// Con **varias**, cada vuelta lee lo nuevo de todas y llama una sola vez a
/// `LogSet::sync_merged`, que intercala por instante real; al rotar o truncar
/// una fuente se reinicia su tabla y se reconstruye el orden.
pub fn spawn(app: AppHandle, session: Arc<Session>) {
    thread::spawn(move || {
        let merged = match session.set.lock() {
            Ok(set) => set.is_merged(),
            Err(poisoned) => poisoned.into_inner().is_merged(),
        };

        // Cada entrada guarda el índice de la fuente dentro de `LogSet`,
        // porque la tabla que se alimenta es la de esa posición.
        let mut seguimientos: Vec<(usize, Seguimiento)> = Vec::with_capacity(session.paths.len());
        let mut suscripciones: Vec<(usize, evtx::LiveSubscription, mpsc::Receiver<String>)> =
            Vec::new();
        let mut sondeos: Vec<(usize, SondeoEtl)> = Vec::new();

        for (index, path) in session.paths.iter().enumerate() {
            if es_evtx(path) {
                // El `LiveSubscription` se guarda para mantener viva la
                // suscripción mientras dure el tail.
                let Some(canal) = evtx::channel_name(path) else {
                    session.tail_running.store(false, Ordering::SeqCst);
                    return;
                };
                let (tx, rx) = mpsc::channel();
                match evtx::LiveSubscription::subscribe(&canal, tx) {
                    Ok(suscripcion) => suscripciones.push((index, suscripcion, rx)),
                    Err(_) => {
                        // Sin suscripción no se puede seguir esa fuente.
                        session.tail_running.store(false, Ordering::SeqCst);
                        return;
                    }
                }
                continue;
            }

            if es_etl(path) {
                let last_seen_ms = {
                    let set = match session.set.lock() {
                        Ok(set) => set,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    set.sources
                        .get(index)
                        .map(|source| ultimo_ts(&source.table))
                        .unwrap_or(0)
                };
                sondeos.push((index, SondeoEtl::nuevo(path.clone(), last_seen_ms)));
                continue;
            }

            let consumido = {
                let set = match session.set.lock() {
                    Ok(set) => set,
                    Err(poisoned) => poisoned.into_inner(),
                };
                set.sources
                    .get(index)
                    .map(|source| source.table.consumed())
                    .unwrap_or(0)
            };
            match Seguimiento::nuevo(path.clone(), consumido) {
                Ok(seguimiento) => seguimientos.push((index, seguimiento)),
                Err(_) => {
                    // Sin poder abrir una fuente no se puede seguir la vista.
                    session.tail_running.store(false, Ordering::SeqCst);
                    return;
                }
            }
        }

        if seguimientos.is_empty() && suscripciones.is_empty() && sondeos.is_empty() {
            session.tail_running.store(false, Ordering::SeqCst);
            return;
        }

        let mut buf = vec![0u8; CHUNK];

        while !session.tail_stop.load(Ordering::SeqCst) {
            let mut appended = 0u64;

            for (index, seguimiento) in seguimientos.iter_mut() {
                let index = *index;
                if seguimiento.renovar() {
                    if let Ok(mut set) = session.set.lock() {
                        if merged {
                            set.reset_source(index);
                        } else {
                            set.reset_single_source();
                        }
                    }
                }

                let leidos = {
                    let mut set = match session.set.lock() {
                        Ok(set) => set,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    match set.sources.get_mut(index) {
                        Some(source) => pump(
                            &mut seguimiento.file,
                            &mut source.table,
                            &mut seguimiento.pos,
                            &mut buf,
                        ),
                        None => 0,
                    }
                };
                appended += leidos;
            }

            if !suscripciones.is_empty() {
                let mut set = match session.set.lock() {
                    Ok(set) => set,
                    Err(poisoned) => poisoned.into_inner(),
                };
                for (index, _suscripcion, rx) in suscripciones.iter() {
                    if let Some(source) = set.sources.get_mut(*index) {
                        appended += drenar_evtx(rx, &mut source.table);
                    }
                }
            }

            for (index, sondeo) in sondeos.iter_mut() {
                let index = *index;
                let Some(actual) = sondeo.toca_releer() else {
                    continue;
                };
                sondeo.ultima_lectura = Some(std::time::Instant::now());
                let lineas = match crate::etl::read_events_since(
                    &sondeo.path.to_string_lossy(),
                    sondeo.last_seen_ms,
                ) {
                    Ok(lineas) => lineas,
                    Err(_) => continue,
                };
                // Los metadatos se actualizan aunque no haya eventos nuevos:
                // así no se relee el fichero hasta que vuelva a cambiar.
                sondeo.meta = Some(actual);
                if lineas.is_empty() {
                    continue;
                }
                sondeo.last_seen_ms = max_time_de_lineas(&lineas, sondeo.last_seen_ms);
                let mut texto = lineas.join("\n");
                texto.push('\n');
                let bytes = texto.into_bytes();
                let tamano = bytes.len() as u64;
                let mut set = match session.set.lock() {
                    Ok(set) => set,
                    Err(poisoned) => poisoned.into_inner(),
                };
                if let Some(source) = set.sources.get_mut(index) {
                    source.table.ingest_bytes(&bytes);
                    appended += tamano;
                }
            }

            if appended > 0 {
                // Una sola sincronización por vuelta, no una por fuente: con
                // varias fuentes el orden se toca una vez. En la vista combinada
                // se informa además de la primera fila insertada, para que la
                // interfaz sepa si tiene que descartar la selección.
                let insertada = match session.set.lock() {
                    Ok(mut set) => {
                        if merged {
                            set.sync_merged()
                        } else {
                            set.sync_single_source();
                            None
                        }
                    }
                    Err(poisoned) => {
                        let mut set = poisoned.into_inner();
                        if merged {
                            set.sync_merged()
                        } else {
                            set.sync_single_source();
                            None
                        }
                    }
                };
                let _ = app.emit(
                    "log://appended",
                    serde_json::json!({
                        "sessionId": session.id,
                        "bytes": appended,
                        "insertAt": insertada,
                    }),
                );
            }

            thread::sleep(POLL);
        }

        session.tail_running.store(false, Ordering::SeqCst);
        let _ = app.emit(
            "log://tail-stopped",
            serde_json::json!({ "sessionId": session.id }),
        );
    });
}

/// Identidad del fichero. Solo la fecha de creación: el tamaño cambia con
/// cada línea añadida y no sirve como identidad. La versión robusta usaría
/// el índice de fichero de Windows (`GetFileInformationByHandle`).
fn file_identity(path: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).ok()?.created().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::BasicParser;
    use std::io::Write;

    fn temp_path(name: &str) -> std::path::PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("logscope-tail-{name}.log"));
        let _ = std::fs::remove_file(&path);
        path
    }

    #[test]
    fn sigue_lineas_anadidas() {
        let path = temp_path("append");
        let mut writer = std::fs::File::create(&path).unwrap();
        writeln!(writer, "2026-10-22 10:00:00 INFO primera").unwrap();
        writer.flush().unwrap();

        let mut file = std::fs::File::open(&path).unwrap();
        let mut table = EntryTable::new(BasicParser::new());
        let mut pos = 0u64;
        let mut buf = vec![0u8; 4096];

        assert!(pump(&mut file, &mut table, &mut pos, &mut buf) > 0);
        assert_eq!(table.len(), 1);

        // Nada nuevo: el sondeo no debe añadir ni duplicar.
        assert_eq!(pump(&mut file, &mut table, &mut pos, &mut buf), 0);
        assert_eq!(table.len(), 1);

        let mut writer = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(writer, "2026-10-22 10:00:01 ERROR segunda").unwrap();
        writeln!(writer, "2026-10-22 10:00:02 WARN tercera").unwrap();
        writer.flush().unwrap();

        assert!(pump(&mut file, &mut table, &mut pos, &mut buf) > 0);
        assert_eq!(table.len(), 3);
        assert_eq!(table.row(1).level, crate::model::Level::Error);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn conserva_linea_a_medias_entre_sondeos() {
        let path = temp_path("partial");
        let mut writer = std::fs::File::create(&path).unwrap();
        write!(writer, "2026-10-22 10:00:00 INFO linea incompleta").unwrap();
        writer.flush().unwrap();

        let mut file = std::fs::File::open(&path).unwrap();
        let mut table = EntryTable::new(BasicParser::new());
        let mut pos = 0u64;
        let mut buf = vec![0u8; 4096];

        pump(&mut file, &mut table, &mut pos, &mut buf);
        assert_eq!(table.len(), 0, "sin salto de línea no hay entrada");

        let mut writer = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(writer, " y termina").unwrap();
        writer.flush().unwrap();

        pump(&mut file, &mut table, &mut pos, &mut buf);
        assert_eq!(table.len(), 1);
        assert_eq!(table.row(0).line_no, 1);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn detecta_truncado() {
        assert!(is_truncated(0, 500));
        assert!(is_truncated(499, 500));
        assert!(!is_truncated(500, 500));
        assert!(!is_truncated(900, 500));
    }

    #[test]
    fn es_evtx_reconoce_la_extension_sin_distinguir_mayusculas() {
        use std::path::Path;

        assert!(es_evtx(Path::new(r"C:\Windows\System32\winevt\Logs\System.evtx")));
        assert!(es_evtx(Path::new("Application.EVTX")));
        assert!(es_evtx(Path::new("copia.Evtx")));
        assert!(!es_evtx(Path::new("app.log")));
        assert!(!es_evtx(Path::new("evtx")));
        assert!(!es_evtx(Path::new("evtx.log")));
    }

    #[test]
    fn es_etl_reconoce_la_extension_sin_distinguir_mayusculas() {
        use std::path::Path;

        assert!(es_etl(Path::new(
            r"C:\Windows\System32\LogFiles\WMI\NetCore.etl"
        )));
        assert!(es_etl(Path::new("TRACE.ETL")));
        assert!(es_etl(Path::new("copia.Etl")));
        assert!(!es_etl(Path::new("app.log")));
        assert!(!es_etl(Path::new("etl")));
        assert!(!es_etl(Path::new("etl.log")));
    }

    #[test]
    fn max_time_de_lineas_elige_el_mayor() {
        let lineas = vec![
            r#"{"time":100,"provider":"a"}"#.to_string(),
            r#"{"time":300,"provider":"b"}"#.to_string(),
            "no es json".to_string(),
            r#"{"sin":"time"}"#.to_string(),
            r#"{"time":200}"#.to_string(),
        ];
        assert_eq!(max_time_de_lineas(&lineas, 50), 300);
        assert_eq!(max_time_de_lineas(&lineas, 400), 400);
        assert_eq!(max_time_de_lineas(&[], 123), 123);
    }

    #[test]
    fn drena_los_eventos_evtx_y_los_ingiere() {
        use crate::evtx_parser::EvtxParser;

        let evento_a = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><EventID>1</EventID><Level>2</Level><TimeCreated SystemTime='2026-01-02T03:04:05.000Z'/></System><Message>primero</Message></Event>";
        let evento_b = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><EventID>2</EventID><Level>4</Level><TimeCreated SystemTime='2026-01-02T03:04:06.000Z'/></System><Message>segundo</Message></Event>";

        let (tx, rx) = mpsc::channel();
        tx.send(evento_a.to_string()).unwrap();
        tx.send(evento_b.to_string()).unwrap();

        let mut table = EntryTable::new(EvtxParser::new());
        let esperado = (evento_a.len() + 1 + evento_b.len() + 1) as u64;
        assert_eq!(drenar_evtx(&rx, &mut table), esperado);
        assert_eq!(table.len(), 2);

        let primero = table.row(0);
        assert_eq!(primero.level, crate::model::Level::Error);
        assert_eq!(primero.line_no, 1);
        let segundo = table.row(1);
        assert_eq!(segundo.level, crate::model::Level::Info);
        assert_eq!(segundo.line_no, 2);
        let mensaje = |row: &crate::model::Row| {
            row.fields
                .iter()
                .find(|campo| campo.name == "Message")
                .map(|campo| campo.value.clone())
                .unwrap_or_default()
        };
        assert_eq!(mensaje(&primero), "primero");
        assert_eq!(mensaje(&segundo), "segundo");

        // Otra vuelta sin nada nuevo: ni bytes ni entradas de más.
        assert_eq!(drenar_evtx(&rx, &mut table), 0);
        assert_eq!(table.len(), 2);
    }

    /// Prueba real de la suscripción (S5): suscribe al canal `Application`,
    /// escribe UN evento identificable y comprueba que llega por el `Receiver`.
    ///
    /// Ojo: deja una entrada de rastro «LogScope evtx tail test» en el log
    /// Application del sistema. Por eso está `#[ignore]` y no se ejecuta en
    /// bucle:
    ///
    /// ```text
    /// cargo test --lib tail_evtx_recibe_evento_nuevo -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore]
    fn tail_evtx_recibe_evento_nuevo() {
        use std::time::Instant;

        const MENSAJE: &str = "LogScope evtx tail test";

        let (tx, rx) = mpsc::channel();
        let _suscripcion = match evtx::LiveSubscription::subscribe("Application", tx) {
            Ok(suscripcion) => suscripcion,
            Err(error) => panic!("no se pudo suscribir al canal Application: {error}"),
        };

        let guion = format!(
            "Write-EventLog -LogName Application -Source Application -EventId 1 \
             -EntryType Information -Message '{MENSAJE}'"
        );
        let salida = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &guion])
            .output()
            .expect("no se pudo lanzar powershell");
        assert!(
            salida.status.success(),
            "Write-EventLog falló: {}{}",
            String::from_utf8_lossy(&salida.stdout),
            String::from_utf8_lossy(&salida.stderr)
        );

        let limite = Instant::now() + Duration::from_secs(15);
        let mut recibidas: Vec<String> = Vec::new();
        let mut encontrado = false;
        while Instant::now() < limite && !encontrado {
            while let Ok(linea) = rx.try_recv() {
                if linea.contains(MENSAJE) {
                    encontrado = true;
                }
                recibidas.push(linea);
            }
            if !encontrado {
                thread::sleep(Duration::from_millis(200));
            }
        }

        println!("eventos recibidos por la suscripción: {}", recibidas.len());
        for linea in &recibidas {
            println!("{linea}");
        }
        assert!(
            encontrado,
            "no llegó ningún evento con «{MENSAJE}» por el canal Application"
        );
    }
}
