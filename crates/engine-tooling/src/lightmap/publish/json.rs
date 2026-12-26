//! Reads and edits the JSON files of a project as text, so that a publish leaves every byte that
//! it does not have to change as the author or the editor wrote it.
use engine_project::indirect::LightmapFormat;
use engine_project::rendering3d::{BakedLights, MeshLightmap};
use engine_project::{Asset, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::ops::Range;
use std::path::PathBuf;

type Span = Range<usize>;

fn malformed(message: impl Into<String>) -> Error {
    Error::new("project.document.malformed", message)
}

/// A syntactically valid JSON document.
#[derive(Clone, Debug)]
pub(crate) struct Document {
    text: String,
}

/// One `"key": value` of an object.
struct Member {
    key: String,
    start: usize,
    value: Span,
}

impl Document {
    pub(crate) fn parse(bytes: Vec<u8>) -> Result<Self> {
        let text = String::from_utf8(bytes).map_err(|error| malformed(error.to_string()))?;
        serde_json::from_str::<serde::de::IgnoredAny>(&text)?;
        Ok(Self { text })
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn baked_lights(&self) -> Result<Option<BakedLights>> {
        match self.value(&self.root(), "baked_lights")? {
            Some(span) => self.read(&span),
            None => Ok(None),
        }
    }

    fn root(&self) -> Span {
        let start = self.skip_space(0);
        start..self.value_end(start)
    }

    fn at(&self, index: usize) -> Option<u8> {
        self.text.as_bytes().get(index).copied()
    }

    fn slice(&self, span: &Span) -> &str {
        self.text.get(span.clone()).unwrap_or_default()
    }

    fn skip_space(&self, mut index: usize) -> usize {
        while matches!(self.at(index), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            index += 1;
        }
        index
    }

    /// The end of the string that starts at `index`.
    fn string_end(&self, mut index: usize) -> usize {
        index += 1;
        while let Some(byte) = self.at(index) {
            match byte {
                b'"' => return index + 1,
                b'\\' => index += 2,
                _ => index += 1,
            }
        }
        self.text.len()
    }

    /// The end of the value that starts at `index`. Does not recurse, so nesting is no limit.
    fn value_end(&self, start: usize) -> usize {
        let mut index = start;
        let mut depth = 0_usize;
        while let Some(byte) = self.at(index) {
            match byte {
                b'"' => {
                    index = self.string_end(index);
                    if depth == 0 {
                        return index;
                    }
                    continue;
                }
                b'{' | b'[' => depth += 1,
                b'}' | b']' if depth <= 1 => return index + depth,
                b'}' | b']' => depth -= 1,
                b',' | b' ' | b'\t' | b'\r' | b'\n' if depth == 0 => return index,
                _ => {}
            }
            index += 1;
        }
        self.text.len()
    }

    /// The members of an object. A repeated key is an error, because readers disagree about it.
    fn members(&self, object: &Span) -> Result<Vec<Member>> {
        if self.at(object.start) != Some(b'{') {
            return Err(malformed("Expected a JSON object"));
        }
        let mut members = Vec::new();
        let mut index = self.skip_space(object.start + 1);
        while self.at(index) == Some(b'"') {
            let key_end = self.string_end(index);
            let key = serde_json::from_str(self.slice(&(index..key_end)))?;
            let value_start = self.skip_space(self.skip_space(key_end) + 1);
            let value = value_start..self.value_end(value_start);
            let next = self.skip_space(value.end);
            members.push(Member {
                key,
                start: index,
                value,
            });
            index = match self.at(next) {
                Some(b',') => self.skip_space(next + 1),
                _ => next,
            };
        }
        let mut keys: Vec<&str> = members.iter().map(|member| member.key.as_str()).collect();
        keys.sort_unstable();
        if let Some(pair) = keys.windows(2).find(|pair| pair[0] == pair[1]) {
            return Err(malformed(format!("Duplicate key {:?}", pair[0])));
        }
        Ok(members)
    }

    /// The items of an array.
    fn items(&self, array: &Span) -> Result<Vec<Span>> {
        if self.at(array.start) != Some(b'[') {
            return Err(malformed("Expected a JSON array"));
        }
        let mut items = Vec::new();
        let mut index = self.skip_space(array.start + 1);
        while self.at(index).is_some_and(|byte| byte != b']') {
            let item = index..self.value_end(index);
            let next = self.skip_space(item.end);
            items.push(item);
            index = match self.at(next) {
                Some(b',') => self.skip_space(next + 1),
                _ => next,
            };
        }
        Ok(items)
    }

    /// The value of a key, or `None` when it is absent or null.
    fn value(&self, object: &Span, key: &str) -> Result<Option<Span>> {
        let members = self.members(object)?;
        Ok(members
            .into_iter()
            .find(|member| member.key == key)
            .map(|member| member.value)
            .filter(|value| self.slice(value) != "null"))
    }

    fn read<T: serde::de::DeserializeOwned>(&self, span: &Span) -> Result<T> {
        Ok(serde_json::from_str(self.slice(span))?)
    }

    /// The white space at the start of the line that holds `index`.
    fn line_indent(&self, index: usize) -> &str {
        let before = self.text.get(..index).unwrap_or_default();
        let start = before.rfind('\n').map_or(0, |newline| newline + 1);
        let line = self.text.get(start..).unwrap_or_default();
        let end = line
            .find(|character| character != ' ' && character != '\t')
            .unwrap_or(line.len());
        &line[..end]
    }

    /// The line break and indent of the children of a container whose first child starts at
    /// `first`, or `None` when they stand on one line.
    fn child_break(&self, container: &Span, first: Option<usize>) -> Option<String> {
        if let Some(first) = first {
            let gap = self.slice(&(container.start + 1..first));
            let newline = gap.rfind('\n')?;
            let carriage = if gap.contains("\r\n") { "\r" } else { "" };
            return Some(format!("{carriage}\n{}", &gap[newline + 1..]));
        }
        let before = self.text.get(..container.start).unwrap_or_default();
        before.contains('\n').then(|| {
            let carriage = if before.contains("\r\n") { "\r" } else { "" };
            let indent = self.line_indent(container.start);
            let step = if indent.contains('\t') { "\t" } else { "  " };
            format!("{carriage}\n{indent}{step}")
        })
    }
}

/// A value as text; `line_break` is the one of the container that will hold it.
fn render(value: &Value, line_break: Option<&str>) -> Result<String> {
    Ok(match line_break {
        Some(line_break) => serde_json::to_string_pretty(value)?.replace('\n', line_break),
        None => serde_json::to_string(value)?,
    })
}

/// Replacements in one document, applied in one pass. No two may overlap.
pub(crate) struct Edits<'a> {
    document: &'a Document,
    edits: Vec<(Span, String)>,
}

impl<'a> Edits<'a> {
    pub(crate) fn new(document: &'a Document) -> Self {
        Self {
            document,
            edits: Vec::new(),
        }
    }

    pub(crate) fn apply(mut self) -> Result<String> {
        self.edits.sort_by_key(|(span, _)| (span.start, span.end));
        let mut text = String::new();
        let mut end = 0;
        for (span, replacement) in &self.edits {
            let kept = self.document.text.get(end..span.start);
            text.push_str(kept.ok_or_else(|| malformed("Overlapping edits"))?);
            text.push_str(replacement);
            end = span.end;
        }
        text.push_str(self.document.text.get(end..).unwrap_or_default());
        Ok(text)
    }

    /// Adds `entry` after the last child of a container.
    fn append(
        &mut self,
        container: &Span,
        children: &[Span],
        entry: impl FnOnce(Option<&str>) -> Result<String>,
    ) -> Result<()> {
        let first = children.first().map(|child| child.start);
        let line_break = self.document.child_break(container, first);
        let entry = entry(line_break.as_deref())?;
        let lead = line_break.clone().unwrap_or_default();
        if let Some(last) = children.last() {
            self.edits
                .push((last.end..last.end, format!(",{lead}{entry}")));
            return Ok(());
        }
        // The closing bracket of a formerly empty container goes on its own line.
        let tail = line_break.map_or(String::new(), |line_break| {
            let carriage = if line_break.starts_with('\r') {
                "\r"
            } else {
                ""
            };
            let indent = self.document.line_indent(container.start);
            format!("{carriage}\n{indent}")
        });
        self.edits.push((
            container.start + 1..container.end - 1,
            format!("{lead}{entry}{tail}"),
        ));
        Ok(())
    }

    /// Removes one child of a container with its comma.
    fn cut(&mut self, container: &Span, children: &[Span], index: usize) {
        let span = match (index.checked_sub(1).and_then(|i| children.get(i)), children) {
            (Some(previous), _) => previous.end..children[index].end,
            (None, [first, second, ..]) => first.start..second.start,
            (None, _) => container.start + 1..container.end - 1,
        };
        self.edits.push((span, String::new()));
    }

    /// Sets a key. The text stays as it is when the value is equal already.
    fn set(&mut self, object: &Span, key: &str, value: &Value) -> Result<()> {
        let document = self.document;
        let members = document.members(object)?;
        let children: Vec<Span> = members.iter().map(|m| m.start..m.value.end).collect();
        let Some(member) = members.into_iter().find(|member| member.key == key) else {
            let key = serde_json::to_string(key)?;
            return self.append(object, &children, |line_break| {
                let space = if line_break.is_some() { " " } else { "" };
                Ok(format!("{key}:{space}{}", render(value, line_break)?))
            });
        };
        if document.read::<Value>(&member.value)? != *value {
            let line_break =
                document.child_break(object, children.first().map(|child| child.start));
            self.edits
                .push((member.value, render(value, line_break.as_deref())?));
        }
        Ok(())
    }

    fn remove(&mut self, object: &Span, key: &str) -> Result<()> {
        let members = self.document.members(object)?;
        let children: Vec<Span> = members.iter().map(|m| m.start..m.value.end).collect();
        if let Some(index) = members.iter().position(|member| member.key == key) {
            self.cut(object, &children, index);
        }
        Ok(())
    }

    /// Sets the `MeshLightmap` of an entity, or removes it.
    pub(crate) fn set_binding(&mut self, entity: &Entity, value: Option<&Value>) -> Result<()> {
        match value {
            Some(value) => self.set(&entity.components, "MeshLightmap", value),
            None => self.remove(&entity.components, "MeshLightmap"),
        }
    }

    /// Publishes the direct lights with their maps, or clears a previous bake.
    pub(crate) fn set_baked_lights(&mut self, lights: Option<&BakedLights>) -> Result<()> {
        let root = self.document.root();
        match lights {
            Some(lights) => self.set(&root, "baked_lights", &serde_json::to_value(lights)?),
            None => self.remove(&root, "baked_lights"),
        }
    }

    /// Points a camera at an `indirect` asset, or at none.
    pub(crate) fn set_camera(&mut self, camera: &Camera, asset: Option<&str>) -> Result<()> {
        match (&camera.lighting, asset) {
            (Some(lighting), Some(asset)) => self.set(lighting, "indirect", &json!(asset)),
            (None, Some(asset)) => {
                self.set(&camera.object, "lighting", &json!({ "indirect": asset }))
            }
            // A `lighting` that would become empty has only defaults left.
            (Some(lighting), None) => match self.document.members(lighting)?.as_slice() {
                [only] if only.key == "indirect" => self.remove(&camera.object, "lighting"),
                _ => self.remove(lighting, "indirect"),
            },
            (None, None) => Ok(()),
        }
    }
}

/// What a bake needs to know about one entity of a scene.
#[derive(Clone, Debug)]
pub(crate) struct Entity {
    pub(crate) id: String,
    pub(crate) binding: Option<Value>,
    pub(crate) camera: Option<Camera>,
    components: Span,
}

/// The `Camera3D` of an entity.
#[derive(Clone, Debug)]
pub(crate) struct Camera {
    /// The `indirect` asset that it names.
    pub(crate) asset: Option<String>,
    object: Span,
    lighting: Option<Span>,
}

/// The entities of a scene document.
pub(crate) fn entities(scene: &Document) -> Result<Vec<Entity>> {
    let list = scene
        .value(&scene.root(), "entities")?
        .ok_or_else(|| malformed("The scene has no entities"))?;
    scene
        .items(&list)?
        .iter()
        .map(|span| entity(scene, span))
        .collect()
}

/// The `scene_id` of a scene document.
pub(crate) fn scene_id(scene: &Document) -> Result<String> {
    let id = scene.value(&scene.root(), "scene_id")?;
    scene.read(&id.ok_or_else(|| malformed("The scene has no scene_id"))?)
}

fn entity(scene: &Document, span: &Span) -> Result<Entity> {
    let missing = |key: &str| malformed(format!("An entity has no {key}"));
    let id = scene.value(span, "id")?.ok_or_else(|| missing("id"))?;
    let components = scene
        .value(span, "components")?
        .ok_or_else(|| missing("components"))?;
    let binding = scene.value(&components, "MeshLightmap")?;
    let camera = scene.value(&components, "Camera3D")?;
    Ok(Entity {
        id: scene.read(&id)?,
        binding: binding.map(|span| scene.read(&span)).transpose()?,
        camera: camera.map(|span| camera_of(scene, span)).transpose()?,
        components,
    })
}

fn camera_of(scene: &Document, object: Span) -> Result<Camera> {
    let lighting = scene.value(&object, "lighting")?;
    let asset = match &lighting {
        Some(lighting) => scene.value(lighting, "indirect")?,
        None => None,
    };
    Ok(Camera {
        asset: asset.map(|span| scene.read(&span)).transpose()?,
        object,
        lighting,
    })
}

/// One form for equal bindings: defaults filled in and numbers as `f32`. `None` when the value is
/// not a valid `MeshLightmap`.
pub(crate) fn binding_key(value: &Value) -> Option<String> {
    let binding: MeshLightmap = serde_json::from_value(value.clone()).ok()?;
    binding.validate().ok()?;
    serde_json::to_string(&binding).ok()
}

/// The place in `lightmaps` that a binding names. `None` when the value is not a `MeshLightmap`.
pub(crate) fn map_index(value: &Value) -> Option<usize> {
    let binding: MeshLightmap = serde_json::from_value(value.clone()).ok()?;
    Some(binding.lightmap)
}

/// The keys of a manifest that a bake uses.
#[derive(Deserialize)]
pub(crate) struct Manifest {
    pub(crate) startup_scene: PathBuf,
    pub(crate) assets: Vec<Asset>,
}

pub(crate) fn manifest(document: &Document) -> Result<Manifest> {
    document.read(&document.root())
}

/// The manifest text with `asset` added.
pub(crate) fn add_asset(manifest: &Document, asset: &Asset) -> Result<String> {
    let assets = asset_list(manifest)?;
    let children = manifest.items(&assets)?;
    let mut edits = Edits::new(manifest);
    edits.append(&assets, &children, |line_break| {
        render(&serde_json::to_value(asset)?, line_break)
    })?;
    edits.apply()
}

/// The manifest text without the asset at `index`.
pub(crate) fn remove_asset(manifest: &Document, index: usize) -> Result<String> {
    let assets = asset_list(manifest)?;
    let children = manifest.items(&assets)?;
    let mut edits = Edits::new(manifest);
    if index < children.len() {
        edits.cut(&assets, &children, index);
    }
    edits.apply()
}

fn asset_list(manifest: &Document) -> Result<Span> {
    manifest
        .value(&manifest.root(), "assets")?
        .ok_or_else(|| malformed("The manifest has no assets"))
}

/// One entry of the `lightmaps` of an `indirect` descriptor.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct MapEntry {
    pub(crate) size: [u32; 2],
    pub(crate) path: String,
    /// Absent in the text when it is the default, as in the bakes of earlier versions.
    #[serde(default, skip_serializing_if = "is_default_format")]
    pub(crate) format: LightmapFormat,
}

