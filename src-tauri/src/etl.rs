//! Lectura de trazas ETW (`.etl`) mediante `OpenTrace`/`ProcessTrace` de
//! `advapi32.dll` y decodificación con TDH (`tdh.dll`), FFI crudo sin
//! dependencias nuevas.

#[cfg(windows)]
#[allow(dead_code)]
mod ffi {
    use std::ffi::c_void;

    pub type Handle = u64;
    pub type Dword = u32;
    pub type Pvoid = *mut c_void;
    pub type Pwstr = *mut u16;
    pub type TdhHandle = *mut c_void;
    pub type TdhStatus = u32;

    pub const ERROR_SUCCESS: u32 = 0;
    pub const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

    pub const PROCESS_TRACE_MODE_EVENT_RECORD: u32 = 0x1000_0000;
    pub const INVALID_PROCESSTRACE_HANDLE: u64 = u64::MAX;

    pub const EVENT_HEADER_FLAG_EXTENDED_INFO: u16 = 0x0001;
    pub const EVENT_HEADER_FLAG_32_BIT_HEADER: u16 = 0x0020;
    pub const EVENT_HEADER_EXT_TYPE_EVENT_SCHEMA_TL: u16 = 0x000B;

    pub const PROPERTY_STRUCT: u32 = 0x1;
    pub const PROPERTY_PARAM_LENGTH: u32 = 0x2;
    pub const PROPERTY_PARAM_COUNT: u32 = 0x4;

    pub const DECODING_SOURCE_XML_FILE: u32 = 0;
    pub const DECODING_SOURCE_WBEM: u32 = 1;
    pub const DECODING_SOURCE_WPP: u32 = 2;
    pub const DECODING_SOURCE_TLG: u32 = 3;

