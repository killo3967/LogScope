//! Lectura de registros de eventos de Windows (`.evtx`) mediante la API
//! nativa `wevtapi.dll` (FFI crudo, sin dependencias nuevas).
//!
//! Los ficheros de `C:\\Windows\\System32\\winevt\\Logs\\` están bloqueados
//! por el servicio de eventos: `File::open` devuelve `os error 5`. La API de
//! eventos sí los lee sin permisos de administrador (excepto Security).

#[cfg(windows)]
#[allow(dead_code)]
mod ffi {
    use std::ffi::c_void;

    pub type Handle = *mut c_void;
    pub type Bool = i32;
    pub type Dword = u32;
    pub type Lpcwstr = *const u16;
    pub type Pvoid = *mut c_void;
    pub type Llong = i64;

    pub type EvtSubscribeCallback = Option<
        unsafe extern "system" fn(
            action: Dword,
            user_context: Pvoid,
            event: Handle,
        ) -> Dword,
    >;

    pub const ERROR_SUCCESS: Dword = 0;
    pub const ERROR_ACCESS_DENIED: Dword = 5;
    pub const ERROR_NO_MORE_ITEMS: Dword = 259;
    pub const ERROR_INSUFFICIENT_BUFFER: Dword = 122;
    pub const ERROR_INVALID_DATA: Dword = 13;

    pub const EVT_QUERY_CHANNEL_PATH: Dword = 0x1;
    pub const EVT_QUERY_FILE_PATH: Dword = 0x2;
    pub const EVT_QUERY_FORWARD_DIRECTION: Dword = 0x100;
    pub const EVT_QUERY_REVERSE_DIRECTION: Dword = 0x200;

    pub const EVT_SEEK_RELATIVE_TO_BOOKMARK: Dword = 4;

    pub const EVT_SUBSCRIBE_TO_FUTURE_EVENTS: Dword = 1;
    pub const EVT_SUBSCRIBE_START_AT_OLDEST_RECORD: Dword = 2;
    pub const EVT_SUBSCRIBE_START_AFTER_BOOKMARK: Dword = 3;
    pub const EVT_SUBSCRIBE_ACTION_DELIVER: Dword = 1;

    pub const EVT_RENDER_EVENT_XML: Dword = 1;
    pub const EVT_FORMAT_MESSAGE_EVENT: Dword = 1;

    #[link(name = "wevtapi")]
    extern "system" {
        pub fn EvtQuery(
            session: Handle,
            path: Lpcwstr,
            query: Lpcwstr,
            flags: Dword,
        ) -> Handle;

        pub fn EvtNext(
            result_set: Handle,
            events_size: Dword,
            events: *mut Handle,
            timeout: Dword,
            flags: Dword,
            returned: *mut Dword,
        ) -> Bool;

        pub fn EvtRender(
            context: Handle,
            fragment: Handle,
            flags: Dword,
            buffer_size: Dword,
            buffer: Pvoid,
            buffer_used: *mut Dword,
            property_count: *mut Dword,
        ) -> Bool;

        pub fn EvtOpenPublisherMetadata(
            session: Handle,
            publisher_identity: Lpcwstr,
            log_file_path: Lpcwstr,
            locale: Dword,
            flags: Dword,
        ) -> Handle;

        pub fn EvtFormatMessage(
            publisher_metadata: Handle,
            event: Handle,
            message_id: Dword,
            value_count: Dword,
            values: Pvoid,
            flags: Dword,
            buffer_size: Dword,
            buffer: Lpcwstr,
            buffer_used: *mut Dword,
        ) -> Bool;

        pub fn EvtClose(object: Handle) -> Bool;

        pub fn EvtCreateBookmark(bookmark_xml: Lpcwstr) -> Handle;

        pub fn EvtUpdateBookmark(bookmark: Handle, event: Handle) -> Bool;

        pub fn EvtSeek(
            result_set: Handle,
            position: Llong,
            bookmark: Handle,
            timeout: Dword,
            flags: Dword,
        ) -> Bool;

        pub fn EvtSubscribe(
            session: Handle,
            signal_event: Handle,
            channel_path: Lpcwstr,
            query: Lpcwstr,
            bookmark: Handle,
            context: Pvoid,
            callback: EvtSubscribeCallback,
            flags: Dword,
        ) -> Handle;

        pub fn GetLastError() -> Dword;
    }
}

