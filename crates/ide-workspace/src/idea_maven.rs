//! IntelliJ IDEA's Maven project settings, in `.idea`.
//!
//! IDEA keeps the Maven home, `settings.xml`, local repository, thread count and
//! snapshot/download options in `workspace.xml`
//! (`MavenImportPreferences` → `MavenGeneralSettings` / `MavenImportingSettings`),
//! and the POMs removed from the project in `misc.xml`
//! (`MavenProjectsManager` → `ignoredFiles`). OpenIDEA reads those files as its
//! project Maven layer and writes Maven changes back to them, so a project opened
//! in both IDEs shares one configuration.
//!
//! Settings OpenIDEA has that IDEA does not store (`linkedProjects`, the Maven
//! Daemon, toolchains, active profiles, who runs tests, delegated builds and the
//! runner JRE) live in `.idea/openidea-maven.toml`, which IDEA ignores.

use crate::settings::{json_to_toml, parse_layer, set_in_document};
use ide_core::{IdeError, IdeResult};
use serde_json::{Map as JsonMap, Value as Json};
use std::ops::Range;
use std::path::Path;
use toml_edit::DocumentMut;

const MISC: &str = ".idea/misc.xml";
const WORKSPACE: &str = ".idea/workspace.xml";
const PRIVATE: &str = ".idea/openidea-maven.toml";

const GENERAL: &str = "MavenGeneralSettings";
const IMPORTING: &str = "MavenImportingSettings";

/// The settings-layer prefix of a Maven key.
pub(crate) const PREFIX: &str = "languages.java.maven";

/// The settings layer of `root`'s `.idea` Maven configuration, or `None` when the
/// project has neither an IDEA Maven component nor the private supplement.
pub(crate) fn layer(root: &Path) -> Option<Json> {
    let mut maven = JsonMap::new();
    if let Some(text) = read(&root.join(WORKSPACE)) {
        let tags = scan(&text);
        if let Some(import) = component(&tags, "MavenImportPreferences") {
            if let Some(general) = element(&tags, GENERAL, inner(&tags, import)) {
                let range = inner(&tags, general);
                if let Some(home) = home(&tags, &range) {
                    let _ = maven.insert("home".into(), Json::String(from_idea_path(root, &home)));
                }
                copy_path(&tags, &range, "userSettingsFile", "userSettings", root, &mut maven);
                copy_path(&tags, &range, "localRepository", "localRepository", root, &mut maven);
                copy_scalar(&tags, &range, "threads", "threads", &mut maven);
                copy_bool(&tags, &range, "alwaysUpdateSnapshots", "updateSnapshots", &mut maven);
            }
            if let Some(importing) = element(&tags, IMPORTING, inner(&tags, import)) {
                copy_bool(
                    &tags,
                    &inner(&tags, importing),
                    "downloadSourcesAutomatically",
                    "downloadSources",
                    &mut maven,
                );
            }
        }
    }
    if let Some(ignored) = ignored_projects(root) {
        let _ = maven.insert("unlinkedProjects".into(), Json::Array(ignored.into_iter().map(Json::String).collect()));
    }
    if let Some(private) = read(&root.join(PRIVATE)).and_then(|text| parse_layer(&text).ok()) {
        merge_maven(&mut maven, private);
    }
    (!maven.is_empty()).then(|| {
        Json::Object(JsonMap::from_iter([(
            "languages".into(),
            Json::Object(JsonMap::from_iter([(
                "java".into(),
                Json::Object(JsonMap::from_iter([("maven".into(), Json::Object(maven))])),
            )])),
        )]))
    })
}