    #[repr(C)]
    #[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
    pub struct Guid {
        pub data1: u32,
        pub data2: u16,
        pub data3: u16,
        pub data4: [u8; 8],
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct EventDescriptor {
        pub id: u16,
        pub version: u8,
        pub channel: u8,
        pub level: u8,
        pub opcode: u8,
        pub task: u16,
        pub keyword: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct EventHeader {
        pub size: u16,
        pub header_type: u16,
        pub flags: u16,
        pub event_property: u16,
        pub thread_id: u32,
        pub process_id: u32,
        pub time_stamp: i64,
        pub provider_id: Guid,
        pub event_descriptor: EventDescriptor,
        pub processor_time: u64,
        pub activity_id: Guid,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct EventHeaderExtendedDataItem {
        pub reserved1: u16,
        pub ext_type: u16,
        pub linkage: u16,
        pub data_size: u16,
        pub data_ptr: u64,
    }

    #[repr(C)]
    pub struct EventRecord {
        pub event_header: EventHeader,
        /// `ETW_BUFFER_CONTEXT` ocupa 4 bytes.
        pub buffer_context: u32,
        pub extended_data_count: u16,
        pub user_data_length: u16,
        pub extended_data: Pvoid,
        pub user_data: Pvoid,
        pub user_context: Pvoid,
    }

    pub type EventRecordCallback = Option<unsafe extern "system" fn(*mut EventRecord)>;

    /// `EVENT_TRACE_LOGFILEW` (x64, 448 bytes). `CurrentEvent` (88 bytes) y
    /// `LogfileHeader` (280 bytes) van como bloques opacos: el llamador solo
    /// rellena la cabecera y los callbacks, y la API los usa por dentro.
    #[repr(C)]
    pub struct EventTraceLogfileW {
        pub log_file_name: Pwstr,
        pub logger_name: Pwstr,
        pub current_time: i64,
        pub buffers_read: u32,
        pub process_trace_mode: u32,
        pub current_event: [u8; 88],
        pub logfile_header: [u8; 280],
        pub buffer_callback: Pvoid,
        pub buffer_size: u32,
        pub filled: u32,
        pub events_lost: u32,
        pub _padding1: u32,
        pub event_record_callback: EventRecordCallback,
        pub is_kernel_trace: u32,
        pub _padding2: u32,
        pub context: Pvoid,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct EventPropertyInfo {
        pub flags: u32,
        pub name_offset: u32,
        /// Para tipos no struct: `InType`.
        /// Para struct: `StructStartIndex` (mismo offset en la unión).
        pub in_type: u16,
        /// Para tipos no struct: `OutType`.
        /// Para struct: `NumOfStructMembers` (mismo offset en la unión).
        pub out_type: u16,
        pub map_name_offset: u32,
        pub count: u16,
        pub length: u16,
        pub reserved: u32,
    }

    /// Parte fija de `TRACE_EVENT_INFO`, hasta `Flags`. El array
    /// `EventPropertyInfoArray` empieza justo después (offset 112).
    #[repr(C)]
    pub struct TraceEventInfoHeader {
        pub provider_guid: Guid,
        pub event_guid: Guid,
        pub event_descriptor: EventDescriptor,
        pub decoding_source: u32,
        pub provider_name_offset: u32,
        pub level_name_offset: u32,
        pub channel_name_offset: u32,
        pub keywords_name_offset: u32,
        pub task_name_offset: u32,
        pub opcode_name_offset: u32,
        pub event_message_offset: u32,
        pub provider_message_offset: u32,
        pub binary_xml_offset: u32,
        pub binary_xml_size: u32,
        pub event_name_offset: u32,
        pub event_attributes_offset: u32,
        pub property_count: u32,
        pub top_level_property_count: u32,
        pub flags: u32,
    }

    #[repr(C)]
    pub struct PropertyDataDescriptor {
        pub property_name: u64,
        pub array_index: u32,
        pub reserved: u32,
    }

    #[link(name = "advapi32")]
    extern "system" {
        pub fn OpenTraceW(logfile: *mut EventTraceLogfileW) -> Handle;
        pub fn ProcessTrace(
            handle_array: *const Handle,
            handle_count: u32,
            start_time: *mut c_void,
            end_time: *mut c_void,
        ) -> u32;
        pub fn CloseTrace(trace_handle: Handle) -> u32;
    }

    #[link(name = "tdh")]
    extern "system" {
        pub fn TdhGetEventInformation(
            event: *mut EventRecord,
            tdh_context_count: u32,
            tdh_context: *mut c_void,
            buffer: *mut TraceEventInfoHeader,
            buffer_size: *mut u32,
        ) -> TdhStatus;

        pub fn TdhGetPropertySize(
            event: *mut EventRecord,
            tdh_context_count: u32,
            tdh_context: *mut c_void,
            property_data_count: u32,
            property_data: *const PropertyDataDescriptor,
            property_size: *mut u32,
        ) -> TdhStatus;

        pub fn TdhGetProperty(
            event: *mut EventRecord,
            tdh_context_count: u32,
            tdh_context: *mut c_void,
            property_data_count: u32,
            property_data: *const PropertyDataDescriptor,
            buffer_size: u32,
            buffer: *mut u8,
        ) -> TdhStatus;

        pub fn TdhFormatProperty(
            event_info: *mut TraceEventInfoHeader,
            map_info: *mut c_void,
            pointer_size: u32,
            property_in_type: u16,
            property_out_type: u16,
            property_length: u16,
            user_data_length: u16,
            user_data: *const u8,
            buffer_size: *mut u32,
            buffer: *mut u16,
            user_data_consumed: *mut u16,
        ) -> TdhStatus;

        pub fn TdhLoadManifest(manifest: Pwstr) -> TdhStatus;
        pub fn TdhUnloadManifest(manifest: Pwstr) -> TdhStatus;

        pub fn TdhOpenDecodingHandle(handle: *mut TdhHandle) -> TdhStatus;
        pub fn TdhCloseDecodingHandle(handle: TdhHandle) -> TdhStatus;
        pub fn TdhGetWppProperty(
            handle: TdhHandle,
            event: *mut EventRecord,
            property_name: Pwstr,
            buffer_size: *mut u32,
            buffer: *mut u8,
        ) -> TdhStatus;
        pub fn TdhGetWppMessage(
            handle: TdhHandle,
            event: *mut EventRecord,
            buffer_size: *mut u32,
            buffer: *mut u8,
        ) -> TdhStatus;
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetLastError() -> u32;
    }
}

#[cfg(windows)]
use self::ffi::*;

#[cfg(windows)]
use std::collections::HashMap;
#[cfg(windows)]
use std::ptr::null_mut;
#[cfg(windows)]
use std::sync::atomic::{AtomicPtr, Ordering};
#[cfg(windows)]
use std::sync::Mutex;

/// Una traza a la vez: el callback de `ProcessTrace` obtiene el colector por
/// esta variable global y el candado evita dos lecturas concurrentes.
#[cfg(windows)]
static COLLECTOR_ACTIVO: AtomicPtr<Collector> = AtomicPtr::new(null_mut());
#[cfg(windows)]
static LECTURA_CANDADO: Mutex<()> = Mutex::new(());

#[cfg(windows)]
#[derive(Default, Debug)]
#[allow(dead_code)]
struct Diagnostics {
    total: u64,
    info_ok: u64,
    info_err: u64,
    source_xml: u64,
    source_wbem: u64,
    source_wpp: u64,
    source_tlg: u64,
    source_otro: u64,
    con_provider_name: u64,
    con_event_name: u64,
    con_level_name: u64,
    con_task_name: u64,
    con_opcode_name: u64,
    con_keywords_name: u64,
    con_event_message: u64,
    con_provider_message: u64,
    propiedades_ok: u64,
    propiedades_err: u64,
    eventos_con_propiedades: u64,
    wpp_con_propiedades: u64,
}

#[cfg(windows)]
#[derive(Clone, PartialEq, Eq, Hash)]
struct EventKey {
    provider: Guid,
    id: u16,
    version: u8,
    channel: u8,
    level: u8,
    opcode: u8,
    task: u16,
    keyword: u64,
    flags: u16,
    /// Metadatos TraceLogging (`EVENT_HEADER_EXT_TYPE_EVENT_SCHEMA_TL`): dos
    /// eventos del mismo proveedor con el mismo descriptor pueden tener
    /// esquemas distintos, así que forman parte de la clave de caché.
    schema_tl: Vec<u8>,
}

#[cfg(windows)]
#[derive(Clone, Copy)]
struct ProcessedProp {
    offset: usize,
    in_type: u16,
}

#[cfg(windows)]
struct Collector {
    lineas: Vec<String>,
    cache: HashMap<EventKey, Option<Vec<u64>>>,
    diagnostico: Diagnostics,
    /// Si es `Some`, el callback descarta los eventos cuyo `time` (epoch ms)
    /// no sea estrictamente mayor que este valor.
    desde_ms: Option<i64>,
}

#[cfg(windows)]
fn wide(texto: &str) -> Option<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;

    if texto.contains('\0') {
        return None;
    }
    Some(
        std::ffi::OsStr::new(texto)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect(),
    )
}

#[cfg(windows)]
fn filetime_a_millis(filetime: i64) -> i64 {
    const EPOCA_UNIX_100NS: i64 = 116_444_736_000_000_000;
    (filetime - EPOCA_UNIX_100NS) / 10_000
}

/// ¿Entra el evento en la lectura? Con `since_ms` solo pasan los eventos cuyo
/// `time` (epoch ms) sea estrictamente posterior; `None` deja pasar todos. Se
/// compara sobre el FILETIME crudo de la cabecera para no gastar la
/// decodificación TDH en los eventos ya vistos.
#[cfg(windows)]
fn evento_posterior(time_stamp: i64, since_ms: Option<i64>) -> bool {
    match since_ms {
        Some(desde) => filetime_a_millis(time_stamp) > desde,
        None => true,
    }
}

#[cfg(windows)]
fn nivel_por_numero(nivel: u8) -> &'static str {
    match nivel {
        0 => "LogAlways",
        1 => "Critical",
        2 => "Error",
        3 => "Warning",
        4 => "Information",
        5 => "Verbose",
        _ => "Unknown",
    }
}

#[cfg(windows)]
fn guid_a_texto(guid: &Guid) -> String {
    format!(
        "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
        guid.data1,
        guid.data2,
        guid.data3,
        guid.data4[0],
        guid.data4[1],
        guid.data4[2],
        guid.data4[3],
        guid.data4[4],
        guid.data4[5],
        guid.data4[6],
        guid.data4[7]
    )
}

#[cfg(windows)]
fn payload_hex(datos: *const u8, longitud: usize) -> String {
    if datos.is_null() || longitud == 0 {
        return String::new();
    }
    let bytes = unsafe { std::slice::from_raw_parts(datos, longitud) };
    let mut texto = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut texto, "{byte:02x}");
    }
    texto
}