#[cfg(windows)]
use self::ffi::*;

#[cfg(windows)]
/// Convierte a UTF-16 con terminador NUL.
fn wide(text: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    std::ffi::OsStr::new(text)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
fn wide_bytes(text: &str) -> Option<Vec<u16>> {
    if text.contains('\0') {
        return None;
    }
    Some(wide(text))
}

#[cfg(windows)]
fn win32_error(contexto: &str, code: u32) -> String {
    format!("{contexto}: error de Windows {code}")
}

/// Error estructurado al abrir o suscribir un `.evtx` (S6). El acceso
/// denegado (error 5) tiene su propia clave legible; el resto conserva el
/// contexto y el código de Windows como parámetro.
#[cfg(windows)]
fn evtx_open_error(contexto: &str, code: u32) -> String {
    if code == ERROR_ACCESS_DENIED {
        return crate::error_json("evtx_access_denied", &[]);
    }
    crate::error_json(
        "evtx_open_failed",
        &[("message", &format!("{contexto}: {code}"))],
    )
}

/// Cierra un handle de la API de eventos al salir del ámbito.
#[cfg(windows)]
struct HandleGuard(Handle);

#[cfg(windows)]
impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                EvtClose(self.0);
            }
        }
    }
}

/// Caché de metadatos del proveedor: abrir y cerrar el manejador por cada
/// evento multiplica el coste de leer un log con miles de entradas.
#[cfg(windows)]
struct MetadataCache {
    handles: std::collections::HashMap<String, Handle>,
}

#[cfg(windows)]
impl MetadataCache {
    fn new() -> Self {
        Self {
            handles: std::collections::HashMap::new(),
        }
    }

    fn get(&mut self, proveedor: &str) -> Handle {
        use std::ptr::null_mut;

        if let Some(handle) = self.handles.get(proveedor) {
            return *handle;
        }
        let Some(identidad) = wide_bytes(proveedor) else {
            return null_mut();
        };
        let handle = unsafe {
            EvtOpenPublisherMetadata(null_mut(), identidad.as_ptr(), null_mut(), 0, 0)
        };
        self.handles.insert(proveedor.to_string(), handle);
        handle
    }
}

#[cfg(windows)]
impl Drop for MetadataCache {
    fn drop(&mut self) {
        for handle in self.handles.values() {
            if !handle.is_null() {
                unsafe {
                    EvtClose(*handle);
                }
            }
        }
    }
}

#[cfg(windows)]
unsafe fn render_event_xml(event: Handle) -> Result<String, u32> {
    use std::ffi::c_void;
    use std::ptr::null_mut;

    // Dos llamadas: la primera (buffer vacío) devuelve el tamaño en bytes.
    let mut used: Dword = 0;
    let mut props: Dword = 0;
    let ok = EvtRender(
        null_mut(),
        event,
        EVT_RENDER_EVENT_XML,
        0,
        null_mut(),
        &mut used,
        &mut props,
    );
    if ok == 0 {
        let err = GetLastError();
        if err != ERROR_INSUFFICIENT_BUFFER && err != ERROR_SUCCESS {
            return Err(err);
        }
    }
    if used == 0 {
        return Ok(String::new());
    }

    let mut buf = vec![0u16; (used as usize + 1) / 2 + 1];
    let capacidad_bytes = (buf.len() * 2) as Dword;
    let ok = EvtRender(
        null_mut(),
        event,
        EVT_RENDER_EVENT_XML,
        capacidad_bytes,
        buf.as_mut_ptr() as *mut c_void,
        &mut used,
        &mut props,
    );
    if ok == 0 {
        return Err(GetLastError());
    }

    let unidades = (used as usize / 2).min(buf.len());
    let slice = &buf[..unidades];
    let slice = match slice.iter().position(|&c| c == 0) {
        Some(i) => &slice[..i],
        None => slice,
    };
    String::from_utf16(slice).map_err(|_| ERROR_INVALID_DATA)
}

