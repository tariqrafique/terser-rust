use codegen::Mapping;
use serde_json::{Map, Value};

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

#[derive(Clone, Debug, Default)]
pub(crate) struct SourceMapOptions {
    pub file: Option<String>,
    pub root: Option<String>,
    pub include_sources: bool,
    pub url: Option<String>,
    pub as_object: bool,
    pub content: Option<Value>,
}

impl SourceMapOptions {
    pub fn from_value(value: &Value) -> Self {
        let Some(options) = value.as_object() else {
            return Self::default();
        };
        Self {
            file: options
                .get("filename")
                .and_then(Value::as_str)
                .map(str::to_owned),
            root: options
                .get("root")
                .and_then(Value::as_str)
                .map(str::to_owned),
            include_sources: options.get("includeSources").is_some_and(truthy),
            url: options
                .get("url")
                .and_then(Value::as_str)
                .filter(|url| !url.is_empty())
                .map(str::to_owned),
            as_object: options.get("asObject").is_some_and(truthy),
            content: options
                .get("content")
                .filter(|value| !value.is_null())
                .cloned(),
        }
    }

    pub fn input_map(&self, source: &str) -> Result<Option<Value>, String> {
        let Some(content) = &self.content else {
            return Ok(None);
        };
        if !truthy(content) {
            return Ok(None);
        }
        match content {
            Value::Object(_) => Ok(Some(content.clone())),
            Value::String(value) if value == "inline" => inline_input_map(source),
            Value::String(value) => serde_json::from_str(value)
                .map(Some)
                .map_err(|error| format!("invalid sourceMap.content JSON: {error}")),
            _ => Err(
                "sourceMap.content must be a source map object, JSON string, or \"inline\"".into(),
            ),
        }
    }
}

pub(crate) fn enabled(value: Option<&Value>) -> bool {
    value.is_some_and(truthy)
}

pub(crate) fn encode(
    mappings: &[Mapping],
    options: &SourceMapOptions,
    source: &str,
) -> Result<(Value, Value, String), String> {
    let input_map = options.input_map(source)?;
    let (mappings, input_contents) = if let Some(input_map) = input_map.as_ref() {
        compose(mappings, input_map)?
    } else {
        (mappings.to_vec(), Vec::new())
    };
    let mut sources = Vec::<String>::new();
    let mut names = Vec::<String>::new();
    let mut segments = Vec::<Vec<Vec<i64>>>::new();
    let mut sorted = mappings;
    sorted.sort_by_key(|mapping| (mapping.generated_line, mapping.generated_column));

    for mapping in &sorted {
        let line = mapping.generated_line as usize;
        if segments.len() <= line {
            segments.resize_with(line + 1, Vec::new);
        }
        let mut segment = vec![mapping.generated_column as i64];
        let (Some(source), Some(original_line), Some(original_column)) = (
            mapping.source.as_deref(),
            mapping.original_line,
            mapping.original_column,
        ) else {
            segments[line].push(segment);
            continue;
        };
        let source_index = intern(&mut sources, source);
        segment.push(source_index as i64);
        segment.push(original_line as i64);
        segment.push(original_column as i64);
        if let Some(name) = mapping.name.as_deref() {
            segment.push(intern(&mut names, name) as i64);
        }
        segments[line].push(segment);
    }

    let decoded_lines: Vec<Value> = segments
        .iter()
        .map(|line| {
            Value::Array(
                line.iter()
                    .map(|segment| Value::Array(segment.iter().map(|n| Value::from(*n)).collect()))
                    .collect(),
            )
        })
        .collect();
    let mapping_string = encode_mappings(&segments);

    let mut entries = vec![
        ("version", Value::from(3)),
        (
            "file",
            options
                .file
                .clone()
                .map(Value::String)
                .unwrap_or(Value::Null),
        ),
        ("names", json_strings(&names)),
    ];
    if let Some(root) = &options.root {
        entries.push(("sourceRoot", Value::String(root.clone())));
    }
    entries.push(("sources", json_strings(&sources)));
    if options.include_sources && !sources.is_empty() {
        let contents = sources
            .iter()
            .map(|source_name| {
                input_contents
                    .iter()
                    .find(|(name, _)| name == source_name)
                    .and_then(|(_, content)| content.clone())
                    .or_else(|| {
                        if input_map.is_none() && source_name == "0" {
                            Some(source.to_owned())
                        } else {
                            None
                        }
                    })
                    .map(Value::String)
                    .unwrap_or(Value::Null)
            })
            .collect();
        entries.push(("sourcesContent", Value::Array(contents)));
    }
    entries.push(("mappings", Value::String(mapping_string.clone())));
    let encoded_obj = ordered_object(&entries);
    let decoded_entries = entries
        .iter()
        .map(|(key, value)| {
            if *key == "mappings" {
                (*key, Value::Array(decoded_lines.clone()))
            } else {
                (*key, value.clone())
            }
        })
        .collect::<Vec<_>>();
    let decoded_obj = ordered_object(&decoded_entries);
    let json = ordered_json(&entries)?;
    Ok((Value::Object(encoded_obj), Value::Object(decoded_obj), json))
}