/// Extrae una cadena UTF-16 terminada en NUL a partir de su offset dentro del
/// buffer de `TRACE_EVENT_INFO`.
#[cfg(windows)]
unsafe fn texto_por_offset(buffer: &[u64], offset: u32) -> Option<String> {
    if offset == 0 {
        return None;
    }
    let bytes_len = buffer.len() * 8;
    let inicio = offset as usize;
    if inicio + 2 > bytes_len {
        return None;
    }
    let bytes = std::slice::from_raw_parts(buffer.as_ptr() as *const u8, bytes_len);
    let mut unidades: Vec<u16> = Vec::new();
    let mut pos = inicio;
    while pos + 2 <= bytes_len {
        let unidad = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
        if unidad == 0 {
            break;
        }
        unidades.push(unidad);
        pos += 2;
        if unidades.len() > 65_536 {
            break;
        }
    }
    if unidades.is_empty() {
        None
    } else {
        Some(String::from_utf16_lossy(&unidades))
    }
}

#[cfg(windows)]
fn schema_tl(ev: &EventRecord) -> Vec<u8> {
    let mut datos = Vec::new();
    if ev.event_header.flags & EVENT_HEADER_FLAG_EXTENDED_INFO == 0
        || ev.extended_data_count == 0
        || ev.extended_data.is_null()
    {
        return datos;
    }
    unsafe {
        let items = std::slice::from_raw_parts(
            ev.extended_data as *const EventHeaderExtendedDataItem,
            ev.extended_data_count as usize,
        );
        for item in items {
            if item.ext_type == EVENT_HEADER_EXT_TYPE_EVENT_SCHEMA_TL
                && item.data_size > 0
                && item.data_ptr != 0
                && (item.data_size as usize) <= 1_048_576
            {
                let trozo = std::slice::from_raw_parts(
                    item.data_ptr as *const u8,
                    item.data_size as usize,
                );
                datos.extend_from_slice(trozo);
            }
        }
    }
    datos
}

#[cfg(windows)]
unsafe fn obtener_event_info(record: *mut EventRecord) -> Option<Vec<u64>> {
    let mut tamano: u32 = 0;
    let estado = TdhGetEventInformation(record, 0, null_mut(), null_mut(), &mut tamano);
    if estado != ERROR_INSUFFICIENT_BUFFER && estado != ERROR_SUCCESS {
        return None;
    }
    if tamano == 0 {
        return None;
    }

    let palabras = (tamano as usize).div_ceil(8).max(1);
    let mut buffer = vec![0u64; palabras];
    let mut capacidad = (palabras * 8) as u32;
    let estado = TdhGetEventInformation(
        record,
        0,
        null_mut(),
        buffer.as_mut_ptr() as *mut TraceEventInfoHeader,
        &mut capacidad,
    );
    if estado != ERROR_SUCCESS {
        return None;
    }
    Some(buffer)
}

