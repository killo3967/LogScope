//! Parser de eventos de Windows (`.evtx`) a partir de la línea XML que produce
//! `evtx::read_events`.

use std::sync::Arc;

use regex::Regex;

use crate::model::Level;
use crate::parser::{parse_timestamp, push_field, set_message, LogParser, ParsedLine};

/// Extrae el primer grupo de captura de una expresión si hay coincidencia.
fn capturar<'a>(re: &Regex, texto: &'a str) -> Option<&'a str> {
    re.captures(texto)
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str())
}

fn es_evento(trimmed: &str) -> bool {
    trimmed
        .strip_prefix("<Event")
        .map(|resto| resto.starts_with(' ') || resto.starts_with('>'))
        .unwrap_or(false)
}

fn nivel_de_evtx(valor: Option<&str>) -> Level {
    match valor.and_then(|v| v.trim().parse::<u32>().ok()) {
        Some(0) => Level::Info,
        Some(1) => Level::Fatal,
        Some(2) => Level::Error,
        Some(3) => Level::Warn,
        Some(4) => Level::Info,
        Some(5) => Level::Trace,
        _ => Level::Unknown,
    }
}

/// Devuelve el texto XML sin escapar. `&amp;` va al final para no convertir
/// dos veces secuencias como `&amp;lt;`.
fn desescapar_xml(texto: &str) -> String {
    texto
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#13;", "\r")
        .replace("&#10;", "\n")
        .replace("&amp;", "&")
}

pub struct EvtxParser {
    fields: Vec<String>,
    level: Regex,
    system_time: Regex,
    event_id: Regex,
    provider: Regex,
    channel: Regex,
    task: Regex,
    opcode: Regex,
    keywords: Regex,
    computer: Regex,
    user: Regex,
    process: Regex,
    thread: Regex,
    message: Regex,
    data: Regex,
}