#[cfg(windows)]
unsafe fn format_message(metadata: Handle, event: Handle) -> Option<String> {
    use std::ptr::null_mut;

    let mut used: Dword = 0;
    // En `EvtFormatMessage`, `BufferSize` y `BufferUsed` van en caracteres
    // (WCHAR), no en bytes como en `EvtRender`.
    let ok = EvtFormatMessage(
        metadata,
        event,
        0,
        0,
        null_mut(),
        EVT_FORMAT_MESSAGE_EVENT,
        0,
        null_mut(),
        &mut used,
    );
    if ok == 0 {
        let err = GetLastError();
        if err != ERROR_INSUFFICIENT_BUFFER {
            return None;
        }
    }
    if used == 0 {
        return None;
    }

    let mut buf = vec![0u16; used as usize + 1];
    let ok = EvtFormatMessage(
        metadata,
        event,
        0,
        0,
        null_mut(),
        EVT_FORMAT_MESSAGE_EVENT,
        buf.len() as Dword,
        buf.as_mut_ptr(),
        &mut used,
    );
    if ok == 0 {
        return None;
    }

    let unidades = (used as usize).min(buf.len());
    let slice = &buf[..unidades];
    let slice = match slice.iter().position(|&c| c == 0) {
        Some(i) => &slice[..i],
        None => slice,
    };
    String::from_utf16(slice).ok()
}

#[cfg(windows)]
unsafe fn render_event_con_cache(
    event: Handle,
    metadatos: &mut MetadataCache,
) -> Result<String, String> {
    use std::ptr::null_mut;

    let xml = render_event_xml(event).map_err(|code| win32_error("EvtRender", code))?;
    let metadata = match nombre_proveedor(&xml) {
        Some(proveedor) => metadatos.get(proveedor),
        None => null_mut(),
    };
    let mensaje = if metadata.is_null() {
        String::new()
    } else {
        format_message(metadata, event).unwrap_or_default()
    };
    let elemento = format!("<Message>{}</Message>", escapar_xml(&mensaje));
    Ok(inyectar_mensaje(xml, &elemento))
}

/// Renderiza un evento a la línea XML que consume `EvtxParser`, con su
/// `<Message>` ya formateado e inyectado (S3).
#[cfg(windows)]
pub fn render_event(event: Handle) -> Result<String, String> {
    let mut metadatos = MetadataCache::new();
    unsafe { render_event_con_cache(event, &mut metadatos) }
}

/// Suscripción en vivo a un canal de eventos (`EvtSubscribe`, push).
///
/// Cada evento nuevo llega por el callback ya renderizado como una línea XML
/// por el canal `mpsc` con el que se creó.
#[cfg(windows)]
pub struct LiveSubscription {
    handle: Handle,
    _ctx: Box<std::sync::mpsc::Sender<String>>,
}

/// Callback de `EvtSubscribe`: con `EvtSubscribeActionDeliver` entrega el evento
/// renderizado por el canal `mpsc` del contexto.
#[cfg(windows)]
unsafe extern "system" fn suscripcion_callback(
    action: Dword,
    user_context: Pvoid,
    event: Handle,
) -> Dword {
    if action == EVT_SUBSCRIBE_ACTION_DELIVER && !user_context.is_null() && !event.is_null() {
        let tx = &*(user_context as *const std::sync::mpsc::Sender<String>);
        if let Ok(linea) = render_event(event) {
            // Si el receptor ya no existe (tail detenido) se descarta.
            let _ = tx.send(linea);
        }
    }
    ERROR_SUCCESS
}

#[cfg(windows)]
impl LiveSubscription {
    /// Suscribe al canal (`System`, `Application`, …) y entrega cada evento
    /// nuevo como una línea XML por `tx`.
    pub fn subscribe(
        channel: &str,
        tx: std::sync::mpsc::Sender<String>,
    ) -> Result<LiveSubscription, String> {
        use std::ptr::null_mut;

        let canal = wide_bytes(channel)
            .ok_or_else(|| "evtx: el canal contiene NUL".to_string())?;
        let consulta = wide("*");
        let ctx = Box::into_raw(Box::new(tx));
        let handle = unsafe {
            EvtSubscribe(
                null_mut(),
                null_mut(),
                canal.as_ptr(),
                consulta.as_ptr(),
                null_mut(),
                ctx as *mut std::ffi::c_void,
                Some(suscripcion_callback),
                EVT_SUBSCRIBE_TO_FUTURE_EVENTS,
            )
        };
        if handle.is_null() {
            let code = unsafe { GetLastError() };
            // La suscripción no llegó a existir: se recupera la caja para no
            // filtrar el contexto.
            unsafe { drop(Box::from_raw(ctx)) };
            return Err(evtx_open_error("EvtSubscribe", code));
        }
        Ok(LiveSubscription {
            handle,
            _ctx: unsafe { Box::from_raw(ctx) },
        })
    }
}