#[cfg(windows)]
unsafe fn asegurar_event_info<'a>(
    record: *mut EventRecord,
    cache: &'a mut HashMap<EventKey, Option<Vec<u64>>>,
    key: &EventKey,
) -> Option<&'a [u64]> {
    if !cache.contains_key(key) {
        let obtenido = obtener_event_info(record);
        cache.insert(key.clone(), obtenido);
    }
    cache.get(key).and_then(|valor| valor.as_deref())
}

#[cfg(windows)]
fn leer_numerico(datos: *const u8, total: usize, prop: ProcessedProp) -> Option<u32> {
    let tamano = match prop.in_type {
        // INT8, UINT8
        3 | 4 => 1,
        // INT16, UINT16
        5 | 6 => 2,
        // INT32, UINT32, HEXINT32
        7 | 8 | 20 => 4,
        // INT64, UINT64, HEXINT64
        9 | 10 | 21 => 8,
        // FLOAT
        11 => 4,
        // DOUBLE
        12 => 8,
        // BOOLEAN
        13 => 4,
        // POINTER, FILETIME, SIZET
        16 | 17 | 24 => 8,
        _ => return None,
    };
    if prop.offset + tamano > total {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(datos.add(prop.offset), tamano) };
    let valor = match tamano {
        1 => bytes[0] as u64,
        2 => u16::from_le_bytes([bytes[0], bytes[1]]) as u64,
        4 => u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as u64,
        8 => u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]),
        _ => return None,
    };
    Some(valor.min(u32::MAX as u64) as u32)
}

#[cfg(windows)]
unsafe fn formatear_propiedad(
    info_ptr: *mut TraceEventInfoHeader,
    in_type: u16,
    out_type: u16,
    length: u16,
    pointer_size: u32,
    datos: *const u8,
    total: usize,
    offset: usize,
    diagnostico: &mut Diagnostics,
) -> Option<(String, u16)> {
    let restante = total.saturating_sub(offset);
    if restante == 0 && total > 0 {
        return None;
    }
    let wchar_len = restante.min(u16::MAX as usize) as u16;
    let datos_actuales = datos.add(offset);

    let mut tamano: u32 = 0;
    let mut consumido: u16 = 0;
    let estado = TdhFormatProperty(
        info_ptr,
        null_mut(),
        pointer_size,
        in_type,
        out_type,
        length,
        wchar_len,
        datos_actuales,
        &mut tamano,
        null_mut(),
        &mut consumido,
    );
    if estado != ERROR_SUCCESS && estado != ERROR_INSUFFICIENT_BUFFER {
        diagnostico.propiedades_err += 1;
        return None;
    }

    let mut valor = String::new();
    if tamano > 0 {
        let mut salida = vec![0u16; (tamano as usize).div_ceil(2) + 1];
        let mut capacidad = (salida.len() * 2) as u32;
        let estado = TdhFormatProperty(
            info_ptr,
            null_mut(),
            pointer_size,
            in_type,
            out_type,
            length,
            wchar_len,
            datos_actuales,
            &mut capacidad,
            salida.as_mut_ptr(),
            &mut consumido,
        );
        if estado != ERROR_SUCCESS {
            diagnostico.propiedades_err += 1;
            return None;
        }
        let caracteres = ((capacidad as usize) / 2).min(salida.len());
        let trozo = &salida[..caracteres];
        let fin = trozo.iter().position(|&c| c == 0).unwrap_or(trozo.len());
        valor = String::from_utf16_lossy(&trozo[..fin]);
    }

    diagnostico.propiedades_ok += 1;
    Some((valor, consumido))
}