fn is_default_format(format: &LightmapFormat) -> bool {
    *format == LightmapFormat::default()
}

/// An `indirect` descriptor, as far as a bake reads it.
#[derive(Clone, Debug)]
pub(crate) struct Descriptor {
    pub(crate) document: Document,
    /// The `lightmaps` as written; `None` when the key is absent.
    pub(crate) lightmaps: Option<Value>,
    pub(crate) maps: Vec<MapEntry>,
    /// Whether it holds nothing but a version and lightmaps.
    pub(crate) only_maps: bool,
    /// Whether it still loads without lightmaps.
    pub(crate) has_probes: bool,
}

impl Descriptor {
    pub(crate) fn parse(bytes: Vec<u8>) -> Result<Self> {
        let document = Document::parse(bytes)?;
        let root = document.root();
        let mut only_maps = true;
        for member in document.members(&root)? {
            match member.key.as_str() {
                "version" | "lightmaps" => {}
                "environments" | "global" | "probes" => only_maps = false,
                key => return Err(malformed(format!("Unknown descriptor key {key:?}"))),
            }
        }
        let version = document.value(&root, "version")?;
        if version.is_none_or(|span| document.slice(&span) != "1") {
            return Err(malformed("An indirect descriptor needs version 1"));
        }
        let lightmaps = document.value(&root, "lightmaps")?;
        let probes = match document.value(&root, "probes")? {
            Some(probes) => document.items(&probes)?.len(),
            None => 0,
        };
        Ok(Self {
            maps: match &lightmaps {
                Some(span) => document.read(span)?,
                None => Vec::new(),
            },
            lightmaps: lightmaps.map(|span| document.read(&span)).transpose()?,
            only_maps,
            has_probes: probes > 0 || document.value(&root, "global")?.is_some(),
            document,
        })
    }