#[cfg(windows)]
impl Drop for LiveSubscription {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                EvtClose(self.handle);
            }
        }
        // El contexto es el `Box::from_raw` que guarda `_ctx`: lo libera el
        // `Drop` del campo al destruirse la estructura.
    }
}

#[cfg(not(windows))]
/// Sin `wevtapi` no hay suscripciones en vivo.
pub struct LiveSubscription;

#[cfg(not(windows))]
impl LiveSubscription {
    pub fn subscribe(
        _channel: &str,
        _tx: std::sync::mpsc::Sender<String>,
    ) -> Result<LiveSubscription, String> {
        Err("evtx: solo disponible en Windows".to_string())
    }
}

#[cfg(windows)]
pub fn read_events(path: &str) -> Result<Vec<String>, String> {
    use std::ptr::null_mut;

    let path_wide = wide_bytes(path).ok_or_else(|| "evtx: la ruta contiene NUL".to_string())?;
    let consulta = wide("*");

    // Camino principal: consulta por ruta de fichero (válido para copias
    // exportadas). Sobre los `.evtx` vivos de `winevt\Logs` el servicio
    // devuelve acceso denegado, así que se consulta el canal por su nombre
    // (`System.evtx` -> `System`), que es el camino que funciona en vivo.
    //
    // Dirección **forward** (`EvtQueryForwardDirection`): el grid de LogScope
    // es más-antiguo-arriba y el tail añade lo nuevo al final; con reverse el
    // orden quedaría invertido respecto al del tail.
    let mut resultado = unsafe {
        EvtQuery(
            null_mut(),
            path_wide.as_ptr(),
            consulta.as_ptr(),
            EVT_QUERY_FILE_PATH | EVT_QUERY_FORWARD_DIRECTION,
        )
    };
    if resultado.is_null() {
        let code_ruta = unsafe { GetLastError() };
        // Solo el acceso denegado identifica un `.evtx` vivo bloqueado por el
        // servicio. Cualquier otro error (p. ej. un fichero corrupto) debe
        // devolverse tal cual, sin caer al canal homónimo del sistema.
        if code_ruta != ERROR_ACCESS_DENIED {
            return Err(evtx_open_error("EvtQuery(ruta)", code_ruta));
        }
        let Some(canal) = channel_name(std::path::Path::new(path)) else {
            return Err(evtx_open_error("EvtQuery(ruta)", code_ruta));
        };
        let canal_wide = wide_bytes(&canal)
            .ok_or_else(|| "evtx: el canal contiene NUL".to_string())?;
        let por_canal = unsafe {
            EvtQuery(
                null_mut(),
                canal_wide.as_ptr(),
                consulta.as_ptr(),
                EVT_QUERY_CHANNEL_PATH | EVT_QUERY_FORWARD_DIRECTION,
            )
        };
        if por_canal.is_null() {
            let code_canal = unsafe { GetLastError() };
            return Err(evtx_open_error(
                "EvtQuery(ruta/canal)",
                if code_canal != 0 { code_canal } else { code_ruta },
            ));
        }
        resultado = por_canal;
    }
    let _guard = HandleGuard(resultado);

    let mut metadatos = MetadataCache::new();

    const LOTE: usize = 64;
    let mut eventos = Vec::new();
    let mut handles: [Handle; LOTE] = [null_mut(); LOTE];

    loop {
        let mut devueltos: Dword = 0;
        let ok = unsafe {
            EvtNext(
                resultado,
                LOTE as Dword,
                handles.as_mut_ptr(),
                0, // timeout debe ser 0
                0,
                &mut devueltos,
            )
        };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            if code == ERROR_NO_MORE_ITEMS {
                break;
            }
            return Err(win32_error("EvtNext", code));
        }

        let cantidad = devueltos as usize;
        for idx in 0..cantidad {
            let evento = HandleGuard(handles[idx]);
            match unsafe { render_event_con_cache(evento.0, &mut metadatos) } {
                Ok(linea) => eventos.push(linea),
                Err(error) => {
                    // Cerrar los handles del lote que aún no se han consumido
                    // antes de abandonar por el error.
                    for pendiente in &handles[idx + 1..cantidad] {
                        if !pendiente.is_null() {
                            unsafe {
                                EvtClose(*pendiente);
                            }
                        }
                    }
                    return Err(error);
                }
            }
        }
    }

    Ok(eventos)
}