impl EvtxParser {
    pub fn new() -> Arc<dyn LogParser> {
        let regex = |pattern: &str| Regex::new(pattern).expect("expresión evtx válida");
        Arc::new(EvtxParser {
            fields: vec![
                "Id".to_string(),
                "Provider".to_string(),
                "Channel".to_string(),
                "Task".to_string(),
                "Opcode".to_string(),
                "Keywords".to_string(),
                "Computer".to_string(),
                "User".to_string(),
                "Process".to_string(),
                "Thread".to_string(),
                "Message".to_string(),
            ],
            level: regex(r"<Level>\s*([^<]*?)\s*</Level>"),
            system_time: regex(
                r#"<TimeCreated\b[^>]*\bSystemTime=['"]([^'"]*)['"]"#,
            ),
            event_id: regex(r"<EventID(?:\s[^>]*)?>([^<]*)</EventID>"),
            provider: regex(r#"<Provider\b[^>]*\bName=['"]([^'"]*)['"]"#),
            channel: regex(r"<Channel>([^<]*)</Channel>"),
            task: regex(r"<Task>([^<]*)</Task>"),
            opcode: regex(r"<Opcode>([^<]*)</Opcode>"),
            keywords: regex(r"<Keywords>([^<]*)</Keywords>"),
            computer: regex(r"<Computer>([^<]*)</Computer>"),
            user: regex(r#"<Security\b[^>]*\bUserID=['"]([^'"]*)['"]"#),
            process: regex(r#"<Execution\b[^>]*\bProcessID=['"]([^'"]*)['"]"#),
            thread: regex(r#"<Execution\b[^>]*\bThreadID=['"]([^'"]*)['"]"#),
            message: regex(r"(?s)<Message>(.*?)</Message>"),
            data: regex(r"<Data(?: Name='([^']*)')?>([^<]*)</Data>"),
        })
    }
}

impl LogParser for EvtxParser {
    fn name(&self) -> &'static str {
        "evtx"
    }

    fn field_names(&self) -> &[String] {
        &self.fields
    }

    fn parse(&self, line: &str) -> ParsedLine {
        let mut parsed = ParsedLine::default();
        let trimmed = line.trim();

        if !es_evento(trimmed) {
            set_message(&mut parsed, trimmed.to_string());
            return parsed;
        }

        if let Some(valor) = capturar(&self.system_time, trimmed) {
            parsed.ts_ms = parse_timestamp(valor);
        }
        parsed.level = nivel_de_evtx(capturar(&self.level, trimmed));

        if let Some(valor) = capturar(&self.event_id, trimmed) {
            push_field(&mut parsed, "Id", valor);
        }
        if let Some(valor) = capturar(&self.provider, trimmed) {
            push_field(&mut parsed, "Provider", valor);
        }
        if let Some(valor) = capturar(&self.channel, trimmed) {
            push_field(&mut parsed, "Channel", valor);
        }
        if let Some(valor) = capturar(&self.task, trimmed) {
            push_field(&mut parsed, "Task", valor);
        }
        if let Some(valor) = capturar(&self.opcode, trimmed) {
            push_field(&mut parsed, "Opcode", valor);
        }
        if let Some(valor) = capturar(&self.keywords, trimmed) {
            push_field(&mut parsed, "Keywords", valor);
        }
        if let Some(valor) = capturar(&self.computer, trimmed) {
            push_field(&mut parsed, "Computer", valor);
        }
        if let Some(valor) = capturar(&self.user, trimmed) {
            push_field(&mut parsed, "User", valor);
        }
        if let Some(valor) = capturar(&self.process, trimmed) {
            push_field(&mut parsed, "Process", valor);
        }
        if let Some(valor) = capturar(&self.thread, trimmed) {
            push_field(&mut parsed, "Thread", valor);
        }
        let mensaje = capturar(&self.message, trimmed).map(desescapar_xml);
        let tiene_mensaje = mensaje
            .as_deref()
            .map(|m| !m.trim().is_empty())
            .unwrap_or(false);
        if tiene_mensaje {
            set_message(&mut parsed, mensaje.unwrap_or_default());
        } else {
            // Sin plantilla de mensaje (`EvtFormatMessage` vacío), el
            // contenido útil está en `<EventData><Data ...>`.
            let mut partes = Vec::new();
            for caps in self.data.captures_iter(trimmed) {
                let valor = caps
                    .get(2)
                    .map(|m| desescapar_xml(m.as_str()))
                    .unwrap_or_default();
                let nombre = caps
                    .get(1)
                    .map(|m| m.as_str())
                    .filter(|n| !n.is_empty());
                match nombre {
                    Some(nombre) => {
                        partes.push(format!("{}={}", desescapar_xml(nombre), valor));
                    }
                    None => partes.push(valor),
                }
            }
            if !partes.is_empty() {
                set_message(&mut parsed, partes.join("; "));
            } else if let Some(mensaje) = mensaje {
                set_message(&mut parsed, mensaje);
            }
        }

        parsed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVENTO_10010: &str = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Microsoft-Windows-DistributedCOM' Guid='{1B562E86-B7AA-4131-BADC-B6F3A001407E}' EventSourceName='DCOM'/><EventID Qualifiers='0'>10010</EventID><Version>0</Version><Level>2</Level><Task>0</Task><Opcode>0</Opcode><Keywords>0x8080000000000000</Keywords><TimeCreated SystemTime='2026-10-30T23:09:23.3247152Z'/><EventRecordID>2587944</EventRecordID><Correlation ActivityID='{b03fde51-682b-000a-ca3d-a8b02b68dd01}'/><Execution ProcessID='2004' ThreadID='22884'/><Channel>System</Channel><Computer>pc-tplatero</Computer><Security UserID='S-1-5-21-4047100655-3805173450-2051489057-1001'/></System><EventData><Data Name='param1'>{021E4F06-9DCC-49AD-88CF-ECC2DA314C8A}</Data></EventData><Message>El servidor {021E4F06-9DCC-49AD-88CF-ECC2DA314C8A} no se registró con DCOM dentro del tiempo de espera requerido.</Message></Event>";

    const EVENTO_1: &str = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Microsoft-Windows-IsolatedUserMode' Guid='{73a33ab2-1966-4999-8add-868c41415269}'/><EventID>1</EventID><Version>0</Version><Level>4</Level><Task>0</Task><Opcode>0</Opcode><Keywords>0x8000400000000000</Keywords><TimeCreated SystemTime='2026-12-29T12:13:39.7800161Z'/><EventRecordID>2625801</EventRecordID><Correlation/><Execution ProcessID='17732' ThreadID='41924'/><Channel>System</Channel><Computer>pc-tplatero</Computer><Security UserID='S-1-5-19'/></System><EventData><Data Name='TrustletIdentity'>6</Data></EventData><Message>Secure Trustlet ... started with status STATUS_SUCCESS.</Message></Event>";

    fn campo<'a>(parsed: &'a ParsedLine, name: &str) -> Option<&'a str> {
        parsed
            .fields
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn evento_minimo(nivel: &str) -> String {
        format!(
            "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><EventID>7</EventID><Level>{nivel}</Level><TimeCreated SystemTime='2026-01-02T03:04:05.000Z'/></System><Message>hola</Message></Event>"
        )
    }

    #[test]
    fn evento_10010_extrae_todos_los_campos() {
        let parser = EvtxParser::new();
        let parsed = parser.parse(EVENTO_10010);

        assert_eq!(parsed.level, Level::Error);
        assert_eq!(parsed.ts_ms, Some(1_793_401_763_324));
        assert_eq!(campo(&parsed, "Id"), Some("10010"));
        assert!(campo(&parsed, "Provider").unwrap_or("").contains("DistributedCOM"));
        assert_eq!(campo(&parsed, "Channel"), Some("System"));
        assert_eq!(campo(&parsed, "Task"), Some("0"));
        assert_eq!(campo(&parsed, "Opcode"), Some("0"));
        assert_eq!(campo(&parsed, "Keywords"), Some("0x8080000000000000"));
        assert_eq!(campo(&parsed, "Computer"), Some("pc-tplatero"));
        assert_eq!(
            campo(&parsed, "User"),
            Some("S-1-5-21-4047100655-3805173450-2051489057-1001")
        );
        assert_eq!(campo(&parsed, "Process"), Some("2004"));
        assert_eq!(campo(&parsed, "Thread"), Some("22884"));
        let mensaje = campo(&parsed, "Message").unwrap_or("");
        assert!(mensaje.contains("no se registró"), "mensaje: {mensaje}");
        assert!(!mensaje.contains("&lt;"), "mensaje sin escapar: {mensaje}");
    }

    #[test]
    fn evento_1_es_info_con_proveedor_y_keywords() {
        let parser = EvtxParser::new();
        let parsed = parser.parse(EVENTO_1);

        assert_eq!(parsed.level, Level::Info);
        assert_eq!(parsed.ts_ms, Some(1_798_546_419_780));
        assert_eq!(campo(&parsed, "Id"), Some("1"));
        assert!(campo(&parsed, "Provider")
            .unwrap_or("")
            .contains("IsolatedUserMode"));
        assert_eq!(campo(&parsed, "Channel"), Some("System"));
        assert_eq!(campo(&parsed, "Keywords"), Some("0x8000400000000000"));
        assert_eq!(campo(&parsed, "User"), Some("S-1-5-19"));
        assert_eq!(campo(&parsed, "Process"), Some("17732"));
        assert_eq!(campo(&parsed, "Thread"), Some("41924"));
        assert_eq!(
            campo(&parsed, "Message"),
            Some("Secure Trustlet ... started with status STATUS_SUCCESS.")
        );
    }

    #[test]
    fn field_names_exactos_en_orden() {
        let parser = EvtxParser::new();
        assert_eq!(parser.name(), "evtx");
        assert_eq!(
            parser.field_names(),
            &[
                "Id",
                "Provider",
                "Channel",
                "Task",
                "Opcode",
                "Keywords",
                "Computer",
                "User",
                "Process",
                "Thread",
                "Message",
            ]
            .map(str::to_string)
        );
    }

    #[test]
    fn mapeo_de_nivel_numerico() {
        let parser = EvtxParser::new();
        let casos = [
            ("0", Level::Info),
            ("1", Level::Fatal),
            ("2", Level::Error),
            ("3", Level::Warn),
            ("4", Level::Info),
            ("5", Level::Trace),
            ("99", Level::Unknown),
        ];
        for (numero, esperado) in casos {
            let parsed = parser.parse(&evento_minimo(numero));
            assert_eq!(parsed.level, esperado, "nivel {numero}");
        }
        let sin_nivel = "<Event><System><TimeCreated SystemTime='2026-01-02T03:04:05.000Z'/></System></Event>";
        assert_eq!(parser.parse(sin_nivel).level, Level::Unknown);
    }

    #[test]
    fn mensaje_desescapa_entidades_xml() {
        let parser = EvtxParser::new();
        let line = "<Event><System><EventID>9</EventID><Level>4</Level></System><Message>a &lt;b&gt; &amp; &quot;c&quot; &apos;d&apos;</Message></Event>";
        let parsed = parser.parse(line);
        assert_eq!(
            campo(&parsed, "Message"),
            Some("a <b> & \"c\" 'd'")
        );
    }

    #[test]
    fn mensaje_desescapa_cr_y_lf() {
        let parser = EvtxParser::new();
        let line = "<Event><System><EventID>9</EventID><Level>4</Level></System><Message>primera&#13;&#10;segunda</Message></Event>";
        let parsed = parser.parse(line);
        assert_eq!(
            campo(&parsed, "Message"),
            Some("primera\r\nsegunda")
        );
    }

    #[test]
    fn mensaje_vacio_se_rellena_desde_eventdata() {
        let line = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Microsoft-Windows-PowerShell'/><EventID>4104</EventID><Level>3</Level><TimeCreated SystemTime='2026-12-29T12:13:39.7800161Z'/><Channel>Microsoft-Windows-PowerShell/Operational</Channel></System><EventData><Data Name='MessageNumber'>3</Data><Data Name='MessageTotal'>3</Data><Data Name='ScriptBlockText'>if &lt;x&gt; {&#10;Write-Output &quot;hola&quot; }</Data><Data Name='ScriptBlockId'>abc-123</Data><Data>sin_nombre &amp; algo</Data></EventData><Message></Message></Event>";
        let parsed = EvtxParser::new().parse(line);
        assert_eq!(parsed.level, Level::Warn);
        assert_eq!(
            campo(&parsed, "Message"),
            Some("MessageNumber=3; MessageTotal=3; ScriptBlockText=if <x> {\nWrite-Output \"hola\" }; ScriptBlockId=abc-123; sin_nombre & algo")
        );
    }

    #[test]
    fn mensaje_formateado_no_se_pisa_con_eventdata() {
        let line = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><EventID>4104</EventID><Level>4</Level><TimeCreated SystemTime='2026-12-29T12:13:39.7800161Z'/></System><EventData><Data Name='param1'>otro valor</Data></EventData><Message>Mensaje real</Message></Event>";
        let parsed = EvtxParser::new().parse(line);
        assert_eq!(campo(&parsed, "Message"), Some("Mensaje real"));
    }

    #[test]
    #[ignore]
    #[cfg(windows)]
    fn abre_powershellcore_operational() {
        let ruta = r"C:\Windows\System32\winevt\Logs\PowerShellCore%4Operational.evtx";
        let eventos = match crate::evtx::read_events(ruta) {
            Ok(eventos) => eventos,
            Err(error) => panic!("no se pudo leer {ruta}: {error}"),
        };
        assert!(!eventos.is_empty(), "PowerShellCore/Operational no debería estar vacío");
        let parser = EvtxParser::new();
        for (i, evento) in eventos.iter().take(3).enumerate() {
            let parsed = parser.parse(evento);
            let mensaje = campo(&parsed, "Message").unwrap_or("");
            let primeros: String = mensaje.chars().take(80).collect();
            println!("evento {i}: level={:?} message={}", parsed.level, primeros);
            assert_eq!(parsed.level, Level::Warn, "evento {i}");
            assert!(!mensaje.is_empty(), "evento {i} sin Message");
        }
    }

    #[test]
    fn linea_que_no_es_event_no_paniquea() {
        let parser = EvtxParser::new();
        let parsed = parser.parse("esto no es un evento de Windows");
        assert_eq!(parsed.level, Level::Unknown);
        assert_eq!(parsed.ts_ms, None);
        assert_eq!(campo(&parsed, "Message"), Some("esto no es un evento de Windows"));
    }
}