#[derive(Clone, Debug)]
struct InputSegment {
    generated_column: u32,
    source: Option<usize>,
    original_line: Option<u32>,
    original_column: Option<u32>,
    name: Option<usize>,
}

fn compose(
    mappings: &[Mapping],
    input: &Value,
) -> Result<(Vec<Mapping>, Vec<(String, Option<String>)>), String> {
    let object = input
        .as_object()
        .ok_or_else(|| "sourceMap.content must be a version 3 source map".to_owned())?;
    if object.get("version").and_then(Value::as_u64) != Some(3) {
        return Err("sourceMap.content must be a version 3 source map".into());
    }
    if object.contains_key("sections") {
        return Err("sectioned source maps are not supported for sourceMap.content".into());
    }
    let sources = object
        .get("sources")
        .and_then(Value::as_array)
        .ok_or_else(|| "sourceMap.content is missing its sources array".to_owned())?;
    let source_names: Vec<&str> = sources
        .iter()
        .map(|value| value.as_str().unwrap_or(""))
        .collect();
    let names = object
        .get("names")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let name_values: Vec<&str> = names
        .iter()
        .map(|value| value.as_str().unwrap_or(""))
        .collect();
    let mapping_text = object
        .get("mappings")
        .and_then(Value::as_str)
        .ok_or_else(|| "sourceMap.content is missing its mappings string".to_owned())?;
    let decoded = decode_mappings(mapping_text)?;
    let root = object
        .get("sourceRoot")
        .and_then(Value::as_str)
        .unwrap_or("");
    let source_contents = object.get("sourcesContent").and_then(Value::as_array);
    let mut resolved_sources = Vec::with_capacity(source_names.len());
    let mut contents = Vec::with_capacity(source_names.len());
    for (index, source) in source_names.iter().enumerate() {
        let resolved = if root.is_empty() || source.starts_with('/') || source.contains("://") {
            (*source).to_owned()
        } else {
            format!(
                "{}/{}",
                root.trim_end_matches('/'),
                source.trim_start_matches('/')
            )
        };
        resolved_sources.push(resolved.clone());
        contents.push((
            resolved,
            source_contents
                .and_then(|values| values.get(index))
                .and_then(Value::as_str)
                .map(str::to_owned),
        ));
    }
    let mut composed = Vec::with_capacity(mappings.len());
    for mapping in mappings {
        let Some(line) = decoded.get(mapping.original_line.unwrap_or(0) as usize) else {
            composed.push(unmapped(mapping));
            continue;
        };
        let Some(segment) = line
            .iter()
            .rev()
            .find(|segment| segment.generated_column <= mapping.original_column.unwrap_or(0))
        else {
            composed.push(unmapped(mapping));
            continue;
        };
        let (Some(source_index), Some(original_line), Some(original_column)) = (
            segment.source,
            segment.original_line,
            segment.original_column,
        ) else {
            composed.push(unmapped(mapping));
            continue;
        };
        let Some(source) = resolved_sources.get(source_index) else {
            composed.push(unmapped(mapping));
            continue;
        };
        let upstream_name = segment
            .name
            .and_then(|index| name_values.get(index))
            .copied();
        composed.push(Mapping {
            generated_line: mapping.generated_line,
            generated_column: mapping.generated_column,
            source: Some(source.clone()),
            original_line: Some(original_line),
            original_column: Some(original_column),
            name: upstream_name
                .filter(|name| !name.is_empty())
                .or(mapping.name.as_deref())
                .map(str::to_owned),
        });
    }
    Ok((composed, contents))
}