#[cfg(not(windows))]
pub fn read_events(_path: &str) -> Result<Vec<String>, String> {
    Err("evtx: solo disponible en Windows".to_string())
}

/// Nombre de canal para `wevtapi` a partir de la ruta de un `.evtx`: el *file
/// stem* (`System.evtx` -> `System`), traduciendo el `%4` con el que Windows
/// guarda los canales con barra (`Microsoft-Windows-X%4Y.evtx` ->
/// `Microsoft-Windows-X/Y`). `None` si no es un `.evtx` o la ruta no tiene
/// nombre utilizable.
pub fn channel_name(path: &std::path::Path) -> Option<String> {
    let extension = path.extension()?.to_str()?;
    if !extension.eq_ignore_ascii_case("evtx") {
        return None;
    }
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .map(|stem| stem.replace("%4", "/"))
}

/// Nombre del proveedor del evento a partir del XML de `EvtRender`.
fn nombre_proveedor(xml: &str) -> Option<&str> {
    let inicio = xml.find("<Provider")?;
    let resto = &xml[inicio..];
    let fin = resto.find('>')?;
    let etiqueta = &resto[..fin];
    let name = etiqueta.find("Name=")?;
    let tras_igual = &etiqueta[name + "Name=".len()..];
    let quote = tras_igual.chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let contenido = &tras_igual[quote.len_utf8()..];
    let cierre = contenido.find(quote)?;
    Some(&contenido[..cierre])
}

/// Escapa el texto del mensaje para que sea contenido XML válido y quede en
/// una sola línea (los mensajes de Windows suelen traer CRLF).
fn escapar_xml(texto: &str) -> String {
    let mut salida = String::with_capacity(texto.len());
    for c in texto.chars() {
        match c {
            '&' => salida.push_str("&amp;"),
            '<' => salida.push_str("&lt;"),
            '>' => salida.push_str("&gt;"),
            '"' => salida.push_str("&quot;"),
            '\'' => salida.push_str("&apos;"),
            '\r' => salida.push_str("&#13;"),
            '\n' => salida.push_str("&#10;"),
            c if (c as u32) < 0x20 && c != '\t' => salida.push(' '),
            c => salida.push(c),
        }
    }
    salida
}