/// Writes `fields` (Maven field name → value, `None` removes it) to `root`'s
/// `.idea` files: IDEA's components for the fields it stores, the private
/// supplement for the rest.
pub(crate) fn set(root: &Path, fields: &[(String, Option<Json>)]) -> IdeResult<()> {
    let mut workspace = Vec::new();
    let mut misc = Vec::new();
    let mut private = Vec::new();
    for (field, value) in fields {
        match field.as_str() {
            "unlinkedProjects" => misc.push((field.clone(), value.clone())),
            "home" | "userSettings" | "localRepository" | "threads" | "updateSnapshots" | "downloadSources" => {
                workspace.push((field.clone(), value.clone()));
            }
            _ => private.push((field.clone(), value.clone())),
        }
    }
    if !workspace.is_empty() {
        let file = root.join(WORKSPACE);
        let mut text = read(&file).unwrap_or_else(empty_document);
        for (field, value) in &workspace {
            text = match field.as_str() {
                "home" => set_home(&text, root, string(value)?),
                "userSettings" => set_general(&text, "userSettingsFile", path_value(root, string(value)?)),
                "localRepository" => set_general(&text, "localRepository", path_value(root, string(value)?)),
                "threads" => set_general(&text, "threads", string(value)?),
                "updateSnapshots" => set_general_bool(&text, "alwaysUpdateSnapshots", boolean(value)?),
                "downloadSources" => set_importing(&text, "downloadSourcesAutomatically", boolean(value)?),
                _ => unreachable!("grouped workspace fields"),
            };
        }
        write(&file, &text)?;
    }
    if !misc.is_empty() {
        let file = root.join(MISC);
        let mut text = read(&file).unwrap_or_else(empty_document);
        for (_, value) in &misc {
            text = set_ignored(&text, root, paths(value)?);
        }
        write(&file, &text)?;
    }
    if !private.is_empty() {
        set_private(root, &private)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Reading

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|text| text.trim_start_matches('\u{feff}').to_owned())
}

fn write(path: &Path, text: &str) -> IdeResult<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    ide_vfs::write_atomic(path, text.as_bytes())?;
    Ok(())
}

/// Adds the private supplement's Maven object, without replacing what IDEA's files said.
fn merge_maven(maven: &mut JsonMap<String, Json>, layer: Json) {
    let Some(private) = layer.pointer("/languages/java/maven").and_then(Json::as_object) else {
        return;
    };
    for (key, value) in private {
        maven.entry(key.clone()).or_insert_with(|| value.clone());
    }
}

fn copy_scalar(tags: &[Tag], range: &Range<usize>, name: &str, field: &str, maven: &mut JsonMap<String, Json>) {
    if let Some(open) = option(tags, range, name)
        && let Some(value) = tags[open].value("value")
    {
        let _ = maven.insert(field.into(), Json::String(value));
    }
}

fn copy_path(
    tags: &[Tag],
    range: &Range<usize>,
    option_name: &str,
    field: &str,
    root: &Path,
    maven: &mut JsonMap<String, Json>,
) {
    if let Some(open) = option(tags, range, option_name)
        && let Some(value) = tags[open].value("value")
    {
        let _ = maven.insert(field.into(), Json::String(from_idea_path(root, &value)));
    }
}

fn copy_bool(tags: &[Tag], range: &Range<usize>, option_name: &str, field: &str, maven: &mut JsonMap<String, Json>) {
    let Some(open) = option(tags, range, option_name) else {
        return;
    };
    match tags[open].attr("value") {
        Some("true") => {
            let _ = maven.insert(field.into(), Json::Bool(true));
        }
        Some("false") => {
            let _ = maven.insert(field.into(), Json::Bool(false));
        }
        _ => {}
    }
}

/// IDEA's home choice: a custom home, or an explicit "not custom" (wrapper/bundled),
/// which OpenIDEA expresses as the empty string (auto: wrapper, else `mvn` on `PATH`).
fn home(tags: &[Tag], range: &Range<usize>) -> Option<String> {
    let custom = option(tags, range, "customMavenHome").and_then(|open| tags[open].value("value"));
    if custom.as_ref().is_some_and(|home| !home.is_empty()) {
        return custom;
    }
    let kind = option(tags, range, "mavenHomeTypeForPersistence");
    (kind.is_some() || custom.is_some()).then(String::new)
}

fn ignored_projects(root: &Path) -> Option<Vec<String>> {
    for file in [MISC, WORKSPACE] {
        let Some(text) = read(&root.join(file)) else {
            continue;
        };
        let tags = scan(&text);
        let Some(manager) = component(&tags, "MavenProjectsManager") else {
            continue;
        };
        let Some(open) = option(&tags, &inner(&tags, manager), "ignoredFiles") else {
            continue;
        };
        let paths = tags
            .iter()
            .filter(|tag| tag.name == "option" && !tag.closing && inner(&tags, open).contains(&tag.start))
            .filter_map(|tag| tag.value("value"))
            .map(|value| from_idea_path(root, &value))
            .collect();
        return Some(paths);
    }
    None
}

// ---------------------------------------------------------------------------
// Writing

