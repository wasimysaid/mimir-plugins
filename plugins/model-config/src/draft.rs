use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub const EFFORTS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Field {
    Catalog,
    Context,
    Output,
    Image,
    Reasoning,
    Tools,
    Toggle,
    Options,
    Effort(usize),
}

impl Field {
    pub fn id(self) -> String {
        match self {
            Self::Toggle => "reasoning-toggle".into(),
            Self::Effort(index) => format!("effort-{}", EFFORTS[index]),
            _ => self.path().trim_start_matches('/').replace('/', "-"),
        }
    }

    pub fn path(self) -> String {
        match self {
            Self::Catalog => "/catalogModel".into(),
            Self::Context => "/limit/context".into(),
            Self::Output => "/limit/output".into(),
            Self::Image => "/input".into(),
            Self::Reasoning => "/reasoning".into(),
            Self::Tools => "/toolCall".into(),
            Self::Toggle | Self::Options => "/reasoningOptions".into(),
            Self::Effort(index) => format!("/thinkingLevelMap/{}", EFFORTS[index]),
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::all().into_iter().find(|field| field.id() == id)
    }

    pub fn all() -> Vec<Self> {
        let mut fields = vec![
            Self::Catalog,
            Self::Context,
            Self::Output,
            Self::Image,
            Self::Reasoning,
            Self::Tools,
            Self::Toggle,
            Self::Options,
        ];
        fields.extend((0..EFFORTS.len()).map(Self::Effort));
        fields
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SavePlan {
    pub patch: Value,
    pub remove: Vec<String>,
}

impl SavePlan {
    pub fn is_empty(&self) -> bool {
        self.patch.as_object().is_some_and(Map::is_empty) && self.remove.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct Draft {
    pub effective: Value,
    pub overrides: Value,
    edits: BTreeMap<Field, String>,
}

impl Draft {
    pub fn new(effective: Value, overrides: Value) -> Self {
        Self {
            effective,
            overrides,
            edits: BTreeMap::new(),
        }
    }

    pub fn edit(&mut self, field: Field, value: String) {
        let value = if field == Field::Toggle {
            if value.is_empty() || value == "inherit" {
                String::new()
            } else {
                let current = self.value(Field::Options);
                let options = serde_json::from_str::<Value>(&current)
                    .ok()
                    .filter(Value::is_array)
                    .unwrap_or_else(|| {
                        self.effective
                            .get("reasoningOptions")
                            .cloned()
                            .unwrap_or_else(|| json!([]))
                    });
                let mut options = options.as_array().cloned().unwrap_or_default();
                options
                    .retain(|option| option.get("type").and_then(Value::as_str) != Some("toggle"));
                if value == "yes" {
                    options.push(json!({"type": "toggle"}));
                }
                Value::Array(options).to_string()
            }
        } else {
            value
        };
        let original = if field == Field::Toggle {
            self.edits.remove(&Field::Options);
            self.original(Field::Options)
        } else {
            if field == Field::Options {
                self.edits.remove(&Field::Toggle);
            }
            self.original(field)
        };
        if original == value {
            self.edits.remove(&field);
        } else {
            self.edits.insert(field, value);
        }
    }

    pub fn value(&self, field: Field) -> String {
        if field == Field::Toggle {
            let options = self.value(Field::Options);
            return if options.is_empty() {
                String::new()
            } else {
                toggle_label(serde_json::from_str::<Value>(&options).ok().as_ref())
            };
        }
        self.edits
            .get(&field)
            .or_else(|| {
                if field == Field::Options {
                    self.edits.get(&Field::Toggle)
                } else {
                    None
                }
            })
            .cloned()
            .unwrap_or_else(|| self.original(field))
    }

    pub fn effective_label(&self, field: Field) -> String {
        if field == Field::Toggle {
            return toggle_label(self.effective.get("reasoningOptions"));
        }
        let Some(value) = self.effective.pointer(&field.path()) else {
            return "unknown".into();
        };
        match field {
            Field::Image => if has_image(value) { "yes" } else { "no" }.into(),
            Field::Reasoning | Field::Tools => if value.as_bool() == Some(true) {
                "yes"
            } else {
                "no"
            }
            .into(),
            Field::Effort(_) => format_mapping(value),
            _ => format_value(value),
        }
    }

    pub fn dirty(&self) -> bool {
        !self.edits.is_empty()
    }

    pub fn reset(&mut self) {
        self.edits.clear();
        for field in Field::all() {
            if field != Field::Toggle && self.overrides.pointer(&field.path()).is_some() {
                self.edits.insert(field, String::new());
            }
        }
        if self.overrides.get("thinkingLevelMap").is_some() {
            for index in 0..EFFORTS.len() {
                self.edits.insert(Field::Effort(index), String::new());
            }
        }
    }

    pub fn plan(&self) -> Result<SavePlan, String> {
        let mut changes = json!({});
        let creates_map = !self
            .overrides
            .as_object()
            .is_some_and(|model| model.contains_key("thinkingLevelMap"))
            && self.edits.iter().any(|(field, value)| {
                !value.trim().is_empty()
                    && value.trim() != "inherit"
                    && matches!(field, Field::Toggle | Field::Effort(_))
            });
        if creates_map
            && let Some(mapping) = self
                .effective
                .get("thinkingLevelMap")
                .filter(|value| value.is_object())
        {
            changes["thinkingLevelMap"] = mapping.clone();
        }
        let mut remove = Vec::new();
        for (&field, text) in &self.edits {
            let text = text.trim();
            let path = field.path();
            if text.is_empty() || (matches!(field, Field::Effort(_)) && text == "inherit") {
                remove.push(path);
                continue;
            }
            let value = match field {
                Field::Catalog => Value::String(text.into()),
                Field::Context | Field::Output => {
                    let tokens = text
                        .parse::<u64>()
                        .map_err(|_| format!("{path} must be a positive token count"))?;
                    if tokens == 0 {
                        return Err(format!("{path} must be a positive token count"));
                    }
                    json!(tokens)
                }
                Field::Image => {
                    let enabled = parse_bool(text)?;
                    let mut input = self
                        .overrides
                        .get("input")
                        .or_else(|| self.effective.get("input"))
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_else(|| vec![json!("text")]);
                    input.retain(|entry| entry.as_str() != Some("image"));
                    if enabled {
                        input.push(json!("image"));
                    }
                    Value::Array(input)
                }
                Field::Reasoning | Field::Tools => json!(parse_bool(text)?),
                Field::Toggle | Field::Options => {
                    let options: Value = serde_json::from_str(text)
                        .map_err(|error| format!("Reasoning options JSON: {error}"))?;
                    if !options
                        .as_array()
                        .is_some_and(|items| items.iter().all(Value::is_object))
                    {
                        return Err("Reasoning options must be a JSON array of objects".into());
                    }
                    options
                }
                Field::Effort(_) => parse_mapping(text)?,
            };
            insert_path(&mut changes, &path, value);
        }
        let all_efforts_removed = (0..EFFORTS.len()).all(|index| {
            self.edits
                .get(&Field::Effort(index))
                .is_some_and(|text| text.trim().is_empty() || text.trim() == "inherit")
        });
        if all_efforts_removed && self.overrides.get("thinkingLevelMap").is_some() {
            remove.retain(|path| !path.starts_with("/thinkingLevelMap/"));
            remove.push("/thinkingLevelMap".into());
        }
        remove.sort();
        remove.dedup();
        Ok(SavePlan {
            patch: changes,
            remove,
        })
    }

    fn original(&self, field: Field) -> String {
        if field == Field::Toggle {
            return self
                .overrides
                .get("reasoningOptions")
                .map(|value| toggle_label(Some(value)))
                .unwrap_or_default();
        }
        let Some(value) = self.overrides.pointer(&field.path()) else {
            return String::new();
        };
        match field {
            Field::Image => if has_image(value) { "yes" } else { "no" }.into(),
            Field::Reasoning | Field::Tools => if value.as_bool() == Some(true) {
                "yes"
            } else {
                "no"
            }
            .into(),
            Field::Effort(_) => format_mapping(value),
            Field::Options => value.to_string(),
            _ => format_value(value),
        }
    }
}

fn has_image(value: &Value) -> bool {
    value
        .as_array()
        .is_some_and(|input| input.iter().any(|entry| entry.as_str() == Some("image")))
}

fn toggle_label(value: Option<&Value>) -> String {
    if value.and_then(Value::as_array).is_some_and(|items| {
        items
            .iter()
            .any(|item| item.get("type").and_then(Value::as_str) == Some("toggle"))
    }) {
        "yes"
    } else {
        "no"
    }
    .into()
}

fn parse_bool(text: &str) -> Result<bool, String> {
    match text {
        "yes" => Ok(true),
        "no" => Ok(false),
        _ => Err("Choose Inherit, Yes or No".into()),
    }
}

fn format_value(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

fn format_mapping(value: &Value) -> String {
    match value {
        Value::Null => "disabled".into(),
        Value::Number(number) => format!("number:{number}"),
        Value::Object(object) if object.contains_key("budgetTokens") => {
            format!("budget:{}", object["budgetTokens"])
        }
        Value::String(label)
            if label == "disabled"
                || label == "inherit"
                || label.starts_with("number:")
                || label.starts_with("budget:")
                || label.starts_with('"') =>
        {
            value.to_string()
        }
        _ => format_value(value),
    }
}

fn parse_mapping(text: &str) -> Result<Value, String> {
    if text == "disabled" {
        return Ok(Value::Null);
    }
    if let Some(number) = text.strip_prefix("number:") {
        let number: Value = serde_json::from_str(number)
            .map_err(|_| "Numeric effort must be a JSON number".to_string())?;
        if !number.is_number() {
            return Err("Numeric effort must be a JSON number".into());
        }
        return Ok(number);
    }
    if let Some(budget) = text.strip_prefix("budget:") {
        let tokens = budget
            .parse::<u32>()
            .map_err(|_| "Budget must be a token count fitting u32".to_string())?;
        return Ok(json!({"budgetTokens": tokens}));
    }
    if text.starts_with('"') {
        let label: String =
            serde_json::from_str(text).map_err(|error| format!("Quoted effort label: {error}"))?;
        if label.trim().is_empty() {
            return Err("Effort label must not be empty".into());
        }
        return Ok(Value::String(label));
    }
    Ok(Value::String(text.into()))
}

fn insert_path(root: &mut Value, path: &str, value: Value) {
    let parts: Vec<_> = path.trim_start_matches('/').split('/').collect();
    let mut object = root.as_object_mut().expect("patch is an object");
    for part in &parts[..parts.len() - 1] {
        object = object
            .entry((*part).to_string())
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .expect("field paths do not overlap");
    }
    object.insert(parts[parts.len() - 1].into(), value);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft() -> Draft {
        Draft::new(
            json!({"limit":{"context":64000,"output":4096},"input":["text","audio","image"],"reasoning":true,"toolCall":true,"thinkingLevelMap":{"low":1,"high":{"budgetTokens":8192}}}),
            json!({"name":"Personal","api":"openai-chat-completions","apiModel":"wire-id","headers":{"X-Test":"keep"},"bodyParams":{"custom":true},"limit":{"output":4096},"thinkingLevelMap":{"low":1,"high":{"budgetTokens":8192}}}),
        )
    }

    #[test]
    fn control_ids_round_trip_every_editable_field() {
        for field in Field::all() {
            assert_eq!(Field::from_id(&field.id()), Some(field));
        }
        assert_eq!(Field::from_id("not-a-model-field"), None);
    }

    #[test]
    fn untouched_save_and_cancel_write_nothing() {
        let original = draft();
        assert_eq!(
            original.plan().unwrap(),
            SavePlan {
                patch: json!({}),
                remove: vec![]
            }
        );
        let mut cancelled = original.clone();
        cancelled.edit(Field::Context, "128000".into());
        drop(cancelled);
        assert_eq!(original.plan().unwrap().patch, json!({}));
    }

    #[test]
    fn save_only_touched_field() {
        let mut draft = draft();
        draft.edit(Field::Context, "128000".into());
        assert_eq!(
            draft.plan().unwrap(),
            SavePlan {
                patch: json!({"limit":{"context":128_000}}),
                remove: vec![]
            }
        );
    }

    #[test]
    fn revert_edit_clears_dirty_state() {
        let mut draft = draft();
        draft.edit(Field::Output, "8000".into());
        draft.edit(Field::Output, "4096".into());
        assert!(!draft.dirty());
        assert!(draft.plan().unwrap().is_empty());
    }

    #[test]
    fn image_preserves_other_modalities_and_missing_differs_from_text_only() {
        let mut draft = draft();
        draft.edit(Field::Image, "no".into());
        assert_eq!(
            draft.plan().unwrap().patch,
            json!({"input":["text","audio"]})
        );
        let absent = Draft::new(json!({}), json!({}));
        assert_eq!(absent.effective_label(Field::Image), "unknown");
        let text = Draft::new(json!({"input":["text"]}), json!({}));
        assert_eq!(text.effective_label(Field::Image), "no");
    }

    #[test]
    fn image_edit_preserves_modalities_from_explicit_override() {
        let mut draft = Draft::new(
            json!({"input":["text","image"]}),
            json!({"input":["text","audio","image","video"]}),
        );
        draft.edit(Field::Image, "no".into());
        assert_eq!(
            draft.plan().unwrap().patch,
            json!({"input":["text","audio","video"]})
        );
    }

    #[test]
    fn image_enable_retains_audio() {
        let mut draft = Draft::new(json!({"input":["text","audio"]}), json!({}));
        draft.edit(Field::Image, "yes".into());
        assert_eq!(
            draft.plan().unwrap().patch,
            json!({"input":["text","audio","image"]})
        );
    }

    #[test]
    fn numeric_and_budget_efforts_keep_json_types() {
        let mut draft = draft();
        assert_eq!(draft.value(Field::Effort(2)), "number:1");
        assert_eq!(draft.value(Field::Effort(4)), "budget:8192");
        draft.edit(Field::Effort(2), "number:2.5".into());
        draft.edit(Field::Effort(4), "budget:16384".into());
        draft.edit(Field::Effort(5), "disabled".into());
        assert_eq!(
            draft.plan().unwrap(),
            SavePlan {
                patch: json!({"thinkingLevelMap":{"low":2.5,"high":{"budgetTokens":16384},"xhigh":null}}),
                remove: vec![]
            }
        );
    }

    #[test]
    fn inherit_removes_only_selected_override() {
        let mut draft = draft();
        draft.edit(Field::Output, String::new());
        draft.edit(Field::Effort(2), String::new());
        assert_eq!(
            draft.plan().unwrap(),
            SavePlan {
                patch: json!({}),
                remove: vec!["/limit/output".into(), "/thinkingLevelMap/low".into()]
            }
        );
    }

    #[test]
    fn reset_is_staged_and_preserves_identity_transport_and_custom_fields() {
        let mut draft = draft();
        draft.edit(Field::Context, "128000".into());
        draft.reset();
        assert_eq!(
            draft.plan().unwrap(),
            SavePlan {
                patch: json!({}),
                remove: vec!["/limit/output".into(), "/thinkingLevelMap".into()]
            }
        );
        assert_eq!(draft.overrides["apiModel"], "wire-id");
        assert_eq!(draft.overrides["bodyParams"], json!({"custom":true}));
        assert_eq!(draft.overrides["headers"], json!({"X-Test":"keep"}));
        assert_eq!(draft.overrides["name"], "Personal");
    }

    #[test]
    fn reasoning_capability_does_not_invent_efforts() {
        let mut draft = Draft::new(json!({"reasoning":false}), json!({}));
        draft.edit(Field::Reasoning, "yes".into());
        assert_eq!(draft.plan().unwrap().patch, json!({"reasoning":true}));
    }

    fn host_shaped_draft(toggle: bool) -> Draft {
        Draft::new(
            json!({
                "reasoning":true,
                "reasoningOptions":if toggle { json!([{"type":"toggle"}]) } else { json!([]) },
                "thinkingLevelMap":{"low":1,"medium":{"budgetTokens":4096},"high":"high"}
            }),
            json!({}),
        )
    }

    #[test]
    fn toggle_only_edits_preserve_separate_effective_map() {
        for (toggle, selection, options) in [
            (true, "no", json!([])),
            (false, "yes", json!([{"type":"toggle"}])),
        ] {
            let mut draft = host_shaped_draft(toggle);
            draft.edit(Field::Toggle, selection.into());
            assert_eq!(
                draft.plan().unwrap(),
                SavePlan {
                    patch: json!({"reasoningOptions":options,"thinkingLevelMap":{"low":1,"medium":{"budgetTokens":4096},"high":"high"}}),
                    remove: vec![],
                }
            );
        }
    }

    #[test]
    fn first_explicit_effort_map_preserves_inherited_siblings_and_types() {
        let mut draft = host_shaped_draft(true);
        draft.edit(Field::Effort(4), "custom".into());
        assert_eq!(
            draft.plan().unwrap(),
            SavePlan {
                patch: json!({"thinkingLevelMap":{"low":1,"medium":{"budgetTokens":4096},"high":"custom"}}),
                remove: vec![],
            }
        );
    }

    #[test]
    fn explicit_options_replacement_can_clear_inherited_controls() {
        let mut draft = host_shaped_draft(true);
        draft.edit(Field::Options, "[]".into());
        assert_eq!(
            draft.plan().unwrap(),
            SavePlan {
                patch: json!({"reasoningOptions":[]}),
                remove: vec![]
            }
        );
    }

    #[test]
    fn raw_options_replacement_supersedes_toggle_preservation() {
        let mut draft = host_shaped_draft(false);
        draft.edit(Field::Toggle, "yes".into());
        draft.edit(Field::Options, "[]".into());
        assert_eq!(
            draft.plan().unwrap(),
            SavePlan {
                patch: json!({"reasoningOptions":[]}),
                remove: vec![]
            }
        );
    }

    #[test]
    fn toggle_and_effort_edits_leave_existing_explicit_map_siblings_untouched() {
        let mut draft = draft();
        draft.edit(Field::Toggle, "yes".into());
        draft.edit(Field::Effort(4), "custom".into());
        assert_eq!(
            draft.plan().unwrap(),
            SavePlan {
                patch: json!({"reasoningOptions":[{"type":"toggle"}],"thinkingLevelMap":{"high":"custom"}}),
                remove: vec![]
            }
        );
        assert_eq!(draft.overrides["thinkingLevelMap"]["low"], json!(1));
    }

    #[test]
    fn toggle_preserves_other_advertised_options() {
        let mut draft = Draft::new(
            json!({"reasoningOptions":[{"type":"effort","values":["low","high"]},{"type":"custom","values":[1]}]}),
            json!({}),
        );
        draft.edit(Field::Toggle, "yes".into());
        assert_eq!(
            draft.plan().unwrap().patch,
            json!({"reasoningOptions":[{"type":"effort","values":["low","high"]},{"type":"custom","values":[1]},{"type":"toggle"}]})
        );
    }

    #[test]
    fn options_and_toggle_have_one_authoritative_edit() {
        let mut draft = draft();
        draft.edit(Field::Options, "[{\"type\":\"toggle\"}]".into());
        assert_eq!(draft.value(Field::Toggle), "yes");
        draft.edit(Field::Toggle, "no".into());
        assert_eq!(draft.value(Field::Toggle), "no");
        assert_eq!(draft.value(Field::Options), "[]");
        assert_eq!(draft.plan().unwrap().patch, json!({"reasoningOptions":[]}));
    }

    #[test]
    fn literal_disabled_label_is_not_null() {
        let mut draft = draft();
        draft.edit(Field::Effort(0), "\"disabled\"".into());
        assert_eq!(
            draft.plan().unwrap().patch,
            json!({"thinkingLevelMap":{"off":"disabled"}})
        );
    }

    #[test]
    fn invalid_limits_budgets_and_options_keep_plan_from_saving() {
        for (field, value) in [
            (Field::Context, "-1"),
            (Field::Output, "0"),
            (Field::Effort(4), "budget:4294967296"),
            (Field::Effort(2), "number:\"2\""),
            (Field::Options, "{}"),
        ] {
            let mut draft = draft();
            draft.edit(field, value.into());
            assert!(draft.plan().is_err(), "{value}");
        }
    }
}