#[cfg(windows)]
unsafe fn procesar_propiedad(
    info_ptr: *mut TraceEventInfoHeader,
    buffer_info: &[u64],
    props: *const EventPropertyInfo,
    prop_count: usize,
    index: usize,
    nombre_padre: Option<&str>,
    pointer_size: u32,
    datos: *const u8,
    total: usize,
    offset: &mut usize,
    procesadas: &mut Vec<Option<ProcessedProp>>,
    profundidad: usize,
    salida: &mut Vec<String>,
    diagnostico: &mut Diagnostics,
) {
    if index >= prop_count || profundidad > 8 || salida.len() > 512 {
        return;
    }
    let prop = *props.add(index);
    let nombre = texto_por_offset(buffer_info, prop.name_offset);

    if prop.flags & PROPERTY_STRUCT != 0 {
        let inicio_miembros = prop.in_type as usize;
        let num_miembros = prop.out_type as usize;
        let repeticiones = if prop.flags & PROPERTY_PARAM_COUNT != 0 {
            procesadas
                .get(prop.count as usize)
                .and_then(|valor| *valor)
                .and_then(|procesada| {
                    leer_numerico(datos, total, procesada).map(|n| n as usize)
                })
                .unwrap_or(0)
                .max(1)
        } else if prop.count == 0 {
            1
        } else {
            prop.count as usize
        }
        .min(256);
        let prefijo = match (&nombre, nombre_padre) {
            (Some(n), Some(p)) => Some(format!("{p}.{n}")),
            (Some(n), None) => Some(n.clone()),
            (None, Some(p)) => Some(p.to_string()),
            (None, None) => None,
        };
        for _ in 0..repeticiones {
            for miembro in inicio_miembros..inicio_miembros + num_miembros {
                procesar_propiedad(
                    info_ptr,
                    buffer_info,
                    props,
                    prop_count,
                    miembro,
                    prefijo.as_deref(),
                    pointer_size,
                    datos,
                    total,
                    offset,
                    procesadas,
                    profundidad + 1,
                    salida,
                    diagnostico,
                );
            }
        }
        return;
    }

    let mut count = if prop.flags & PROPERTY_PARAM_COUNT != 0 {
        procesadas
            .get(prop.count as usize)
            .and_then(|valor| *valor)
            .and_then(|procesada| leer_numerico(datos, total, procesada))
            .unwrap_or(0) as usize
    } else {
        prop.count as usize
    };
    if count == 0 {
        count = 1;
    }
    let count = count.min(1024);

    let length = if prop.flags & PROPERTY_PARAM_LENGTH != 0 {
        procesadas
            .get(prop.length as usize)
            .and_then(|valor| *valor)
            .and_then(|procesada| leer_numerico(datos, total, procesada))
            .map(|n| n.min(u16::MAX as u32) as u16)
            .unwrap_or(prop.length)
    } else {
        prop.length
    };

    let nombre_completo = match (&nombre, nombre_padre) {
        (Some(n), Some(p)) => format!("{p}.{n}"),
        (Some(n), None) => n.clone(),
        (None, Some(p)) => format!("{p}[{index}]"),
        (None, None) => format!("[{}]", index),
    };

    let inicio = *offset;
    let mut valores: Vec<String> = Vec::new();
    for _ in 0..count {
        match formatear_propiedad(
            info_ptr,
            prop.in_type,
            prop.out_type,
            length,
            pointer_size,
            datos,
            total,
            *offset,
            diagnostico,
        ) {
            Some((valor, consumido)) => {
                valores.push(valor);
                if consumido == 0 {
                    break;
                }
                *offset = (*offset).saturating_add(consumido as usize);
            }
            None => break,
        }
    }

    if let Some(anterior) = procesadas.get_mut(index) {
        *anterior = Some(ProcessedProp {
            offset: inicio,
            in_type: prop.in_type,
        });
    }

    if valores.is_empty() {
        return;
    }
    let valor = valores.join(", ");
    salida.push(format!("{nombre_completo}={valor}"));
}

#[cfg(windows)]
fn mensaje_con_info(
    record: *mut EventRecord,
    buffer: &[u64],
    diagnostico: &mut Diagnostics,
) -> String {
    unsafe {
        let ev = &*record;
        let bytes_len = buffer.len() * 8;
        if bytes_len < std::mem::size_of::<TraceEventInfoHeader>() {
            return String::new();
        }
        let info_ptr = buffer.as_ptr() as *mut TraceEventInfoHeader;
        let info = &*info_ptr;

        match info.decoding_source {
            DECODING_SOURCE_XML_FILE => diagnostico.source_xml += 1,
            DECODING_SOURCE_WBEM => diagnostico.source_wbem += 1,
            DECODING_SOURCE_WPP => diagnostico.source_wpp += 1,
            DECODING_SOURCE_TLG => diagnostico.source_tlg += 1,
            _ => diagnostico.source_otro += 1,
        }
        if texto_por_offset(buffer, info.provider_name_offset).is_some() {
            diagnostico.con_provider_name += 1;
        }
        if texto_por_offset(buffer, info.event_name_offset).is_some() {
            diagnostico.con_event_name += 1;
        }
        if texto_por_offset(buffer, info.level_name_offset).is_some() {
            diagnostico.con_level_name += 1;
        }
        if texto_por_offset(buffer, info.task_name_offset).is_some() {
            diagnostico.con_task_name += 1;
        }
        if texto_por_offset(buffer, info.opcode_name_offset).is_some() {
            diagnostico.con_opcode_name += 1;
        }
        if texto_por_offset(buffer, info.keywords_name_offset).is_some() {
            diagnostico.con_keywords_name += 1;
        }
        if texto_por_offset(buffer, info.event_message_offset).is_some() {
            diagnostico.con_event_message += 1;
        }
        if texto_por_offset(buffer, info.provider_message_offset).is_some() {
            diagnostico.con_provider_message += 1;
        }

        // Los eventos WPP sin TMF/manifiesto traen un esquema genérico que
        // `TdhFormatProperty` rechaza (ERROR_NOT_SUPPORTED = 50) y
        // `TdhGetWppMessage` contesta «No Format Information found».
        if info.decoding_source == DECODING_SOURCE_WPP {
            return String::new();
        }

        let disponible = (bytes_len - std::mem::size_of::<TraceEventInfoHeader>()) / 24;
        let prop_count = (info.property_count as usize).min(disponible);
        let top_level = (info.top_level_property_count as usize).min(prop_count);
        if top_level == 0 || prop_count == 0 {
            return String::new();
        }

        let props = (buffer.as_ptr() as *const u8)
            .add(std::mem::size_of::<TraceEventInfoHeader>())
            as *const EventPropertyInfo;
        let datos = ev.user_data as *const u8;
        let total = ev.user_data_length as usize;
        let pointer_size = if ev.event_header.flags & EVENT_HEADER_FLAG_32_BIT_HEADER != 0 {
            4
        } else {
            8
        };

        let mut offset = 0usize;
        let mut procesadas: Vec<Option<ProcessedProp>> = vec![None; prop_count];
        let mut salida: Vec<String> = Vec::new();
        for index in 0..top_level {
            procesar_propiedad(
                info_ptr,
                buffer,
                props,
                prop_count,
                index,
                None,
                pointer_size,
                datos,
                total,
                &mut offset,
                &mut procesadas,
                0,
                &mut salida,
                diagnostico,
            );
        }

        if !salida.is_empty() {
            diagnostico.eventos_con_propiedades += 1;
            if info.decoding_source == DECODING_SOURCE_WPP {
                diagnostico.wpp_con_propiedades += 1;
            }
            return salida.join("; ");
        }
        String::new()
    }
}