fn unmapped(mapping: &Mapping) -> Mapping {
    Mapping {
        generated_line: mapping.generated_line,
        generated_column: mapping.generated_column,
        source: None,
        original_line: None,
        original_column: None,
        name: None,
    }
}

fn decode_mappings(input: &str) -> Result<Vec<Vec<InputSegment>>, String> {
    let mut lines = Vec::new();
    let (
        mut previous_source,
        mut previous_original_line,
        mut previous_original_column,
        mut previous_name,
    ) = (0i64, 0i64, 0i64, 0i64);
    for encoded_line in input.split(';') {
        let mut line = Vec::new();
        let mut previous_generated_column = 0i64;
        if !encoded_line.is_empty() {
            for encoded_segment in encoded_line.split(',') {
                let bytes = encoded_segment.as_bytes();
                let mut index = 0;
                let generated_column = read_vlq(bytes, &mut index)?;
                previous_generated_column += generated_column;
                if previous_generated_column < 0 || previous_generated_column > u32::MAX as i64 {
                    return Err("sourceMap.content has an invalid generated column".into());
                }
                if index == bytes.len() {
                    line.push(InputSegment {
                        generated_column: previous_generated_column as u32,
                        source: None,
                        original_line: None,
                        original_column: None,
                        name: None,
                    });
                    continue;
                }
                previous_source += read_vlq(bytes, &mut index)?;
                previous_original_line += read_vlq(bytes, &mut index)?;
                previous_original_column += read_vlq(bytes, &mut index)?;
                if previous_source < 0 || previous_original_line < 0 || previous_original_column < 0
                {
                    return Err("sourceMap.content has invalid original coordinates".into());
                }
                let name = if index < bytes.len() {
                    previous_name += read_vlq(bytes, &mut index)?;
                    if previous_name < 0 {
                        return Err("sourceMap.content has an invalid name index".into());
                    }
                    Some(previous_name as usize)
                } else {
                    None
                };
                if index != bytes.len() {
                    return Err("sourceMap.content has an invalid mapping segment".into());
                }
                line.push(InputSegment {
                    generated_column: previous_generated_column as u32,
                    source: Some(previous_source as usize),
                    original_line: Some(previous_original_line as u32),
                    original_column: Some(previous_original_column as u32),
                    name,
                });
            }
        }
        lines.push(line);
    }
    Ok(lines)
}

fn read_vlq(bytes: &[u8], index: &mut usize) -> Result<i64, String> {
    let mut value = 0u64;
    let mut shift = 0;
    loop {
        let byte = *bytes
            .get(*index)
            .ok_or_else(|| "sourceMap.content has a truncated VLQ".to_owned())?;
        *index += 1;
        let digit = base64_value(byte)
            .ok_or_else(|| "sourceMap.content has an invalid Base64 VLQ".to_owned())?;
        value |= ((digit & 31) as u64)
            .checked_shl(shift)
            .ok_or_else(|| "sourceMap.content VLQ is too large".to_owned())?;
        if digit & 32 == 0 {
            break;
        }
        shift += 5;
        if shift > 60 {
            return Err("sourceMap.content VLQ is too large".into());
        }
    }
    let negative = value & 1 != 0;
    let magnitude = (value >> 1) as i64;
    Ok(if negative { -magnitude } else { magnitude })
}

