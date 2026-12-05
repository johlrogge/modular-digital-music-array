use crate::DumpError;
use serde::Deserialize;
use serde_json::Value;

/// One object of a pw-dump.
#[derive(Debug, Deserialize)]
pub struct PwEntry {
    pub id: u32,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub info: Option<PwInfo>,
    /// Only objects of the Metadata type have these.
    pub metadata: Option<Vec<PwMetadata>>,
}

/// One key of a PipeWire Metadata object.
#[derive(Debug, Deserialize)]
pub struct PwMetadata {
    pub key: Option<String>,
    pub value: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub struct PwInfo {
    pub props: Option<Value>,
    pub params: Option<Value>,
}

/// Parse pw-dump JSON text into its objects.
pub fn parse_entries(json: &str) -> Result<Vec<PwEntry>, DumpError> {
    serde_json::from_str(json).map_err(|e| DumpError::Parse(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dump_is_a_list_of_objects_and_anything_else_is_a_parse_error() {
        assert!(parse_entries("[]").unwrap().is_empty());
        let error = parse_entries("not json").unwrap_err();
        assert!(matches!(error, DumpError::Parse(_)));
        assert!(error.to_string().starts_with("pw-dump parse error: "));
    }
}