    /// The text with other `lightmaps`; `None` removes the key.
    pub(crate) fn with_lightmaps(&self, lightmaps: Option<&Value>) -> Result<String> {
        let mut edits = Edits::new(&self.document);
        let root = self.document.root();
        match lightmaps {
            Some(value) => edits.set(&root, "lightmaps", value)?,
            None => edits.remove(&root, "lightmaps")?,
        }
        edits.apply()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(text: &str) -> Document {
        Document::parse(text.as_bytes().to_vec()).unwrap()
    }

    #[test]
    fn an_edit_keeps_every_other_byte() {
        let text = "{\r\n\t\"b\": 1.50,  \"entities\": [ {\"id\":\"a\\\"}\", \"components\":\r\n\t{ } } ]\r\n}\r\n";
        let scene = document(text);
        let entity = entities(&scene).unwrap().remove(0);
        assert_eq!(entity.id, "a\"}");
        let mut edits = Edits::new(&scene);
        edits
            .set_binding(&entity, Some(&json!({"lightmap": 1})))
            .unwrap();
        let edited = edits.apply().unwrap();
        assert!(
            edited.starts_with("{\r\n\t\"b\": 1.50,  \"entities\": [ {\"id\":\"a\\\"}\", "),
            "{edited}"
        );
        assert!(edited.ends_with(" } ]\r\n}\r\n"), "{edited}");
        let edited = document(&edited);
        let entity = entities(&edited).unwrap().remove(0);
        assert_eq!(entity.binding, Some(json!({"lightmap": 1})));
        let mut edits = Edits::new(&edited);
        edits.set_binding(&entity, None).unwrap();
        let restored: Value = serde_json::from_str(&edits.apply().unwrap()).unwrap();
        assert_eq!(restored, serde_json::from_str::<Value>(text).unwrap());
    }

    #[test]
    fn setting_and_removing_again_gives_the_same_text() {
        for text in [
            r#"{"entities":[{"id":"c","components":{"Camera3D":{},"MeshRenderer":{"mesh":"m"}}}]}"#,
            "{\n  \"entities\": [\n    {\n      \"id\": \"c\",\n      \"components\": {\n        \"Transform\": {},\n        \"Camera3D\": {\n          \"active\": true\n        }\n      }\n    }\n  ]\n}\n",
        ] {
            let scene = document(text);
            let entity = entities(&scene).unwrap().remove(0);
            let mut edits = Edits::new(&scene);
            edits
                .set_binding(&entity, Some(&json!({"lightmap": 0, "scale": [0.5, 1.0]})))
                .unwrap();
            edits
                .set_camera(entity.camera.as_ref().unwrap(), Some("gi"))
                .unwrap();
            let baked = document(&edits.apply().unwrap());
            let entity = entities(&baked).unwrap().remove(0);
            let camera = entity.camera.clone().unwrap();
            assert_eq!(camera.asset.as_deref(), Some("gi"));
            let mut edits = Edits::new(&baked);
            edits.set_binding(&entity, None).unwrap();
            edits.set_camera(&camera, None).unwrap();
            assert_eq!(edits.apply().unwrap(), text);
        }
    }

    #[test]
    fn the_first_middle_and_last_member_can_be_removed() {
        for (key, expected) in [
            ("a", r#"{"b":2,"c":[3]}"#),
            ("b", r#"{"a":1,"c":[3]}"#),
            ("c", r#"{"a":1,"b":2}"#),
            ("d", r#"{"a":1,"b":2,"c":[3]}"#),
        ] {
            let object = document(r#"{"a":1,"b":2,"c":[3]}"#);
            let mut edits = Edits::new(&object);
            edits.remove(&object.root(), key).unwrap();
            assert_eq!(edits.apply().unwrap(), expected);
        }
    }

    #[test]
    fn assets_are_added_and_removed_in_place() {
        let asset = Asset {
            id: "x".into(),
            path: "x.json".into(),
            kind: "indirect".into(),
        };
        for text in [
            r#"{"startup_scene":"s","assets":[]}"#,
            "{\n \"assets\": [\n  {\"id\":\"a\",\"path\":\"a\",\"kind\":\"mesh\"}\n ],\n \"startup_scene\": \"s\"\n}",
        ] {
            let before = document(text);
            let count = manifest(&before).unwrap().assets.len();
            let after = document(&add_asset(&before, &asset).unwrap());
            assert_eq!(manifest(&after).unwrap().assets.last(), Some(&asset));
            assert_eq!(remove_asset(&after, count).unwrap(), text);
        }
    }

    #[test]
    fn hostile_text_is_an_error_and_never_a_panic() {
        for bytes in [
            &b""[..],
            b"\xff",
            b"{",
            b"{\"a\":1} x",
            b"\xef\xbb\xbf{}",
            b"{\"a\\",
        ] {
            assert!(Document::parse(bytes.to_vec()).is_err());
        }
        for text in [
            "[]",
            "1",
            "\"x\"",
            r#"{"entities":{}}"#,
            r#"{"entities":[1]}"#,
            r#"{"entities":[{"id":1,"components":{}}]}"#,
            r#"{"entities":[{"id":"a","components":[]}]}"#,
            r#"{"entities":[{"id":"a","id":"b","components":{}}]}"#,
            r#"{"entities":[],"\u0065ntities":[]}"#,
        ] {
            assert!(entities(&document(text)).is_err(), "{text}");
        }
        // Far deeper than a recursive reader could go.
        let deep = format!(
            "{{\"x\":{}{},\"entities\":[]}}",
            "[".repeat(200_000),
            "]".repeat(200_000)
        );
        assert!(entities(&document(&deep)).unwrap().is_empty());
    }

    #[test]
    fn equal_bindings_have_one_form() {
        let short = json!({"lightmap": 0, "scale": [0.1, 1]});
        let long = json!({"version": 1, "lightmap": 0, "scale": [f64::from(0.1_f32), 1.0],
            "offset": [0, 0], "mode": "replace"});
        assert!(binding_key(&short).is_some());
        assert_eq!(binding_key(&short), binding_key(&long));
        assert_eq!(binding_key(&json!({"scale": [0, 1]})), None);
    }

    #[test]
    fn a_descriptor_with_another_shape_is_refused() {
        for text in [
            r#"{"schema":1,"assets":[]}"#,
            r#"{"lightmaps":[]}"#,
            r#"{"version":2}"#,
            r#"{"version":1,"lightmaps":{}}"#,
            r#"{"version":1,"lightmaps":[{"size":[1,1],"path":"x","more":1}]}"#,
            r#"{"version":1,"lightmaps":[{"size":[1,1],"path":"x","format":"rgba8"}]}"#,
        ] {
            assert!(
                Descriptor::parse(text.as_bytes().to_vec()).is_err(),
                "{text}"
            );
        }
    }
}