/// Inserta el elemento `<Message>` como hijo directo de `<Event>`.
fn inyectar_mensaje(xml: String, elemento: &str) -> String {
    let mut xml = xml;
    if let Some(pos) = xml.rfind("</Event>") {
        xml.insert_str(pos, elemento);
    } else {
        xml.push_str(elemento);
    }
    xml
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;

    fn wide(text: &str) -> Vec<u16> {
        OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    #[test]
    fn evtx_open_error_distingue_acceso_denegado() {
        assert_eq!(
            evtx_open_error("EvtQuery(ruta)", 5),
            r#"{"code":"evtx_access_denied","params":{}}"#
        );
        assert_eq!(
            evtx_open_error("EvtSubscribe", 87),
            r#"{"code":"evtx_open_failed","params":{"message":"EvtSubscribe: 87"}}"#
        );
    }

    #[test]
    fn escapa_y_mantiene_una_linea() {
        assert_eq!(
            escapar_xml("a < b & \"c\"\r\nfin"),
            "a &lt; b &amp; &quot;c&quot;&#13;&#10;fin"
        );
    }

    #[test]
    fn inyecta_el_mensaje_antes_de_cerrar_event() {
        let xml = "<Event xmlns='x'><System/></Event>".to_string();
        let salida = inyectar_mensaje(xml, "<Message>hola</Message>");
        assert_eq!(
            salida,
            "<Event xmlns='x'><System/><Message>hola</Message></Event>"
        );
    }

    /// Lee el log System real y muestra eventos de muestra.
    #[test]
    #[ignore]
    fn spike_lee_evtx_real() {
        let ruta = r"C:\Windows\System32\winevt\Logs\System.evtx";
        let eventos = match read_events(ruta) {
            Ok(eventos) => eventos,
            Err(error) => panic!("no se pudo leer {ruta}: {error}"),
        };
        println!("eventos leídos de System.evtx: {}", eventos.len());
        assert!(!eventos.is_empty(), "System.evtx no debería estar vacío");

        let con_mensaje = eventos
            .iter()
            .filter(|evento| !evento.contains("<Message></Message>"))
            .count();
        println!("eventos con mensaje no vacío: {con_mensaje} / {}", eventos.len());

        for (i, evento) in eventos.iter().take(3).enumerate() {
            println!("--- evento {i} ---");
            println!("{evento}");
            assert!(evento.contains("<Event "), "falta el elemento Event");
            assert!(evento.contains("<Message>"), "falta el Message inyectado");
            assert!(!evento.contains('\n'), "debe ser una sola línea");
        }
        println!("--- último evento ---");
        println!("{}", eventos.last().unwrap());
        assert!(con_mensaje > 0, "EvtFormatMessage no produjo ningún mensaje");
    }

    /// Prueba si `EvtQuery` con `EvtQueryChannelPath` encuentra el canal System.
    #[test]
    #[ignore]
    fn spike_canal_system() {
        unsafe {
            let canal = wide("System");
            let consulta = wide("*");
            let h = EvtQuery(
                null_mut(),
                canal.as_ptr(),
                consulta.as_ptr(),
                EVT_QUERY_CHANNEL_PATH,
            );
            if h.is_null() {
                panic!("EvtQuery por canal falló: {}", GetLastError());
            }
            let mut handles = [null_mut(); 4];
            let mut devueltos = 0u32;
            let ok = EvtNext(
                h,
                4,
                handles.as_mut_ptr(),
                0,
                0,
                &mut devueltos,
            );
            println!(
                "canal System: EvtNext ok={ok}, devueltos={devueltos}, err={}",
                if ok == 0 { GetLastError() } else { 0 }
            );
            for handle in handles.iter().take(devueltos as usize) {
                EvtClose(*handle);
            }
            EvtClose(h);
            assert!(ok != 0 && devueltos > 0);
        }
    }

    #[test]
    fn channel_name_es_el_file_stem_solo_para_evtx() {
        use std::path::Path;

        assert_eq!(
            channel_name(Path::new(r"C:\Windows\System32\winevt\Logs\System.evtx")),
            Some("System".to_string())
        );
        assert_eq!(
            channel_name(Path::new("Application.EVTX")),
            Some("Application".to_string())
        );
        assert_eq!(channel_name(Path::new("app.log")), None);
        assert_eq!(channel_name(Path::new("sin_extension")), None);
    }

    #[test]
    fn channel_name_traduce_el_4_de_canales_windows() {
        use std::path::Path;

        assert_eq!(
            channel_name(Path::new(
                r"C:\Windows\System32\winevt\Logs\Microsoft-Windows-AppID%4Operational.evtx"
            )),
            Some("Microsoft-Windows-AppID/Operational".to_string())
        );
    }

    #[test]
    fn evtx_corrupto_no_lee_el_canal_vivo() {
        let dir = std::env::temp_dir().join(format!("logscope-evtx-corrupto-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fichero = dir.join("System.evtx");
        std::fs::write(&fichero, b"").unwrap();

        let resultado = read_events(&fichero.to_string_lossy());
        let error = match resultado {
            Ok(eventos) => panic!(
                "un .evtx corrupto no debe abrir el canal vivo (devolvió {} eventos)",
                eventos.len()
            ),
            Err(error) => error,
        };
        assert!(
            error.contains("evtx_open_failed"),
            "error inesperado: {error}"
        );

        let _ = std::fs::remove_file(fichero);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nombre_proveedor_admite_comillas_simples_y_dobles() {
        let simple = "<Event><System><Provider Name='DCOM' Guid='x'/></System></Event>";
        let doble = "<Event><System><Provider Name=\"DCOM\" Guid=\"x\"/></System></Event>";
        assert_eq!(nombre_proveedor(simple), Some("DCOM"));
        assert_eq!(nombre_proveedor(doble), Some("DCOM"));
        assert_eq!(nombre_proveedor("<Event><System/></Event>"), None);
    }
}
