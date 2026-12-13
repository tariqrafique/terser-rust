use codegen::Mapping;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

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
    source_files: &[(String, String)],
    resolver: Option<&dyn Fn(&str) -> Result<Value, String>>,
) -> Result<(Value, Value, String), String> {
    let input_map = options.input_map(source)?;
    let (mappings, input_contents) = if let Some(input_map) = input_map.as_ref() {
        compose(mappings, input_map, resolver)?
    } else {
        (mappings.to_vec(), Vec::new())
    };
    let mut sources = Vec::<String>::new();
    let mut names = Vec::<String>::new();
    let mut name_ids = HashMap::new();
    let mut source_ids = HashMap::new();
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
            // A line starts unmapped. Only emit transitions back to unmapped.
            if segments[line].last().is_some_and(|prev| prev.len() > 1) {
                segments[line].push(segment);
            }
            continue;
        };
        let source_index = intern(&mut sources, &mut source_ids, source);
        segment.push(source_index as i64);
        segment.push(original_line as i64);
        segment.push(original_column as i64);
        if let Some(name) = mapping.name.as_deref() {
            segment.push(intern(&mut names, &mut name_ids, name) as i64);
        }
        // The generator coalesces consecutive identical original positions and names.
        if segments[line]
            .last()
            .is_none_or(|prev| prev[1..] != segment[1..])
        {
            segments[line].push(segment);
        }
    }
    while segments.last().is_some_and(Vec::is_empty) {
        segments.pop();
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
    let mut content_by_name = HashMap::new();
    if options.include_sources {
        content_by_name.extend(source_files.iter().map(|(name, text)| (name, text)));
    }
    for (name, content) in &input_contents {
        if let Some(text) = content.as_ref().filter(|text| !text.is_empty()) {
            content_by_name.insert(name, text);
        }
    }
    if sources
        .iter()
        .any(|name| content_by_name.contains_key(name))
    {
        let contents = sources
            .iter()
            .map(|name| {
                content_by_name
                    .get(name)
                    .map_or(Value::Null, |text| Value::String((*text).clone()))
            })
            .collect();
        entries.push(("sourcesContent", Value::Array(contents)));
    }
    entries.push(("mappings", Value::String(mapping_string.clone())));
    entries.push(("ignoreList", Value::Array(Vec::new())));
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Position {
    line: u32,
    column: u32,
}

#[derive(Clone, Debug)]
struct InputSegment {
    generated_column: u32,
    source: Option<usize>,
    original_line: Option<u32>,
    original_column: Option<u32>,
    name: Option<usize>,
}

#[derive(Clone, Debug)]
struct InputSource {
    url: Option<String>,
    content: Option<String>,
}

#[derive(Clone, Debug)]
struct InputSection {
    offset: Position,
    map: Box<InputMap>,
}

#[derive(Clone, Debug)]
enum InputMap {
    Basic {
        sources: Vec<InputSource>,
        names: Vec<String>,
        lines: Vec<Vec<InputSegment>>,
    },
    Indexed {
        sections: Vec<InputSection>,
    },
}

#[derive(Clone, Debug)]
struct OriginalPosition {
    source: String,
    line: u32,
    column: u32,
    name: Option<String>,
}

impl InputMap {
    #[cfg(test)]
    fn parse(value: &Value) -> Result<Self, String> {
        Self::parse_with_resolver(value, None)
    }

    fn parse_with_resolver(
        value: &Value,
        resolver: Option<&dyn Fn(&str) -> Result<Value, String>>,
    ) -> Result<Self, String> {
        Self::parse_resolved(value, resolver, &mut HashSet::new())
    }

    fn parse_resolved(
        value: &Value,
        resolver: Option<&dyn Fn(&str) -> Result<Value, String>>,
        resolving: &mut HashSet<String>,
    ) -> Result<Self, String> {
        let object = value
            .as_object()
            .ok_or_else(|| "sourceMap.content must be a version 3 source map object".to_owned())?;
        if object.get("version").and_then(Value::as_u64) != Some(3) {
            return Err("sourceMap.content must be a version 3 source map".into());
        }
        if object.contains_key("sections") {
            Self::parse_indexed(object, resolver, resolving)
        } else {
            Self::parse_basic(object)
        }
    }

    fn parse_basic(object: &Map<String, Value>) -> Result<Self, String> {
        let source_root = optional_string(object, "sourceRoot")?.unwrap_or_default();
        let source_values = object
            .get("sources")
            .and_then(Value::as_array)
            .ok_or_else(|| "sourceMap.content is missing its sources array".to_owned())?;
        let source_contents = optional_string_array(object, "sourcesContent")?;
        let sources = source_values
            .iter()
            .enumerate()
            .map(|(index, source)| {
                let source = match source {
                    Value::Null => None,
                    Value::String(source) => Some(resolve_source(&source_root, source)),
                    _ => {
                        return Err(
                            "sourceMap.content sources entries must be strings or null".into()
                        )
                    }
                };
                let content = source_contents
                    .as_ref()
                    .and_then(|values| values.get(index))
                    .cloned()
                    .flatten();
                Ok(InputSource {
                    url: source,
                    content,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let names = match object.get("names") {
            None => Vec::new(),
            Some(value) => value
                .as_array()
                .ok_or_else(|| "sourceMap.content `names` must be an array".to_owned())?
                .iter()
                .map(|name| {
                    name.as_str().map(str::to_owned).ok_or_else(|| {
                        "sourceMap.content `names` entries must be strings".to_owned()
                    })
                })
                .collect::<Result<Vec<_>, _>>()?,
        };
        let lines = match object.get("mappings") {
            Some(Value::String(text)) => decode_mappings(text)?,
            Some(Value::Array(lines)) => parse_decoded(lines)?,
            _ => return Err("sourceMap.content is missing its mappings string or array".into()),
        };
        for line in &lines {
            for segment in line {
                if segment.source.is_some_and(|index| index >= sources.len()) {
                    return Err("sourceMap.content contains an out-of-range source index".into());
                }
                if segment.name.is_some_and(|index| index >= names.len()) {
                    return Err("sourceMap.content contains an out-of-range name index".into());
                }
            }
        }
        Ok(Self::Basic {
            sources,
            names,
            lines,
        })
    }

    fn parse_indexed(
        object: &Map<String, Value>,
        resolver: Option<&dyn Fn(&str) -> Result<Value, String>>,
        resolving: &mut HashSet<String>,
    ) -> Result<Self, String> {
        let sections = object
            .get("sections")
            .and_then(Value::as_array)
            .ok_or_else(|| "sourceMap.content sections must be an array".to_owned())?;
        let mut parsed = Vec::with_capacity(sections.len());
        let mut previous_offset = None;
        let mut previous_last_mapping = None;
        for section in sections {
            let section = section
                .as_object()
                .ok_or_else(|| "sourceMap.content section must be an object".to_owned())?;
            let offset = section
                .get("offset")
                .and_then(Value::as_object)
                .ok_or_else(|| {
                    "sourceMap.content section is missing its offset object".to_owned()
                })?;
            let offset = Position {
                line: required_u32(offset, "line", "section offset")?,
                column: required_u32(offset, "column", "section offset")?,
            };
            if previous_offset.is_some_and(|previous| offset <= previous) {
                return Err("sourceMap.content section offsets must be strictly increasing".into());
            }
            if previous_last_mapping.is_some_and(|last| offset < last) {
                return Err("sourceMap.content sections overlap".into());
            }
            let has_map = section.contains_key("map");
            let has_url = section.contains_key("url");
            if has_map && has_url {
                return Err("sourceMap.content section cannot contain both `map` and `url`".into());
            }
            if !has_map && !has_url {
                return Err("sourceMap.content section must contain a `map` or `url`".into());
            }
            let map = if has_map {
                if !section["map"].is_object() {
                    return Err("sourceMap.content section `map` must be an object".to_owned());
                }
                Self::parse_resolved(&section["map"], resolver, resolving)?
            } else {
                let url = section["url"]
                    .as_str()
                    .ok_or_else(|| "sourceMap.content section `url` must be a string".to_owned())?;
                let resolver_callback = resolver.ok_or_else(|| {
                    format!(
                        "cannot resolve sourceMap.content section URL `{url}` without a source-map resolver"
                    )
                })?;
                if !resolving.insert(url.to_owned()) {
                    return Err(format!("recursive source-map section URL `{url}`"));
                }
                let result = resolver_callback(url)
                    .map_err(|error| {
                        format!("failed to resolve sourceMap.content section URL `{url}`: {error}")
                    })
                    .and_then(|map| Self::parse_resolved(&map, Some(resolver_callback), resolving));
                resolving.remove(url);
                result?
            };
            let map = Box::new(map);
            if let Some(last) = map.last_mapping_position()? {
                let absolute_last = add_offset(last, offset)?;
                if absolute_last < offset {
                    return Err("sourceMap.content section mappings precede their offset".into());
                }
                previous_last_mapping = Some(absolute_last);
            }
            previous_offset = Some(offset);
            parsed.push(InputSection { offset, map });
        }
        Ok(Self::Indexed { sections: parsed })
    }

    fn lookup(&self, position: Position) -> Option<OriginalPosition> {
        match self {
            Self::Basic {
                sources,
                names,
                lines,
            } => {
                let line = lines.get(position.line as usize)?;
                let index = line.partition_point(|s| s.generated_column < position.column);
                let segment = match line.get(index) {
                    Some(found) if found.generated_column == position.column => found,
                    _ => line.get(index.checked_sub(1)?)?,
                };
                let source = sources.get(segment.source?)?;
                Some(OriginalPosition {
                    source: source.url.clone()?,
                    line: segment.original_line?,
                    column: segment.original_column?,
                    name: segment.name.and_then(|index| names.get(index)).cloned(),
                })
            }
            Self::Indexed { sections } => {
                let section = sections
                    .iter()
                    .rev()
                    .find(|section| section.offset <= position)?;
                let relative = Position {
                    line: position.line - section.offset.line,
                    column: if position.line == section.offset.line {
                        position.column - section.offset.column
                    } else {
                        position.column
                    },
                };
                section.map.lookup(relative)
            }
        }
    }

    fn last_mapping_position(&self) -> Result<Option<Position>, String> {
        match self {
            Self::Basic { lines, .. } => Ok(lines
                .iter()
                .enumerate()
                .flat_map(|(line, segments)| {
                    segments.iter().map(move |segment| Position {
                        line: line as u32,
                        column: segment.generated_column,
                    })
                })
                .max()),
            Self::Indexed { sections } => {
                let mut last = None;
                for section in sections {
                    if let Some(position) = section.map.last_mapping_position()? {
                        let position = add_offset(position, section.offset)?;
                        if last.map_or(true, |previous| position > previous) {
                            last = Some(position);
                        }
                    }
                }
                Ok(last)
            }
        }
    }

    fn source_contents(&self, output: &mut Vec<(String, Option<String>)>) {
        match self {
            Self::Basic { sources, .. } => {
                for source in sources {
                    if let Some(url) = &source.url {
                        if let Some((_, content)) =
                            output.iter_mut().find(|(existing, _)| existing == url)
                        {
                            if content.is_none() {
                                *content = source.content.clone();
                            }
                        } else {
                            output.push((url.clone(), source.content.clone()));
                        }
                    }
                }
            }
            Self::Indexed { sections } => {
                for section in sections {
                    section.map.source_contents(output);
                }
            }
        }
    }
}

fn compose(
    mappings: &[Mapping],
    input: &Value,
    resolver: Option<&dyn Fn(&str) -> Result<Value, String>>,
) -> Result<(Vec<Mapping>, Vec<(String, Option<String>)>), String> {
    let input_map = InputMap::parse_with_resolver(input, resolver)?;
    let mut contents = Vec::new();
    input_map.source_contents(&mut contents);
    let mut composed = Vec::with_capacity(mappings.len());
    for mapping in mappings {
        let (Some(line), Some(column)) = (mapping.original_line, mapping.original_column) else {
            composed.push(unmapped(mapping));
            continue;
        };
        let position = Position { line, column };
        let Some(original) = input_map.lookup(position) else {
            composed.push(unmapped(mapping));
            continue;
        };
        composed.push(Mapping {
            generated_line: mapping.generated_line,
            generated_column: mapping.generated_column,
            source: Some(original.source),
            original_line: Some(original.line),
            original_column: Some(original.column),
            name: original
                .name
                .filter(|name| !name.is_empty())
                .or(mapping.name.clone()),
        });
    }
    Ok((composed, contents))
}

fn optional_string(object: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(format!("sourceMap.content `{key}` must be a string")),
    }
}

fn optional_string_array(
    object: &Map<String, Value>,
    key: &str,
) -> Result<Option<Vec<Option<String>>>, String> {
    let Some(value) = object.get(key) else {
        return Ok(None);
    };
    let values = value
        .as_array()
        .ok_or_else(|| format!("sourceMap.content `{key}` must be an array"))?;
    values
        .iter()
        .map(|value| match value {
            Value::Null => Ok(None),
            Value::String(value) => Ok(Some(value.clone())),
            _ => Err(format!(
                "sourceMap.content `{key}` entries must be strings or null"
            )),
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

fn required_u32(object: &Map<String, Value>, key: &str, description: &str) -> Result<u32, String> {
    object
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| {
            format!("sourceMap.content {description} `{key}` must be a non-negative 32-bit integer")
        })
}

fn resolve_source(root: &str, source: &str) -> String {
    // trace-mapping prefixes sourceRoot before resolving dot segments.
    let joined = if root.is_empty() {
        source.to_owned()
    } else {
        format!("{root}/{source}")
    };
    let (path, suffix) = joined.split_at(joined.find(['?', '#']).unwrap_or(joined.len()));
    let authority = path
        .find("://")
        .map(|i| i + 3)
        .or_else(|| path.starts_with("//").then_some(2));
    let (prefix, path) = match authority {
        Some(i) => path.split_at(path[i..].find('/').map_or(path.len(), |j| i + j)),
        None => ("", path),
    };
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|p| *p != "..") => {
                parts.pop();
            }
            ".." if path.starts_with('/') => {}
            _ => parts.push(part),
        }
    }
    let mut result = prefix.to_owned();
    if path.starts_with('/') {
        result.push('/');
    } else if path.starts_with("./") && !parts.is_empty() && parts[0] != ".." {
        result.push_str("./");
    }
    result.push_str(&parts.join("/"));
    if path.ends_with('/') && !parts.is_empty() {
        result.push('/');
    }
    result.push_str(suffix);
    result
}

fn add_offset(position: Position, offset: Position) -> Result<Position, String> {
    let line = position
        .line
        .checked_add(offset.line)
        .ok_or_else(|| "sourceMap.content section line offset overflow".to_owned())?;
    let column = if position.line == 0 {
        position
            .column
            .checked_add(offset.column)
            .ok_or_else(|| "sourceMap.content section column offset overflow".to_owned())?
    } else {
        position.column
    };
    Ok(Position { line, column })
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

// Accept decoded_map as input without requiring a VLQ round trip.
fn parse_decoded(lines: &[Value]) -> Result<Vec<Vec<InputSegment>>, String> {
    let invalid = || "sourceMap.content has an invalid decoded mapping".to_owned();
    lines
        .iter()
        .map(|line| {
            let mut previous = 0;
            line.as_array()
                .ok_or_else(invalid)?
                .iter()
                .map(|segment| {
                    let fields = segment.as_array().ok_or_else(invalid)?;
                    if !matches!(fields.len(), 1 | 4 | 5) {
                        return Err(invalid());
                    }
                    let get = |index: usize| {
                        fields
                            .get(index)
                            .map(|v| {
                                v.as_u64()
                                    .and_then(|n| u32::try_from(n).ok())
                                    .ok_or_else(invalid)
                            })
                            .transpose()
                    };
                    let column = get(0)?.ok_or_else(invalid)?;
                    if column < previous {
                        return Err(invalid());
                    }
                    previous = column;
                    Ok(InputSegment {
                        generated_column: column,
                        source: get(1)?.map(|v| v as usize),
                        original_line: get(2)?,
                        original_column: get(3)?,
                        name: get(4)?.map(|v| v as usize),
                    })
                })
                .collect()
        })
        .collect()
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
                previous_generated_column = previous_generated_column
                    .checked_add(generated_column)
                    .ok_or_else(|| "sourceMap.content generated column overflow".to_owned())?;
                if previous_generated_column < 0 || previous_generated_column > u32::MAX as i64 {
                    return Err("sourceMap.content has an invalid generated column".into());
                }
                if generated_column < 0 {
                    return Err(
                        "sourceMap.content mappings are not ordered by generated column".into(),
                    );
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
                previous_source = previous_source
                    .checked_add(read_vlq(bytes, &mut index)?)
                    .ok_or_else(|| "sourceMap.content source index overflow".to_owned())?;
                previous_original_line = previous_original_line
                    .checked_add(read_vlq(bytes, &mut index)?)
                    .ok_or_else(|| "sourceMap.content original line overflow".to_owned())?;
                previous_original_column = previous_original_column
                    .checked_add(read_vlq(bytes, &mut index)?)
                    .ok_or_else(|| "sourceMap.content original column overflow".to_owned())?;
                if previous_source < 0 || previous_original_line < 0 || previous_original_column < 0
                {
                    return Err("sourceMap.content has invalid original coordinates".into());
                }
                if previous_original_line > u32::MAX as i64
                    || previous_original_column > u32::MAX as i64
                {
                    return Err("sourceMap.content has out-of-range original coordinates".into());
                }
                let name = if index < bytes.len() {
                    previous_name = previous_name
                        .checked_add(read_vlq(bytes, &mut index)?)
                        .ok_or_else(|| "sourceMap.content name index overflow".to_owned())?;
                    if previous_name < 0 {
                        return Err("sourceMap.content has an invalid name index".into());
                    }
                    Some(usize::try_from(previous_name).map_err(|_| {
                        "sourceMap.content has an out-of-range name index".to_owned()
                    })?)
                } else {
                    None
                };
                if index != bytes.len() {
                    return Err("sourceMap.content has an invalid mapping segment".into());
                }
                let source = usize::try_from(previous_source)
                    .map_err(|_| "sourceMap.content has an out-of-range source index".to_owned())?;
                line.push(InputSegment {
                    generated_column: previous_generated_column as u32,
                    source: Some(source),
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
        let payload = (digit & 31) as u64;
        let shifted = payload
            .checked_shl(shift)
            .ok_or_else(|| "sourceMap.content VLQ is too large".to_owned())?;
        if shifted >> shift != payload {
            return Err("sourceMap.content VLQ is too large".into());
        }
        value = value
            .checked_add(shifted)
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
    let source = source.trim_end();
    let Some((prefix, url)) = source.rsplit_once("//# sourceMappingURL=") else {
        return Ok(None);
    };
    if prefix.ends_with('.')
        || !url.starts_with("data:application/json")
        || url.contains(char::is_whitespace)
        || url.contains(['"', '\'', '`'])
    {
        return Ok(None);
    }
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

fn intern<'a>(
    values: &mut Vec<String>,
    ids: &mut HashMap<&'a str, usize>,
    value: &'a str,
) -> usize {
    *ids.entry(value).or_insert_with(|| {
        values.push(value.to_owned());
        values.len() - 1
    })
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

    fn mapping(
        generated_line: u32,
        generated_column: u32,
        original_line: u32,
        original_column: u32,
        name: Option<&str>,
    ) -> Mapping {
        Mapping {
            generated_line,
            generated_column,
            source: Some("0".into()),
            original_line: Some(original_line),
            original_column: Some(original_column),
            name: name.map(str::to_owned),
        }
    }

    #[test]
    fn source_map_encodes_vlq_names_and_positions() {
        let mapping = Mapping {
            generated_line: 0,
            generated_column: 0,
            source: Some("0".into()),
            original_line: Some(0),
            original_column: Some(0),
            name: Some("x".into()),
        };
        let opts = SourceMapOptions::default();
        let (map, decoded, json) = encode(
            &[mapping],
            &opts,
            "x()",
            &[("0".into(), "x()".into())],
            None,
        )
        .unwrap();
        assert_eq!(map["sources"], serde_json::json!(["0"]));
        assert_eq!(map["names"], serde_json::json!(["x"]));
        assert_eq!(map["mappings"], "AAAAA");
        assert_eq!(decoded["mappings"], serde_json::json!([[[0, 0, 0, 0, 0]]]));
        assert_eq!(
            json,
            r#"{"version":3,"names":["x"],"sources":["0"],"mappings":"AAAAA","ignoreList":[]}"#
        );
    }

    #[test]
    fn source_map_includes_file_root_and_sources_only_when_requested() {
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
        let (map, _, _) = encode(
            &[mapping],
            &opts,
            "source",
            &[("0".into(), "source".into())],
            None,
        )
        .unwrap();
        assert_eq!(map["file"], "out.js");
        assert_eq!(map["sourceRoot"], "/src");
        assert_eq!(map["sourcesContent"], serde_json::json!(["source"]));
    }

    #[test]
    fn source_map_reads_inline_base64_data_url_maps() {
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

    #[test]
    fn source_map_reads_percent_encoded_inline_maps() {
        let input = "//# sourceMappingURL=data:application/json,%7B%22version%22%3A3%2C%22sources%22%3A%5B%22source.js%22%5D%2C%22names%22%3A%5B%5D%2C%22mappings%22%3A%22%22%7D";
        let options = SourceMapOptions {
            content: Some(Value::String("inline".into())),
            ..Default::default()
        };
        let map = options.input_map(input).unwrap().unwrap();
        assert_eq!(map["sources"], serde_json::json!(["source.js"]));
        assert_eq!(map["mappings"], "");
    }

    #[test]
    fn source_map_encodes_and_decodes_multiple_vlq_segments() {
        let mappings = [
            mapping(0, 0, 0, 0, Some("foo")),
            mapping(0, 5, 0, 10, Some("foo")),
            Mapping {
                source: Some("b.js".into()),
                ..mapping(1, 2, 2, 1, Some("bar"))
            },
        ];
        let options = SourceMapOptions::default();
        let (encoded, decoded, json) = encode(&mappings, &options, "", &[], None).unwrap();
        assert_eq!(encoded["sources"], serde_json::json!(["0", "b.js"]));
        assert_eq!(encoded["names"], serde_json::json!(["foo", "bar"]));
        assert_eq!(encoded["mappings"], "AAAAA,KAAUA;ECETC");
        assert_eq!(
            decoded["mappings"],
            serde_json::json!([[[0, 0, 0, 0, 0], [5, 0, 0, 10, 0]], [[2, 1, 2, 1, 1]]])
        );
        assert_eq!(serde_json::from_str::<Value>(&json).unwrap(), encoded);
        assert!(encoded.get("sourcesContent").is_none());
    }

    #[test]
    fn source_map_composes_nested_sections_with_offsets_and_boundaries() {
        let input = serde_json::json!({
            "version": 3,
            "sections": [{
                "offset": {"line": 2, "column": 3},
                "map": {
                    "version": 3,
                    "sections": [
                        {
                            "offset": {"line": 0, "column": 0},
                            "map": {
                                "version": 3,
                                "sourceRoot": "../src/",
                                "sources": ["first.js"],
                                "names": ["firstName"],
                                "mappings": "AAAAA;AACA",
                                "sourcesContent": ["first source"]
                            }
                        },
                        {
                            "offset": {"line": 1, "column": 1},
                            "map": {
                                "version": 3,
                                "sourceRoot": "/build",
                                "sources": ["second.js"],
                                "names": ["secondName"],
                                "mappings": "AAAAA;AACA",
                                "sourcesContent": ["second source"]
                            }
                        }
                    ]
                }
            }]
        });
        let input_mappings = [
            mapping(0, 0, 2, 3, Some("minified")),
            mapping(0, 1, 2, 4, Some("minified")),
            mapping(0, 2, 3, 0, Some("minified")),
            mapping(0, 3, 3, 1, Some("minified")),
            mapping(0, 4, 3, 8, Some("minified")),
        ];
        let (composed, contents) = compose(&input_mappings, &input, None).unwrap();
        assert_eq!(
            composed
                .iter()
                .map(|mapping| mapping.source.as_deref())
                .collect::<Vec<_>>(),
            vec![
                Some("../src/first.js"),
                Some("../src/first.js"),
                Some("../src/first.js"),
                Some("/build/second.js"),
                Some("/build/second.js")
            ]
        );
        assert_eq!(composed[0].name.as_deref(), Some("firstName"));
        assert_eq!(composed[3].name.as_deref(), Some("secondName"));
        assert_eq!(composed[2].original_line, Some(1));
        assert_eq!(composed[4].original_line, Some(0));
        assert_eq!(composed[4].original_column, Some(0));
        assert_eq!(
            contents,
            vec![
                ("../src/first.js".into(), Some("first source".into())),
                ("/build/second.js".into(), Some("second source".into()))
            ]
        );
        let (output_map, _, _) = encode(
            &input_mappings,
            &SourceMapOptions {
                include_sources: true,
                content: Some(input.clone()),
                ..Default::default()
            },
            "",
            &[],
            None,
        )
        .unwrap();
        assert_eq!(
            output_map["sourcesContent"],
            serde_json::json!(["first source", "second source"])
        );
    }

    #[test]
    fn source_map_composes_flat_map_greatest_lower_bound_and_unmapped_segments() {
        let input = serde_json::json!({
            "version": 3,
            "sourceRoot": "/src/",
            "sources": ["input.js"],
            "names": ["first", "second"],
            "mappings": "AAAAA,EAACC,G",
            "sourcesContent": ["original source"]
        });
        let input_mappings = [
            mapping(0, 0, 0, 0, None),
            mapping(0, 1, 0, 1, None),
            mapping(0, 2, 0, 2, None),
            mapping(0, 5, 0, 5, None),
        ];
        let (composed, contents) = compose(&input_mappings, &input, None).unwrap();
        assert_eq!(composed[0].source.as_deref(), Some("/src/input.js"));
        assert_eq!(composed[0].name.as_deref(), Some("first"));
        assert_eq!(composed[1].name.as_deref(), Some("first"));
        assert_eq!(composed[2].name.as_deref(), Some("second"));
        assert_eq!(composed[2].original_column, Some(1));
        assert_eq!(composed[3].source, None);
        assert_eq!(
            contents,
            vec![("/src/input.js".into(), Some("original source".into()))]
        );

        let options = SourceMapOptions {
            content: Some(Value::String(serde_json::to_string(&input).unwrap())),
            include_sources: true,
            ..Default::default()
        };
        let (output_map, _, _) = encode(&input_mappings, &options, "minified", &[], None).unwrap();
        assert_eq!(output_map["sources"], serde_json::json!(["/src/input.js"]));
        assert_eq!(
            output_map["sourcesContent"],
            serde_json::json!(["original source"])
        );
        assert_eq!(output_map["names"], serde_json::json!(["first", "second"]));
    }

    #[test]
    fn source_map_resolves_url_backed_index_sections_and_nested_urls() {
        let input = serde_json::json!({
            "version": 3,
            "sections": [{
                "offset": {"line": 0, "column": 0},
                "url": "outer.map"
            }]
        });
        let nested = serde_json::json!({
            "version": 3,
            "sections": [{
                "offset": {"line": 0, "column": 0},
                "url": "inner.map"
            }]
        });
        let flat = serde_json::json!({
            "version": 3,
            "sources": ["original.js"],
            "names": ["originalName"],
            "mappings": "AAAAA",
            "sourcesContent": ["source text"]
        });
        let resolver = |url: &str| match url {
            "outer.map" => Ok(nested.clone()),
            "inner.map" => Ok(flat.clone()),
            _ => Err(format!("unknown map URL {url}")),
        };
        let mappings = [mapping(0, 0, 0, 0, Some("generatedName"))];
        let (composed, contents) = compose(&mappings, &input, Some(&resolver)).unwrap();
        assert_eq!(composed[0].source.as_deref(), Some("original.js"));
        assert_eq!(composed[0].name.as_deref(), Some("originalName"));
        assert_eq!(
            contents,
            vec![("original.js".into(), Some("source text".into()))]
        );
    }

    #[test]
    fn source_map_section_boundary_does_not_inherit_prior_section_mapping() {
        let input = serde_json::json!({
            "version": 3,
            "sections": [
                {
                    "offset": {"line": 0, "column": 0},
                    "map": {"version": 3, "sources": ["left.js"], "names": [], "mappings": "AAAA"}
                },
                {
                    "offset": {"line": 0, "column": 5},
                    "map": {"version": 3, "sources": ["right.js"], "names": [], "mappings": ""}
                }
            ]
        });
        let mappings = [
            mapping(0, 0, 0, 0, None),
            mapping(0, 1, 0, 4, None),
            mapping(0, 2, 0, 5, None),
            mapping(0, 3, 0, 8, None),
        ];
        let (composed, _) = compose(&mappings, &input, None).unwrap();
        assert_eq!(composed[0].source.as_deref(), Some("left.js"));
        assert_eq!(composed[1].source.as_deref(), Some("left.js"));
        assert_eq!(composed[2].source, None);
        assert_eq!(composed[3].source, None);
    }
}

#[cfg(test)]
mod invalid_source_map_tests {
    use super::*;

    #[test]
    fn source_map_rejects_descending_and_overlapping_index_sections() {
        let descending = serde_json::json!({
            "version": 3,
            "sections": [
                {"offset": {"line": 1, "column": 0}, "map": {"version": 3, "sources": [], "mappings": ""}},
                {"offset": {"line": 0, "column": 1}, "map": {"version": 3, "sources": [], "mappings": ""}}
            ]
        });
        assert!(InputMap::parse(&descending)
            .unwrap_err()
            .contains("strictly increasing"));

        let overlapping = serde_json::json!({
            "version": 3,
            "sections": [
                {"offset": {"line": 0, "column": 0}, "map": {"version": 3, "sources": ["a.js"], "mappings": "UAAA"}},
                {"offset": {"line": 0, "column": 9}, "map": {"version": 3, "sources": [], "mappings": ""}}
            ]
        });
        assert!(InputMap::parse(&overlapping)
            .unwrap_err()
            .contains("overlap"));
    }

    #[test]
    fn source_map_rejects_malformed_offsets_and_unresolved_url_sections() {
        let missing_offset = serde_json::json!({
            "version": 3,
            "sections": [{"map": {"version": 3, "sources": [], "mappings": ""}}]
        });
        assert!(InputMap::parse(&missing_offset)
            .unwrap_err()
            .contains("offset"));

        let invalid_offset = serde_json::json!({
            "version": 3,
            "sections": [{
                "offset": {"line": -1, "column": 0},
                "map": {"version": 3, "sources": [], "mappings": ""}
            }]
        });
        assert!(InputMap::parse(&invalid_offset)
            .unwrap_err()
            .contains("non-negative"));

        let url_section = serde_json::json!({
            "version": 3,
            "sections": [{"offset": {"line": 0, "column": 0}, "url": "piece.map"}]
        });
        assert!(InputMap::parse(&url_section)
            .unwrap_err()
            .contains("without a source-map resolver"));
    }

    #[test]
    fn source_map_rejects_invalid_vlq_indices_and_generated_order() {
        let unsorted = serde_json::json!({
            "version": 3,
            "sources": ["a.js"],
            "names": [],
            "mappings": "CAAA,D"
        });
        assert!(InputMap::parse(&unsorted)
            .unwrap_err()
            .contains("not ordered by generated column"));

        let invalid_source = serde_json::json!({
            "version": 3,
            "sources": ["a.js"],
            "names": [],
            "mappings": "ACAA"
        });
        assert!(InputMap::parse(&invalid_source)
            .unwrap_err()
            .contains("out-of-range source index"));

        let invalid_name = serde_json::json!({
            "version": 3,
            "sources": ["a.js"],
            "names": ["name"],
            "mappings": "AAAAC"
        });
        assert!(InputMap::parse(&invalid_name)
            .unwrap_err()
            .contains("out-of-range name index"));
    }

    #[test]
    fn source_map_rejects_section_offset_overflow() {
        let overflow = serde_json::json!({
            "version": 3,
            "sections": [{
                "offset": {"line": 4294967295u64, "column": 0},
                "map": {
                    "version": 3,
                    "sources": ["a.js"],
                    "names": [],
                    "mappings": ";AAAA"
                }
            }]
        });
        assert!(InputMap::parse(&overflow)
            .unwrap_err()
            .contains("line offset overflow"));
    }
}