fn set_home(text: &str, root: &Path, home: Option<String>) -> String {
    let text = ensure_general(text);
    let range = element_inner(&text, "MavenImportPreferences", GENERAL);
    let text = match home.as_deref() {
        Some("") | None => set_option_in(&text, &range, "customMavenHome", None),
        Some(home) => set_option_in(&text, &range, "customMavenHome", Some(&to_idea_path(root, home))),
    };
    // `None` inherits a lower layer; `Some("")` is this project choosing automatic.
    let kind = match home.as_deref() {
        Some("") if root.join("mvnw").is_file() || root.join("mvnw.cmd").is_file() => Some("WRAPPER".to_owned()),
        Some("") => Some("BUNDLED".to_owned()),
        Some(_) => Some("CUSTOM".to_owned()),
        None => None,
    };
    let range = element_inner(&text, "MavenImportPreferences", GENERAL);
    set_option_in(&text, &range, "mavenHomeTypeForPersistence", kind.as_deref())
}

fn set_general(text: &str, option: &str, value: Option<String>) -> String {
    let text = ensure_general(text);
    let range = element_inner(&text, "MavenImportPreferences", GENERAL);
    set_option_in(&text, &range, option, value.as_deref())
}

fn set_general_bool(text: &str, option: &str, value: Option<bool>) -> String {
    let text = ensure_general(text);
    let range = element_inner(&text, "MavenImportPreferences", GENERAL);
    let value = value.map(|value| value.to_string());
    set_option_in(&text, &range, option, value.as_deref())
}

fn set_importing(text: &str, option: &str, value: Option<bool>) -> String {
    let text = ensure_importing(text);
    let range = element_inner(&text, "MavenImportPreferences", IMPORTING);
    let value = value.map(|value| value.to_string());
    set_option_in(&text, &range, option, value.as_deref())
}

fn set_ignored(text: &str, root: &Path, paths: Option<Vec<String>>) -> String {
    let text = ensure_component(text, "MavenProjectsManager");
    let Some(manager) = component(&scan(&text), "MavenProjectsManager") else {
        return text;
    };
    let range = inner(&scan(&text), manager);
    let values: Option<Vec<String>> = paths.map(|paths| paths.iter().map(|path| to_idea_path(root, path)).collect());
    set_option_list(&text, &range, "ignoredFiles", values.as_deref())
}

fn set_private(root: &Path, fields: &[(String, Option<Json>)]) -> IdeResult<()> {
    let file = root.join(PRIVATE);
    let text = read(&file).unwrap_or_default();
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e| IdeError::invalid(format!("{} is not valid TOML; fix it first: {e}", file.display())))?;
    for (field, value) in fields {
        let segments = ["languages", "java", "maven", field.as_str()];
        let value = match value {
            Some(value) if !value.is_null() => Some(json_to_toml(value)?),
            _ => None,
        };
        set_in_document(&mut doc, &segments, value, false);
    }
    write(&file, &doc.to_string())
}

// ---------------------------------------------------------------------------
// IDEA path macros

fn to_idea_path(root: &Path, value: &str) -> String {
    let value = value.replace('\\', "/");
    // IDEA has a macro for the user's home; OpenIDEA's settings spell it `~`.
    if value == "~" {
        return "$USER_HOME$".to_owned();
    }
    if let Some(rest) = value.strip_prefix("~/") {
        return format!("$USER_HOME$/{rest}");
    }
    let absolute = if value.starts_with('/') || is_drive(&value) {
        normalize(&value)
    } else {
        normalize(&format!("{}/{}", slashed(root), value))
    };
    let base = normalize(&slashed(root));
    if absolute == base {
        "$PROJECT_DIR$".to_owned()
    } else if let Some(rest) = absolute.strip_prefix(&format!("{base}/")) {
        format!("$PROJECT_DIR$/{rest}")
    } else {
        absolute
    }
}

fn from_idea_path(root: &Path, value: &str) -> String {
    let base = normalize(&slashed(root));
    let expanded = value.replace("$PROJECT_DIR$", &base).replace("$USER_HOME$", "~").replace('\\', "/");
    let absolute = normalize(&expanded);
    if absolute == base {
        ".".to_owned()
    } else if let Some(rest) = absolute.strip_prefix(&format!("{base}/")) {
        rest.to_owned()
    } else {
        absolute
    }
}

fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn is_drive(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Lexically resolves `.` and `..`, keeping `/` separators and the leading `/` (or drive).
fn normalize(path: &str) -> String {
    let absolute = path.starts_with('/') || is_drive(path);
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| !last.ends_with(':')) {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            part => parts.push(part),
        }
    }
    let joined = parts.join("/");
    if is_drive(&joined) {
        joined
    } else if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

