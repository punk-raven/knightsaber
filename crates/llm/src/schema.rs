use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde_json::Value;

/// Strict structured output requires every property to be listed as required and no open objects. It
/// refuses the defaults of properties that only stored answers can lack.
pub fn strict_schema<T: JsonSchema>() -> Value {
    let settings = SchemaSettings::draft2020_12().with(|settings| {
        settings.inline_subschemas = true;
        settings.meta_schema = None;
    });
    let mut schema = settings
        .into_generator()
        .into_root_schema_for::<T>()
        .to_value();
    tighten(&mut schema);
    schema
}

fn tighten(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if let Some(Value::Object(properties)) = map.get_mut("properties") {
                let schemas = properties.values_mut().filter_map(Value::as_object_mut);
                schemas.for_each(|schema| drop(schema.remove("default")));
                let names = properties.keys().cloned().map(Value::String).collect();
                map.insert("required".into(), Value::Array(names));
                map.insert("additionalProperties".into(), Value::Bool(false));
            }
            if map.get("format").is_some_and(Value::is_string) {
                map.remove("format");
                map.remove("minimum");
                map.remove("maximum");
            }
            map.values_mut().for_each(tighten);
        }
        Value::Array(items) => items.iter_mut().for_each(tighten),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use serde_json::json;

    use super::*;

    #[derive(Deserialize, JsonSchema)]
    #[expect(dead_code, reason = "only the schema is used")]
    struct Item {
        line: u32,
        #[serde(default)]
        note: Option<String>,
        #[serde(default)]
        default: String,
    }

    #[derive(JsonSchema)]
    #[expect(dead_code, reason = "only the schema is used")]
    struct Output {
        items: Vec<Item>,
    }

    #[test]
    fn optional_fields_become_required_and_nullable() {
        let schema = strict_schema::<Output>();
        let item = &schema["properties"]["items"]["items"];
        let mut required: Vec<_> = item["required"].as_array().unwrap().clone();
        required.sort_by_key(|name| name.to_string());
        assert_eq!(required, ["default", "line", "note"]);
        assert_eq!(item["properties"]["default"], json!({"type": "string"}));
        assert!(item["properties"]["note"].get("default").is_none());
        assert_eq!(item["additionalProperties"], false);
        assert_eq!(item["properties"]["note"]["type"][1], "null");
        assert!(item["properties"]["line"].get("format").is_none());
    }
}