#[cfg(windows)]
unsafe fn decodificar_evento(record: *mut EventRecord, colector: &mut Collector) -> String {
    let ev = &*record;
    let cabecera = &ev.event_header;
    let descriptor = &cabecera.event_descriptor;
    let diagnostico = &mut colector.diagnostico;
    diagnostico.total += 1;

    let key = EventKey {
        provider: cabecera.provider_id,
        id: descriptor.id,
        version: descriptor.version,
        channel: descriptor.channel,
        level: descriptor.level,
        opcode: descriptor.opcode,
        task: descriptor.task,
        keyword: descriptor.keyword,
        flags: cabecera.flags,
        schema_tl: schema_tl(ev),
    };

    let mut nivel = nivel_por_numero(descriptor.level).to_string();
    let mut provider = guid_a_texto(&cabecera.provider_id);
    let mut task = descriptor.task.to_string();
    let mut opcode = descriptor.opcode.to_string();
    let mut keyword = format!("0x{:x}", descriptor.keyword);
    let mut mensaje = String::new();

    let info = asegurar_event_info(record, &mut colector.cache, &key);
    if let Some(buffer) = info {
        diagnostico.info_ok += 1;
        if let Some(header) = (buffer.as_ptr() as *const TraceEventInfoHeader).as_ref() {
            if header.decoding_source == DECODING_SOURCE_WPP {
                // En WPP los nombres de TDH son marcadores («Unknown»,
                // « 17»); si hay nombre real de proveedor se usa, si no el GUID.
                if let Some(valor) = texto_por_offset(buffer, header.provider_name_offset) {
                    let valor = valor.trim();
                    if !valor.is_empty() && valor != "Unknown" {
                        provider = valor.to_string();
                    }
                }
            } else {
                if let Some(valor) = texto_por_offset(buffer, header.provider_name_offset) {
                    let valor = valor.trim();
                    if !valor.is_empty() {
                        provider = valor.to_string();
                    }
                }
                if let Some(valor) = texto_por_offset(buffer, header.level_name_offset) {
                    let valor = valor.trim();
                    if !valor.is_empty() {
                        nivel = valor.to_string();
                    }
                }
                if let Some(valor) = texto_por_offset(buffer, header.task_name_offset) {
                    let valor = valor.trim();
                    if !valor.is_empty() {
                        task = valor.to_string();
                    }
                }
                if let Some(valor) = texto_por_offset(buffer, header.opcode_name_offset) {
                    let valor = valor.trim();
                    if !valor.is_empty() {
                        opcode = valor.to_string();
                    }
                }
                if let Some(valor) = texto_por_offset(buffer, header.keywords_name_offset) {
                    let valor = valor.trim();
                    if !valor.is_empty() {
                        keyword = valor.to_string();
                    }
                }
            }
        }
        let props = mensaje_con_info(record, buffer, diagnostico);
        if !props.is_empty() {
            mensaje = props;
        }
    } else {
        diagnostico.info_err += 1;
    }

    if mensaje.is_empty() {
        let datos = ev.user_data as *const u8;
        mensaje = payload_hex(datos, ev.user_data_length as usize);
    }

    let objeto = serde_json::json!({
        "time": filetime_a_millis(cabecera.time_stamp),
        "level": nivel,
        "provider": provider,
        "eventid": descriptor.id,
        "task": task,
        "opcode": opcode,
        "keyword": keyword,
        "process": cabecera.process_id,
        "thread": cabecera.thread_id,
        "message": mensaje,
    });
    objeto.to_string()
}

#[cfg(windows)]
unsafe extern "system" fn evento_callback(record: *mut EventRecord) {
    if record.is_null() {
        return;
    }
    let puntero = COLLECTOR_ACTIVO.load(Ordering::SeqCst);
    if puntero.is_null() {
        return;
    }
    let colector = &mut *(puntero as *mut Collector);
    if !evento_posterior(
        (*record).event_header.time_stamp,
        colector.desde_ms,
    ) {
        return;
    }
    let linea = decodificar_evento(record, colector);
    colector.lineas.push(linea);
}

#[cfg(windows)]
struct LimpiarColector;

#[cfg(windows)]
impl Drop for LimpiarColector {
    fn drop(&mut self) {
        COLLECTOR_ACTIVO.store(null_mut(), Ordering::SeqCst);
    }
}

/// Error de apertura de una traza `.etl` hacia la interfaz: el código
/// `etl_open_failed` del catálogo con el detalle de Windows como parámetro,
/// igual que `evtx_open_failed` en `evtx.rs`. Así el texto visible se compone
/// traducido en la interfaz en vez de viajar como frase suelta del núcleo.
fn etl_open_error(detalle: &str) -> String {
    crate::error_json("etl_open_failed", &[("message", detalle)])
}