// ---------------------------------------------------------------------------
// Field values

fn string(value: &Option<Json>) -> IdeResult<Option<String>> {
    match value {
        None | Some(Json::Null) => Ok(None),
        // The empty string is this project choosing the default; `None` inherits a lower layer.
        Some(Json::String(text)) => Ok(Some(text.clone())),
        Some(other) => Err(IdeError::invalid(format!("expected a string, got {other}"))),
    }
}

fn boolean(value: &Option<Json>) -> IdeResult<Option<bool>> {
    match value {
        None | Some(Json::Null) => Ok(None),
        Some(Json::Bool(on)) => Ok(Some(*on)),
        Some(other) => Err(IdeError::invalid(format!("expected a boolean, got {other}"))),
    }
}

fn path_value(root: &Path, value: Option<String>) -> Option<String> {
    value.map(|value| if value.is_empty() { value } else { to_idea_path(root, &value) })
}

fn paths(value: &Option<Json>) -> IdeResult<Option<Vec<String>>> {
    match value {
        None | Some(Json::Null) => Ok(None),
        Some(Json::Array(items)) => items
            .iter()
            .map(|item| item.as_str().map(str::to_owned).ok_or_else(|| IdeError::invalid("expected path strings")))
            .collect::<IdeResult<Vec<_>>>()
            .map(Some),
        Some(other) => Err(IdeError::invalid(format!("expected an array of paths, got {other}"))),
    }
}

// ---------------------------------------------------------------------------
// Minimal XML scanning and editing

#[derive(Clone, Debug)]
struct Attr {
    name: String,
    value: String,
    /// Byte range of the raw (escaped) value, between the quotes.
    value_span: Range<usize>,
}

#[derive(Clone, Debug)]
struct Tag {
    name: String,
    start: usize,
    end: usize,
    closing: bool,
    self_closing: bool,
    attrs: Vec<Attr>,
}

impl Tag {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|attr| attr.name == name).map(|attr| attr.value.as_str())
    }

    fn value(&self, name: &str) -> Option<String> {
        self.attr(name).map(decode)
    }
}

/// Every element tag, skipping comments, CDATA, processing instructions and DOCTYPEs.
fn scan(text: &str) -> Vec<Tag> {
    let mut tags = Vec::new();
    let mut i = 0;
    while let Some(offset) = text[i..].find('<') {
        let start = i + offset;
        let rest = &text[start..];
        let skip = |needle: &str| rest.find(needle).map(|end| start + end + needle.len());
        if rest.starts_with("<!--") {
            i = skip("-->").unwrap_or(text.len());
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            i = skip("]]>").unwrap_or(text.len());
            continue;
        }
        if rest.starts_with("<?") || rest.starts_with("<!") {
            i = skip(">").unwrap_or(text.len());
            continue;
        }
        let Some(end) = tag_end(rest) else { break };
        let raw = &rest[1..end];
        let closing = raw.starts_with('/');
        let self_closing = raw.trim_end().ends_with('/');
        let body = raw.trim_start_matches('/').trim_end_matches('/');
        let name_end = body.find(char::is_whitespace).unwrap_or(body.len());
        let name = body[..name_end].rsplit(':').next().unwrap_or(&body[..name_end]).to_owned();
        let body_offset = start + 1 + usize::from(closing);
        tags.push(Tag {
            name,
            start,
            end: start + end + 1,
            closing,
            self_closing,
            attrs: attributes(body, name_end, body_offset),
        });
        i = start + end + 1;
    }
    tags
}

/// The `>` ending a start tag, ignoring quoted attribute values.
fn tag_end(rest: &str) -> Option<usize> {
    let mut quote = None;
    for (i, ch) in rest.char_indices().skip(1) {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(ch),
            (None, '>') => return Some(i),
            _ => {}
        }
    }
    None
}

/// Attributes of `body` (the tag between `<` and `>`), with absolute value spans.
fn attributes(body: &str, from: usize, offset: usize) -> Vec<Attr> {
    let mut attrs = Vec::new();
    let bytes = body.as_bytes();
    let mut i = from;
    while i < bytes.len() {
        while i < bytes.len() && !bytes[i].is_ascii_alphanumeric() && bytes[i] != b'_' && bytes[i] != b'-' {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-') {
            i += 1;
        }
        if i == name_start {
            break;
        }
        let name = body[name_start..i].to_owned();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || (bytes[i] != b'"' && bytes[i] != b'\'') {
            continue;
        }
        let quote = bytes[i];
        i += 1;
        let value_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        let value_end = i;
        if i < bytes.len() {
            i += 1;
        }
        attrs.push(Attr {
            name,
            value: decode(&body[value_start..value_end]),
            value_span: (offset + value_start)..(offset + value_end),
        });
    }
    attrs
}