fn base64_value(byte: u8) -> Option<u8> {
    BASE64
        .iter()
        .position(|&value| value == byte)
        .map(|value| value as u8)
}

fn inline_input_map(source: &str) -> Result<Option<Value>, String> {
    let Some(start) = source.rfind("sourceMappingURL=data:application/json") else {
        return Ok(None);
    };
    let source_url = &source[start + "sourceMappingURL=".len()..];
    let end = source_url
        .find(|ch: char| ch.is_whitespace() || ch == '*' || ch == '"' || ch == '\'')
        .unwrap_or(source_url.len());
    let url = &source_url[..end];
    let Some((metadata, data)) = url.split_once(',') else {
        return Err("invalid inline source map data URL".into());
    };
    let bytes = if metadata.ends_with(";base64") {
        base64_decode(data)?
    } else {
        percent_decode(data)?
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|error| format!("invalid inline source map JSON: {error}"))
}

fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let mut output = Vec::with_capacity(input.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0u8;
    for byte in input.bytes().filter(|byte| !byte.is_ascii_whitespace()) {
        if byte == b'=' {
            break;
        }
        let value =
            base64_value(byte).ok_or_else(|| "invalid Base64 inline source map".to_owned())?;
        buffer = (buffer << 6) | value as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    if bits == 6 {
        return Err("invalid Base64 inline source map".into());
    }
    Ok(output)
}

fn percent_decode(input: &str) -> Result<Vec<u8>, String> {
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let pair = bytes
                .get(index + 1..index + 3)
                .ok_or_else(|| "invalid percent-encoded inline source map".to_owned())?;
            let hex = std::str::from_utf8(pair)
                .map_err(|_| "invalid percent-encoded inline source map".to_owned())?;
            output.push(
                u8::from_str_radix(hex, 16)
                    .map_err(|_| "invalid percent-encoded inline source map".to_owned())?,
            );
            index += 3;
        } else {
            output.push(bytes[index]);
            index += 1;
        }
    }
    Ok(output)
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value
            .as_f64()
            .is_some_and(|number| number != 0.0 && !number.is_nan()),
        Value::String(value) => !value.is_empty(),
        _ => true,
    }
}

fn intern(values: &mut Vec<String>, value: &str) -> usize {
    if let Some(index) = values.iter().position(|existing| existing == value) {
        index
    } else {
        values.push(value.to_owned());
        values.len() - 1
    }
}

fn json_strings(values: &[String]) -> Value {
    Value::Array(values.iter().cloned().map(Value::String).collect())
}

fn ordered_object(entries: &[(&str, Value)]) -> Map<String, Value> {
    entries
        .iter()
        .filter(|(_, value)| !value.is_null())
        .map(|(key, value)| ((*key).to_owned(), value.clone()))
        .collect()
}

fn ordered_json(entries: &[(&str, Value)]) -> Result<String, String> {
    let mut fields = Vec::new();
    for (key, value) in entries.iter().filter(|(_, value)| !value.is_null()) {
        let key = serde_json::to_string(key).map_err(|error| error.to_string())?;
        let value = serde_json::to_string(value).map_err(|error| error.to_string())?;
        fields.push(format!("{key}:{value}"));
    }
    Ok(format!("{{{}}}", fields.join(",")))
}