#[cfg(windows)]
fn read_events_detallado(path: &str) -> Result<(Vec<String>, Diagnostics), String> {
    read_events_filtrado(path, None)
}

#[cfg(windows)]
fn read_events_filtrado(
    path: &str,
    since_ms: Option<i64>,
) -> Result<(Vec<String>, Diagnostics), String> {
    let ruta = wide(path).ok_or_else(|| etl_open_error("la ruta contiene NUL"))?;
    let _candado = match LECTURA_CANDADO.lock() {
        Ok(guardia) => guardia,
        Err(envenenado) => envenenado.into_inner(),
    };

    let mut colector = Collector {
        lineas: Vec::new(),
        cache: HashMap::new(),
        diagnostico: Diagnostics::default(),
        desde_ms: since_ms,
    };

    unsafe {
        let mut logfile: EventTraceLogfileW = std::mem::zeroed();
        logfile.log_file_name = ruta.as_ptr() as *mut u16;
        logfile.logger_name = null_mut();
        logfile.process_trace_mode = PROCESS_TRACE_MODE_EVENT_RECORD;
        logfile.event_record_callback = Some(evento_callback);

        let handle = OpenTraceW(&mut logfile);
        if handle == INVALID_PROCESSTRACE_HANDLE || handle == 0 {
            let codigo = GetLastError();
            return Err(etl_open_error(&format!(
                "OpenTraceW falló (error de Windows {codigo})"
            )));
        }

        COLLECTOR_ACTIVO.store(&mut colector as *mut Collector, Ordering::SeqCst);
        let _limpiar = LimpiarColector;

        let estado = ProcessTrace(&handle, 1, null_mut(), null_mut());
        CloseTrace(handle);

        if estado != ERROR_SUCCESS {
            return Err(etl_open_error(&format!(
                "ProcessTrace falló (error de Windows {estado})"
            )));
        }
    }

    Ok((colector.lineas, colector.diagnostico))
}

#[cfg(windows)]
pub fn read_events(path: &str) -> Result<Vec<String>, String> {
    read_events_detallado(path).map(|(lineas, _)| lineas)
}

/// Igual que [`read_events`], pero devuelve solo los eventos cuyo `time`
/// (epoch ms) sea estrictamente mayor que `since_ms`. El filtro se aplica en
/// el callback de `ProcessTrace` comparando el FILETIME de la cabecera, antes
/// de llamar a TDH: así no se decodifican los eventos ya vistos. Es más
/// simple que pasar `StartTime` a `ProcessTrace` y reutiliza el mismo camino
/// de lectura y decodificación.
#[cfg(windows)]
pub fn read_events_since(path: &str, since_ms: i64) -> Result<Vec<String>, String> {
    read_events_filtrado(path, Some(since_ms)).map(|(lineas, _)| lineas)
}

#[cfg(not(windows))]
pub fn read_events(_path: &str) -> Result<Vec<String>, String> {
    Err(etl_open_error("solo disponible en Windows"))
}