fn decode(raw: &str) -> String {
    raw.replace("&quot;", "\"").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

fn encode(raw: &str) -> String {
    raw.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The `<component name="…">` element's opening tag index.
fn component(tags: &[Tag], name: &str) -> Option<usize> {
    tags.iter().position(|tag| tag.name == "component" && !tag.closing && tag.attr("name") == Some(name))
}

/// The closing tag index matching `open`.
fn close(tags: &[Tag], open: usize) -> Option<usize> {
    if tags[open].self_closing {
        return None;
    }
    let mut depth = 1;
    for (i, tag) in tags.iter().enumerate().skip(open + 1) {
        if tag.name != tags[open].name {
            continue;
        }
        if tag.closing {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        } else if !tag.self_closing {
            depth += 1;
        }
    }
    None
}

/// Just past the matching end tag (or the start tag when self-closing).
fn element_end(tags: &[Tag], open: usize) -> usize {
    close(tags, open).map_or(tags[open].end, |close| tags[close].end)
}

/// The content between an element's tags.
fn inner(tags: &[Tag], open: usize) -> Range<usize> {
    close(tags, open).map_or(tags[open].end..tags[open].end, |close| tags[open].end..tags[close].start)
}

/// The first `<name>` element inside `range`.
fn element(tags: &[Tag], name: &str, range: Range<usize>) -> Option<usize> {
    tags.iter().position(|tag| tag.name == name && !tag.closing && tag.start >= range.start && tag.end <= range.end)
}

/// The `<option name="…">` inside `range`.
fn option(tags: &[Tag], range: &Range<usize>, name: &str) -> Option<usize> {
    tags.iter().position(|tag| {
        tag.name == "option"
            && !tag.closing
            && tag.start >= range.start
            && tag.end <= range.end
            && tag.attr("name") == Some(name)
    })
}

/// The content of `element_name` inside component `component_name` (empty when missing).
fn element_inner(text: &str, component_name: &str, element_name: &str) -> Range<usize> {
    let tags = scan(text);
    component(&tags, component_name)
        .and_then(|open| element(&tags, element_name, inner(&tags, open)))
        .map(|open| inner(&tags, open))
        .unwrap_or_default()
}

/// Ensures `<component name="…">` exists, inserting it before `</project>`.
fn ensure_component(text: &str, name: &str) -> String {
    let tags = scan(text);
    if let Some(open) = component(&tags, name) {
        return if tags[open].self_closing { expanded(text, &tags, open) } else { text.to_owned() };
    }
    let eol = eol(text);
    insert_root(text, &format!("  <component name=\"{name}\">{eol}  </component>{eol}"), eol)
}

/// `<element />` turned into `<element>` and `</element>`, for inserting children into it.
fn expanded(text: &str, tags: &[Tag], open: usize) -> String {
    let tag = &tags[open];
    let eol = eol(text);
    let indent = indent_of(text, tag.start);
    let head = text[tag.start..tag.end].trim_end_matches("/>").trim_end();
    format!("{}{head}>{eol}{indent}</{}>{}", &text[..tag.start], tag.name, &text[tag.end..])
}

fn ensure_general(text: &str) -> String {
    ensure_nested(text, "generalSettings", GENERAL)
}

fn ensure_importing(text: &str) -> String {
    ensure_nested(text, "importingSettings", IMPORTING)
}

fn ensure_nested(text: &str, option_name: &str, element_name: &str) -> String {
    let text = ensure_component(text, "MavenImportPreferences");
    let tags = scan(&text);
    let import = component(&tags, "MavenImportPreferences").expect("just ensured");
    if let Some(open) = element(&tags, element_name, inner(&tags, import)) {
        return if tags[open].self_closing { expanded(&text, &tags, open) } else { text };
    }
    let eol = eol(&text);
    if let Some(group) = option(&tags, &inner(&tags, import), option_name) {
        let snippet = format!("<{element_name}>{eol}</{element_name}>");
        return insert_child(&text, &inner(&tags, group), &snippet, eol);
    }
    let snippet =
        format!("<option name=\"{option_name}\">{eol}  <{element_name}>{eol}  </{element_name}>{eol}</option>");
    insert_child(&text, &inner(&tags, import), &snippet, eol)
}

/// Inserts `snippet` as the first child of the element whose content is `parent`.
fn insert_child(text: &str, parent: &Range<usize>, snippet: &str, eol: &str) -> String {
    let parent_indent = indent_of(text, parent.start);
    let child_indent = format!("{parent_indent}  ");
    // Lines after the first carry their own relative indentation (nested elements).
    let indented: String = snippet
        .split('\n')
        .map(|line| if line.trim().is_empty() { String::new() } else { format!("{child_indent}{line}") })
        .collect::<Vec<_>>()
        .join(eol);
    if text[parent.clone()].trim().is_empty() {
        format!("{}{eol}{indented}{eol}{parent_indent}{}", &text[..parent.start], &text[parent.end..])
    } else {
        format!("{}{eol}{indented}{}", &text[..parent.start], &text[parent.start..])
    }
}

fn indent_of(text: &str, at: usize) -> String {
    let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    text[line_start..at].chars().take_while(|c| *c == ' ' || *c == '\t').collect()
}

fn insert_root(text: &str, block: &str, eol: &str) -> String {
    if let Some(at) = text.rfind("</project>") {
        return format!("{}{}{}", &text[..at], block, &text[at..]);
    }
    if let Some(at) = text.find("<project") {
        let Some(gt) = text[at..].find('>').map(|i| at + i) else {
            return format!("{text}{eol}{block}");
        };
        if text[at..gt].trim_end().ends_with('/') {
            let head = text[..gt].trim_end_matches('/').trim_end();
            return format!("{head}>{eol}{block}</project>{eol}");
        }
        return format!("{}{block}{}", &text[..=gt], &text[gt + 1..]);
    }
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>{eol}<project version=\"4\">{eol}{block}</project>{eol}")
}

fn empty_document() -> String {
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<project version=\"4\">\n</project>\n".to_owned()
}

fn eol(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// Sets or removes a scalar `<option name="…" value="…" />` in `parent`'s content.
fn set_option_in(text: &str, parent: &Range<usize>, name: &str, value: Option<&str>) -> String {
    let tags = scan(text);
    let Some(open) = option(&tags, parent, name) else {
        let Some(value) = value else { return text.to_owned() };
        let snippet = format!("<option name=\"{}\" value=\"{}\" />", encode(name), encode(value));
        return insert_child(text, parent, &snippet, eol(text));
    };
    let tag = &tags[open];
    let Some(value) = value else {
        let (start, end) = line_bounds(text, tag.start, element_end(&tags, open));
        return format!("{}{}", &text[..start], &text[end..]);
    };
    if let Some(attr) = tag.attrs.iter().find(|attr| attr.name == "value") {
        return format!("{}{}{}", &text[..attr.value_span.start], encode(value), &text[attr.value_span.end..]);
    }
    let close = text[tag.start..tag.end].rfind("/>").map_or(tag.end - 1, |i| tag.start + i);
    format!("{} value=\"{}\"{}", &text[..close], encode(value), &text[close..])
}

/// Sets (`Some`, even empty) or removes (`None`) a nested
/// `<option name="…"><set><option value="…" /></set></option>`.
fn set_option_list(text: &str, parent: &Range<usize>, name: &str, values: Option<&[String]>) -> String {
    let tags = scan(text);
    let eol = eol(text);
    let Some(values) = values else {
        let Some(open) = option(&tags, parent, name) else {
            return text.to_owned();
        };
        let (start, end) = line_bounds(text, tags[open].start, element_end(&tags, open));
        return format!("{}{}", &text[..start], &text[end..]);
    };
    if let Some(open) = option(&tags, parent, name) {
        let start = tags[open].start;
        let end = element_end(&tags, open);
        let indent = indent_of(text, start);
        let block: String = list_snippet(name, values, eol)
            .split('\n')
            .map(|line| format!("{indent}{line}"))
            .collect::<Vec<_>>()
            .join(eol);
        return format!("{}{}{}", &text[..start], block, &text[end..]);
    }
    insert_child(text, parent, &list_snippet(name, values, eol), eol)
}

fn list_snippet(name: &str, values: &[String], eol: &str) -> String {
    let mut block = format!("<option name=\"{name}\">{eol}  <set>{eol}");
    for value in values {
        block.push_str(&format!("    <option value=\"{}\" />{eol}", encode(value)));
    }
    block.push_str(&format!("  </set>{eol}</option>"));
    block
}

/// The whole lines the element occupies when nothing else is on them, else the element alone.
fn line_bounds(text: &str, start: usize, end: usize) -> (usize, usize) {
    let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[end..].find('\n').map_or(text.len(), |i| end + i + 1);
    let before = text[line_start..start].trim().is_empty();
    let after = text[end..line_end].trim().is_empty();
    if before && after { (line_start, line_end) } else { (start, end) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const WORKSPACE_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<project version="4">
  <component name="MavenImportPreferences">
    <option name="generalSettings">
      <MavenGeneralSettings>
        <option name="customMavenHome" value="D:/maven" />
        <option name="mavenHomeTypeForPersistence" value="CUSTOM" />
        <option name="userSettingsFile" value="D:/conf/settings.xml" />
        <option name="localRepository" value="D:/repo" />
        <option name="threads" value="2C" />
        <option name="alwaysUpdateSnapshots" value="true" />
      </MavenGeneralSettings>
    </option>
    <option name="importingSettings">
      <MavenImportingSettings>
        <option name="downloadSourcesAutomatically" value="true" />
      </MavenImportingSettings>
    </option>
  </component>
  <component name="MavenRunner">
    <option name="skipTests" value="true" />
  </component>
</project>
"#;

    const MISC_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<project version="4">
  <component name="MavenProjectsManager">
    <option name="originalFiles">
      <list>
        <option value="$PROJECT_DIR$/pom.xml" />
      </list>
    </option>
    <option name="ignoredFiles">
      <set>
        <option value="$PROJECT_DIR$/app/pom.xml" />
        <option value="D:/outside/lib/pom.xml" />
      </set>
    </option>
  </component>
</project>
"#;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    #[test]
    fn reads_idea_components_into_the_maven_layer() {
        let dir = project(&[(".idea/workspace.xml", WORKSPACE_XML), (".idea/misc.xml", MISC_XML)]);
        let layer = layer(dir.path()).unwrap();
        assert_eq!(
            layer.pointer("/languages/java/maven"),
            Some(&json!({
                "home": "D:/maven",
                "userSettings": "D:/conf/settings.xml",
                "localRepository": "D:/repo",
                "threads": "2C",
                "updateSnapshots": true,
                "downloadSources": true,
                "unlinkedProjects": ["app/pom.xml", "D:/outside/lib/pom.xml"],
            }))
        );
    }

    #[test]
    fn a_non_custom_home_clears_a_lower_layer() {
        let workspace = WORKSPACE_XML.replace("<option name=\"customMavenHome\" value=\"D:/maven\" />", "");
        let dir = project(&[(".idea/workspace.xml", &workspace)]);
        assert_eq!(layer(dir.path()).unwrap().pointer("/languages/java/maven/home"), Some(&json!("")));
    }

    #[test]
    fn writes_only_the_managed_options_and_keeps_the_rest() {
        let dir = project(&[(".idea/workspace.xml", WORKSPACE_XML)]);
        set(
            dir.path(),
            &[
                ("home".into(), Some(json!("E:/maven"))),
                ("userSettings".into(), None),
                ("updateSnapshots".into(), Some(json!(false))),
            ],
        )
        .unwrap();
        let text = std::fs::read_to_string(dir.path().join(WORKSPACE)).unwrap();
        assert!(text.contains("<option name=\"customMavenHome\" value=\"E:/maven\" />"));
        assert!(text.contains("<option name=\"mavenHomeTypeForPersistence\" value=\"CUSTOM\" />"));
        assert!(!text.contains("userSettingsFile"));
        assert!(text.contains("<option name=\"alwaysUpdateSnapshots\" value=\"false\" />"));
        // Not ours: the runner component and the local repository option stay.
        assert!(text.contains("<component name=\"MavenRunner\">"));
        assert!(text.contains("<option name=\"localRepository\" value=\"D:/repo\" />"));
        assert!(text.contains("<option name=\"downloadSourcesAutomatically\" value=\"true\" />"));
    }

    #[test]
    fn creates_the_components_in_a_document_that_has_none() {
        let dir = project(&[]);
        set(
            dir.path(),
            &[("home".into(), Some(json!("D:/maven"))), ("unlinkedProjects".into(), Some(json!(["app/pom.xml"])))],
        )
        .unwrap();
        let workspace = std::fs::read_to_string(dir.path().join(WORKSPACE)).unwrap();
        assert!(workspace.contains("<component name=\"MavenImportPreferences\">"));
        assert!(workspace.contains("<option name=\"customMavenHome\" value=\"D:/maven\" />"));
        let misc = std::fs::read_to_string(dir.path().join(MISC)).unwrap();
        assert!(misc.contains("<component name=\"MavenProjectsManager\">"));
        assert!(misc.contains("<option value=\"$PROJECT_DIR$/app/pom.xml\" />"));
        // Round-trips through the reader.
        let layer = layer(dir.path()).unwrap();
        assert_eq!(layer.pointer("/languages/java/maven/unlinkedProjects"), Some(&json!(["app/pom.xml"])));
    }

    #[test]
    fn an_explicit_empty_ignored_set_stays_and_null_removes_it() {
        let dir = project(&[(".idea/misc.xml", MISC_XML)]);
        set(dir.path(), &[("unlinkedProjects".into(), Some(json!([])))]).unwrap();
        let text = std::fs::read_to_string(dir.path().join(MISC)).unwrap();
        assert!(text.contains("<option name=\"ignoredFiles\">"));
        assert!(text.contains("originalFiles"));
        assert_eq!(layer(dir.path()).unwrap().pointer("/languages/java/maven/unlinkedProjects"), Some(&json!([])));

        set(dir.path(), &[("unlinkedProjects".into(), None)]).unwrap();
        let text = std::fs::read_to_string(dir.path().join(MISC)).unwrap();
        assert!(!text.contains("ignoredFiles"));
    }

    #[test]
    fn expands_self_closing_components_before_writing() {
        let dir = project(&[(
            ".idea/workspace.xml",
            "<project version=\"4\">\n  <component name=\"MavenImportPreferences\" />\n</project>\n",
        )]);
        set(dir.path(), &[("home".into(), Some(json!("D:/maven")))]).unwrap();
        let text = std::fs::read_to_string(dir.path().join(WORKSPACE)).unwrap();
        assert!(text.contains("<component name=\"MavenImportPreferences\">"));
        assert!(!text.contains("MavenImportPreferences\" />"));
        assert!(text.contains("<option name=\"customMavenHome\" value=\"D:/maven\" />"));
    }

    #[test]
    fn unmapped_fields_go_to_the_private_supplement() {
        let dir = project(&[]);
        set(
            dir.path(),
            &[("daemon".into(), Some(json!(true))), ("toolchains".into(), Some(json!("D:/conf/toolchains.xml")))],
        )
        .unwrap();
        let text = std::fs::read_to_string(dir.path().join(PRIVATE)).unwrap();
        assert!(text.contains("daemon = true"));
        let layer = layer(dir.path()).unwrap();
        assert_eq!(layer.pointer("/languages/java/maven/daemon"), Some(&json!(true)));
        assert_eq!(layer.pointer("/languages/java/maven/toolchains"), Some(&json!("D:/conf/toolchains.xml")));
    }

    #[test]
    fn project_paths_use_the_idea_macro() {
        let root = Path::new("C:/work/project");
        assert_eq!(to_idea_path(root, "app/pom.xml"), "$PROJECT_DIR$/app/pom.xml");
        assert_eq!(to_idea_path(root, "C:\\work\\project\\app\\pom.xml"), "$PROJECT_DIR$/app/pom.xml");
        assert_eq!(to_idea_path(root, "D:/lib/pom.xml"), "D:/lib/pom.xml");
        assert_eq!(to_idea_path(root, "~/conf/settings.xml"), "$USER_HOME$/conf/settings.xml");
        assert_eq!(from_idea_path(root, "$PROJECT_DIR$/app/pom.xml"), "app/pom.xml");
        assert_eq!(from_idea_path(root, "D:/lib/pom.xml"), "D:/lib/pom.xml");
        assert_eq!(from_idea_path(root, "D:\\lib\\pom.xml"), "D:/lib/pom.xml");
        assert_eq!(from_idea_path(root, "$USER_HOME$/conf/settings.xml"), "~/conf/settings.xml");
    }

    #[test]
    fn a_wrapper_home_writes_the_wrapper_choice() {
        let dir = project(&[("mvnw", "")]);
        set(dir.path(), &[("home".into(), Some(json!("")))]).unwrap();
        let text = std::fs::read_to_string(dir.path().join(WORKSPACE)).unwrap();
        assert!(!text.contains("customMavenHome"));
        assert!(text.contains("<option name=\"mavenHomeTypeForPersistence\" value=\"WRAPPER\" />"));
        assert_eq!(layer(dir.path()).unwrap().pointer("/languages/java/maven/home"), Some(&json!("")));
    }
}
