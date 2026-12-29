//! Parser de eventos ETW (`.etl`) a partir de la línea JSON que produce
//! `etl::read_events`.

use std::sync::Arc;

use serde_json::Value;

use crate::model::Level;
use crate::parser::{push_field, set_message, LogParser, ParsedLine};

fn nivel_de_etl(valor: Option<&str>) -> Level {
    match valor.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("critical") => Level::Fatal,
        Some("error") => Level::Error,
        Some("warning") => Level::Warn,
        Some("information") => Level::Info,
        Some("verbose") => Level::Trace,
        Some("logalways") => Level::Info,
        _ => Level::Unknown,
    }
}

fn texto_de(valor: &Value) -> Option<String> {
    match valor {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

pub struct EtlParser {
    fields: Vec<String>,
}

impl EtlParser {
    pub fn new() -> Arc<dyn LogParser> {
        Arc::new(EtlParser {
            fields: vec![
                "Provider".to_string(),
                "EventId".to_string(),
                "Task".to_string(),
                "Opcode".to_string(),
                "Keyword".to_string(),
                "Process".to_string(),
                "Thread".to_string(),
                "Message".to_string(),
            ],
        })
    }
}

impl LogParser for EtlParser {
    fn name(&self) -> &'static str {
        "etl"
    }

    fn field_names(&self) -> &[String] {
        &self.fields
    }

    fn parse(&self, line: &str) -> ParsedLine {
        let mut parsed = ParsedLine::default();
        let valor: Value = match serde_json::from_str(line) {
            Ok(Value::Object(mapa)) => Value::Object(mapa),
            _ => {
                set_message(&mut parsed, line.to_string());
                return parsed;
            }
        };

        parsed.ts_ms = valor.get("time").and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
        });
        parsed.level = nivel_de_etl(valor.get("level").and_then(Value::as_str));

        for (clave, nombre) in [
            ("provider", "Provider"),
            ("eventid", "EventId"),
            ("task", "Task"),
            ("opcode", "Opcode"),
            ("keyword", "Keyword"),
            ("process", "Process"),
            ("thread", "Thread"),
        ] {
            if let Some(texto) = valor.get(clave).and_then(texto_de) {
                push_field(&mut parsed, nombre, &texto);
            }
        }
        if let Some(mensaje) = valor.get("message").and_then(texto_de) {
            set_message(&mut parsed, mensaje);
        }

        parsed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVENTO_TRACE: &str = r#"{"eventid":0,"keyword":"0x0","level":"LogAlways","message":"EventVersion=0; Reserved=0; PartitionType=0; QpcOffsetFromRoot=0; PartitionId=; ParentId=","opcode":"PartitionInfoExtensionV2","process":4,"provider":"MSNT_SystemTrace","task":"EventTrace","thread":364,"time":1798535171918}"#;

    const EVENTO_ERROR: &str = r#"{"eventid":2002,"keyword":"SruMonDebugTrace","level":"Error","message":"_FunctionName=SruTier1StoreRolloverEntries(Tier2); _Status=El dispositivo no está listo.","opcode":"Info","process":5316,"provider":"Microsoft-Windows-SruMon","task":"SruMonDebugTrace","thread":17240,"time":1798545180002}"#;

    fn campo<'a>(parsed: &'a ParsedLine, name: &str) -> Option<&'a str> {
        parsed
            .fields
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn evento_con_nivel(level: &str) -> String {
        format!(
            r#"{{"eventid":1,"keyword":"0x0","level":"{level}","message":"hola","opcode":"Info","process":1,"provider":"P","task":"T","thread":2,"time":1000}}"#
        )
    }

    #[test]
    fn evento_trace_extrae_todos_los_campos() {
        let parser = EtlParser::new();
        let parsed = parser.parse(EVENTO_TRACE);

        assert_eq!(parsed.level, Level::Info);
        assert_eq!(parsed.ts_ms, Some(1_798_535_171_918));
        assert_eq!(campo(&parsed, "Provider"), Some("MSNT_SystemTrace"));
        assert_eq!(campo(&parsed, "EventId"), Some("0"));
        assert_eq!(campo(&parsed, "Task"), Some("EventTrace"));
        assert_eq!(campo(&parsed, "Opcode"), Some("PartitionInfoExtensionV2"));
        assert_eq!(campo(&parsed, "Keyword"), Some("0x0"));
        assert_eq!(campo(&parsed, "Process"), Some("4"));
        assert_eq!(campo(&parsed, "Thread"), Some("364"));
        assert_eq!(
            campo(&parsed, "Message"),
            Some(
                "EventVersion=0; Reserved=0; PartitionType=0; QpcOffsetFromRoot=0; PartitionId=; ParentId="
            )
        );
    }

    #[test]
    fn evento_error_extrae_todos_los_campos() {
        let parser = EtlParser::new();
        let parsed = parser.parse(EVENTO_ERROR);

        assert_eq!(parsed.level, Level::Error);
        assert_eq!(parsed.ts_ms, Some(1_798_545_180_002));
        assert_eq!(campo(&parsed, "Provider"), Some("Microsoft-Windows-SruMon"));
        assert_eq!(campo(&parsed, "EventId"), Some("2002"));
        assert_eq!(campo(&parsed, "Task"), Some("SruMonDebugTrace"));
        assert_eq!(campo(&parsed, "Opcode"), Some("Info"));
        assert_eq!(campo(&parsed, "Keyword"), Some("SruMonDebugTrace"));
        assert_eq!(campo(&parsed, "Process"), Some("5316"));
        assert_eq!(campo(&parsed, "Thread"), Some("17240"));
        assert_eq!(
            campo(&parsed, "Message"),
            Some("_FunctionName=SruTier1StoreRolloverEntries(Tier2); _Status=El dispositivo no está listo.")
        );
    }

    #[test]
    fn field_names_exactos_en_orden() {
        let parser = EtlParser::new();
        assert_eq!(parser.name(), "etl");
        assert_eq!(
            parser.field_names(),
            &[
                "Provider",
                "EventId",
                "Task",
                "Opcode",
                "Keyword",
                "Process",
                "Thread",
                "Message",
            ]
            .map(str::to_string)
        );
    }

    #[test]
    fn mapeo_de_nivel_por_nombre() {
        let parser = EtlParser::new();
        let casos = [
            ("Critical", Level::Fatal),
            ("Error", Level::Error),
            ("Warning", Level::Warn),
            ("Information", Level::Info),
            ("Verbose", Level::Trace),
            ("LogAlways", Level::Info),
            ("error", Level::Error),
            ("WARNING", Level::Warn),
            ("information", Level::Info),
            ("verbose", Level::Trace),
            ("logalways", Level::Info),
            ("critical", Level::Fatal),
            ("Desconocido", Level::Unknown),
            ("", Level::Unknown),
        ];
        for (nombre, esperado) in casos {
            let parsed = parser.parse(&evento_con_nivel(nombre));
            assert_eq!(parsed.level, esperado, "nivel {nombre}");
        }
        let sin_nivel = r#"{"eventid":1,"time":1000}"#;
        assert_eq!(parser.parse(sin_nivel).level, Level::Unknown);
    }

    #[test]
    fn linea_no_json_no_paniquea() {
        let parser = EtlParser::new();
        let linea = "esto no es JSON válido {";
        let parsed = parser.parse(linea);
        assert_eq!(parsed.level, Level::Unknown);
        assert_eq!(parsed.ts_ms, None);
        assert_eq!(campo(&parsed, "Message"), Some(linea));
    }
}