fn encode_mappings(lines: &[Vec<Vec<i64>>]) -> String {
    let mut out = String::new();
    let (
        mut previous_source,
        mut previous_original_line,
        mut previous_original_column,
        mut previous_name,
    ) = (0i64, 0i64, 0i64, 0i64);
    for (line_index, line) in lines.iter().enumerate() {
        if line_index > 0 {
            out.push(';');
        }
        let mut previous_generated_column = 0i64;
        for (segment_index, segment) in line.iter().enumerate() {
            if segment_index > 0 {
                out.push(',');
            }
            append_vlq(&mut out, segment[0] - previous_generated_column);
            previous_generated_column = segment[0];
            if segment.len() == 1 {
                continue;
            }
            append_vlq(&mut out, segment[1] - previous_source);
            previous_source = segment[1];
            append_vlq(&mut out, segment[2] - previous_original_line);
            previous_original_line = segment[2];
            append_vlq(&mut out, segment[3] - previous_original_column);
            previous_original_column = segment[3];
            if let Some(&name) = segment.get(4) {
                append_vlq(&mut out, name - previous_name);
                previous_name = name;
            }
        }
    }
    out
}

fn append_vlq(out: &mut String, value: i64) {
    let mut encoded = if value < 0 {
        ((-value) as u64) << 1 | 1
    } else {
        (value as u64) << 1
    };
    loop {
        let mut digit = (encoded & 31) as usize;
        encoded >>= 5;
        if encoded != 0 {
            digit |= 32;
        }
        out.push(BASE64[digit] as char);
        if encoded == 0 {
            break;
        }
    }
}

pub(crate) fn inline_url(json: &str) -> String {
    format!(
        "data:application/json;charset=utf-8;base64,{}",
        base64_encode(json.as_bytes())
    )
}

fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let a = chunk[0] as usize;
        let b = chunk.get(1).copied().unwrap_or(0) as usize;
        let c = chunk.get(2).copied().unwrap_or(0) as usize;
        out.push(BASE64[a >> 2] as char);
        out.push(BASE64[((a & 3) << 4) | (b >> 4)] as char);
        out.push(if chunk.len() > 1 {
            BASE64[((b & 15) << 2) | (c >> 6)] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            BASE64[c & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_vlq_names_and_utf16_positions() {
        let mapping = Mapping {
            generated_line: 0,
            generated_column: 0,
            source: Some("0".into()),
            original_line: Some(0),
            original_column: Some(0),
            name: Some("x".into()),
        };
        let opts = SourceMapOptions::default();
        let (map, decoded, json) = encode(&[mapping], &opts, "x()").unwrap();
        assert_eq!(map["sources"], serde_json::json!(["0"]));
        assert_eq!(map["names"], serde_json::json!(["x"]));
        assert_eq!(map["mappings"], "AAAAA");
        assert_eq!(decoded["mappings"], serde_json::json!([[[0, 0, 0, 0, 0]]]));
        assert_eq!(
            json,
            r#"{"version":3,"names":["x"],"sources":["0"],"mappings":"AAAAA"}"#
        );
    }

    #[test]
    fn includes_file_root_and_sources_only_when_requested() {
        let opts = SourceMapOptions {
            file: Some("out.js".into()),
            root: Some("/src".into()),
            include_sources: true,
            ..Default::default()
        };
        let mapping = Mapping {
            generated_line: 0,
            generated_column: 0,
            source: Some("0".into()),
            original_line: Some(1),
            original_column: Some(2),
            name: None,
        };
        let (map, _, _) = encode(&[mapping], &opts, "source").unwrap();
        assert_eq!(map["file"], "out.js");
        assert_eq!(map["sourceRoot"], "/src");
        assert_eq!(map["sourcesContent"], serde_json::json!(["source"]));
    }

    #[test]
    fn reads_inline_data_url_maps() {
        let json = r#"{"version":3,"sources":["source.js"],"names":[],"mappings":""}"#;
        let input = format!("//# sourceMappingURL={}", inline_url(json));
        let options = SourceMapOptions {
            content: Some(Value::String("inline".into())),
            ..Default::default()
        };
        assert_eq!(
            options.input_map(&input).unwrap(),
            Some(serde_json::from_str(json).unwrap())
        );
    }
}