#[cfg(not(windows))]
pub fn read_events_since(_path: &str, _since_ms: i64) -> Result<Vec<String>, String> {
    Err(etl_open_error("solo disponible en Windows"))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn layout_coincide_con_el_sdk() {
        assert_eq!(std::mem::size_of::<Guid>(), 16);
        assert_eq!(std::mem::size_of::<EventDescriptor>(), 16);
        assert_eq!(std::mem::size_of::<EventHeader>(), 80);
        assert_eq!(std::mem::size_of::<EventHeaderExtendedDataItem>(), 16);
        assert_eq!(std::mem::size_of::<EventRecord>(), 112);
        assert_eq!(std::mem::size_of::<EventTraceLogfileW>(), 448);
        assert_eq!(std::mem::size_of::<EventPropertyInfo>(), 24);
        assert_eq!(std::mem::size_of::<TraceEventInfoHeader>(), 112);
        assert_eq!(std::mem::offset_of!(EventRecord, user_data), 96);
        assert_eq!(
            std::mem::offset_of!(EventTraceLogfileW, event_record_callback),
            424
        );
        assert_eq!(std::mem::offset_of!(EventTraceLogfileW, context), 440);
    }

    #[test]
    fn filetime_a_millis_convierte_la_epoca() {
        // 1601-01-01 a 1970-01-01 son 11644473600 segundos.
        assert_eq!(filetime_a_millis(116_444_736_000_000_000), 0);
        assert_eq!(filetime_a_millis(116_444_736_000_000_000 + 10_000), 1);
    }

    #[test]
    fn ruta_inexistente_devuelve_error() {
        let ruta = r"C:\LogScope\no-existe\ningun-fichero.etl";
        let error = read_events(ruta).unwrap_err();
        let objeto: serde_json::Value =
            serde_json::from_str(&error).expect("el error debe ser el JSON estructurado");
        assert_eq!(objeto["code"], "etl_open_failed");
        let mensaje = objeto["params"]["message"]
            .as_str()
            .expect("el error debe traer el detalle en params.message");
        assert!(!mensaje.is_empty(), "el error debe explicar el fallo");

        let mismo = read_events_since(ruta, 0).unwrap_err();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&mismo).unwrap()["code"],
            "etl_open_failed"
        );
    }

    #[test]
    fn etl_corrupto_devuelve_error_estructurado() {
        let dir = std::env::temp_dir().join(format!(
            "logscope-etl-corrupto-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fichero = dir.join("corrupto.etl");
        std::fs::write(&fichero, b"esto no es una traza ETW\0\x01\x02\x03").unwrap();

        let error = read_events(&fichero.to_string_lossy())
            .expect_err("un .etl corrupto debe devolver error");
        let objeto: serde_json::Value =
            serde_json::from_str(&error).expect("el error debe ser el JSON estructurado");
        assert_eq!(objeto["code"], "etl_open_failed");
        let mensaje = objeto["params"]["message"]
            .as_str()
            .expect("el error debe traer el detalle en params.message");
        assert!(!mensaje.is_empty(), "el error debe explicar el fallo");

        let _ = std::fs::remove_file(fichero);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn filtro_por_instante_es_estricto() {
        let epoca: i64 = 116_444_736_000_000_000;
        let filetime_1000ms = epoca + 1000 * 10_000;
        assert!(evento_posterior(filetime_1000ms, None));
        assert!(!evento_posterior(filetime_1000ms, Some(1000)), "igual no pasa");
        assert!(evento_posterior(filetime_1000ms, Some(999)));
        assert!(!evento_posterior(filetime_1000ms, Some(1001)));
        assert!(evento_posterior(filetime_1000ms, Some(i64::MIN)));
    }

    /// Prueba real del filtro por marca de tiempo contra `NetCore.etl` (vivo y
    /// circular): tras leer una vez, releer con el máximo `time` visto solo
    /// puede devolver eventos estrictamente posteriores (puede devolver
    /// cualquiera, incluida una lista vacía, si la traza creció entre medias).
    /// No escribe nada en el sistema.
    #[test]
    #[ignore]
    fn tail_etl_lee_eventos_nuevos() {
        let ruta = r"C:\Windows\System32\LogFiles\WMI\NetCore.etl";
        let eventos = read_events(ruta)
            .unwrap_or_else(|error| panic!("no se pudo leer {ruta}: {error}"));
        assert!(!eventos.is_empty(), "NetCore.etl no debería estar vacío");

        let max_time = eventos
            .iter()
            .filter_map(|linea| serde_json::from_str::<serde_json::Value>(linea).ok())
            .filter_map(|valor| valor.get("time").and_then(serde_json::Value::as_i64))
            .max()
            .expect("algún evento debe traer time");
        println!(
            "eventos en la primera lectura: {}; máximo time: {max_time}",
            eventos.len()
        );

        let nuevos = read_events_since(ruta, max_time)
            .unwrap_or_else(|error| panic!("no se pudo releer {ruta}: {error}"));
        println!("eventos posteriores a {max_time}: {}", nuevos.len());
        for linea in &nuevos {
            let valor: serde_json::Value = serde_json::from_str(linea)
                .expect("cada evento devuelto debe ser JSON válido");
            let time = valor
                .get("time")
                .and_then(serde_json::Value::as_i64)
                .expect("cada evento devuelto debe traer time");
            assert!(
                time > max_time,
                "evento devuelto con time {time} <= máximo previo {max_time}: {linea}"
            );
        }
    }

    #[test]
    #[ignore]
    fn spike_lee_netcore_etl() {
        let ruta = r"C:\Windows\System32\LogFiles\WMI\NetCore.etl";
        let eventos = read_events(ruta)
            .unwrap_or_else(|error| panic!("no se pudo leer {ruta}: {error}"));
        println!("eventos leídos de NetCore.etl: {}", eventos.len());
        assert!(!eventos.is_empty(), "NetCore.etl no debería estar vacío");

        for (indice, evento) in eventos.iter().take(3).enumerate() {
            println!("--- evento {indice} ---");
            println!("{evento}");
        }
        if let Some(tlg) = eventos.iter().find(|linea| linea.contains("\"provider\":\"NCSI\"")) {
            println!("--- evento TraceLogging NCSI ---");
            println!("{tlg}");
        }
        if let Some(xml) = eventos
            .iter()
            .find(|linea| linea.contains("\"provider\":\"Microsoft-Windows-SruMon\""))
        {
            println!("--- evento XML SruMon ---");
            println!("{xml}");
        }

        let primero: serde_json::Value = serde_json::from_str(&eventos[0])
            .expect("cada línea debe ser un objeto JSON válido");
        for clave in [
            "time", "level", "provider", "eventid", "task", "opcode", "keyword", "process",
            "thread", "message",
        ] {
            assert!(primero.get(clave).is_some(), "falta la clave {clave}");
        }
    }

    #[test]
    #[ignore]
    fn imprime_diagnostico_de_netcore_etl() {
        let ruta = r"C:\Windows\System32\LogFiles\WMI\NetCore.etl";
        match read_events_detallado(ruta) {
            Ok((eventos, diagnostico)) => {
                println!("{diagnostico:?}");
                println!("eventos: {}", eventos.len());
            }
            Err(error) => panic!("no se pudo leer {ruta}: {error}"),
        }
    }
}
