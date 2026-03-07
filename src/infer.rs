use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use crate::ast::{ObjectField, ObjectShape, PrimitiveType, ShapeExpr, TaggedEnumShape};

const PREFERRED_TAG_FIELDS: &[&str] = &["kind", "type", "tag", "variant"];

pub fn infer_shape_from_values(values: &[Value]) -> ShapeExpr {
    infer_shape_from_slice(values)
}

pub fn render_shape_module(root_name: &str, shape: &ShapeExpr) -> String {
    format!("shape {} = {}\n", sanitize_type_name(root_name), render_shape_expr(shape, 0))
}

fn infer_shape_from_slice(values: &[Value]) -> ShapeExpr {
    if values.is_empty() {
        return ShapeExpr::Primitive(PrimitiveType::Any);
    }

    let non_null: Vec<&Value> = values.iter().filter(|value| !value.is_null()).collect();
    if non_null.is_empty() {
        return ShapeExpr::Primitive(PrimitiveType::Null);
    }

    if non_null.len() != values.len() {
        return ShapeExpr::Optional(Box::new(infer_shape_from_refs(&non_null)));
    }

    infer_shape_from_refs(&non_null)
}

fn infer_shape_from_refs(values: &[&Value]) -> ShapeExpr {
    if values.iter().all(|value| value.is_boolean()) {
        return ShapeExpr::Primitive(PrimitiveType::Bool);
    }

    if values.iter().all(|value| value.is_string()) {
        return ShapeExpr::Primitive(PrimitiveType::String);
    }

    if values.iter().all(|value| value.is_number()) {
        return infer_number_shape(values);
    }

    if values.iter().all(|value| value.is_array()) {
        return infer_list_shape(values);
    }

    if values.iter().all(|value| value.is_object()) {
        return infer_object_or_enum_shape(values);
    }

    ShapeExpr::Primitive(PrimitiveType::Any)
}

fn infer_number_shape(values: &[&Value]) -> ShapeExpr {
    if values
        .iter()
        .all(|value| value.as_i64().is_some() || value.as_u64().is_some())
    {
        ShapeExpr::Primitive(PrimitiveType::Int)
    } else {
        ShapeExpr::Primitive(PrimitiveType::F64)
    }
}

fn infer_list_shape(values: &[&Value]) -> ShapeExpr {
    let mut items = Vec::new();
    for value in values {
        if let Some(array) = value.as_array() {
            items.extend(array.iter().cloned());
        }
    }

    if items.is_empty() {
        ShapeExpr::List(Box::new(ShapeExpr::Primitive(PrimitiveType::Any)))
    } else {
        ShapeExpr::List(Box::new(infer_shape_from_slice(&items)))
    }
}

fn infer_object_or_enum_shape(values: &[&Value]) -> ShapeExpr {
    let objects: Vec<&Map<String, Value>> = values
        .iter()
        .filter_map(|value| value.as_object())
        .collect();

    if let Some(tagged_enum) = infer_tagged_enum_shape(&objects) {
        return tagged_enum;
    }

    infer_object_shape(&objects)
}

fn infer_tagged_enum_shape(objects: &[&Map<String, Value>]) -> Option<ShapeExpr> {
    let tag_name = find_tag_field(objects)?;
    let mut variants = BTreeMap::new();
    let mut used_names = BTreeSet::new();

    for (tag_value, members) in group_by_tag(objects, &tag_name) {
        let variant_name = unique_variant_name(&tag_value, &mut used_names);
        let stripped: Vec<Value> = members
            .into_iter()
            .map(|object| {
                let mut clone = object.clone();
                clone.remove(&tag_name);
                Value::Object(clone)
            })
            .collect();
        variants.insert(variant_name, infer_object_shape_from_values(&stripped));
    }

    Some(ShapeExpr::Enum(TaggedEnumShape {
        tag: tag_name,
        variants,
    }))
}

fn find_tag_field(objects: &[&Map<String, Value>]) -> Option<String> {
    for tag_field in PREFERRED_TAG_FIELDS {
        if is_valid_tag_field(objects, tag_field) {
            return Some((*tag_field).to_string());
        }
    }
    None
}

fn is_valid_tag_field(objects: &[&Map<String, Value>], field: &str) -> bool {
    let mut distinct = BTreeSet::new();

    for object in objects {
        let Some(value) = object.get(field) else {
            return false;
        };
        let Some(text) = value.as_str() else {
            return false;
        };
        distinct.insert(text.to_string());
    }

    distinct.len() >= 2
}

fn group_by_tag<'a>(
    objects: &'a [&'a Map<String, Value>],
    tag_name: &str,
) -> BTreeMap<String, Vec<&'a Map<String, Value>>> {
    let mut grouped = BTreeMap::new();
    for object in objects {
        let tag_value = object[tag_name].as_str().expect("tag fields must be strings");
        grouped
            .entry(tag_value.to_string())
            .or_insert_with(Vec::new)
            .push(*object);
    }
    grouped
}

fn infer_object_shape_from_values(values: &[Value]) -> ShapeExpr {
    let objects: Vec<&Map<String, Value>> =
        values.iter().filter_map(|value| value.as_object()).collect();
    infer_object_shape(&objects)
}

fn infer_object_shape(objects: &[&Map<String, Value>]) -> ShapeExpr {
    let mut field_names = BTreeSet::new();
    for object in objects {
        field_names.extend(object.keys().cloned());
    }

    let mut fields = Vec::new();
    for field_name in field_names {
        let mut present_values = Vec::new();
        let mut present_count = 0usize;

        for object in objects {
            if let Some(value) = object.get(&field_name) {
                present_count += 1;
                present_values.push(value.clone());
            }
        }

        let optional = present_count != objects.len();
        let shape = infer_shape_from_slice(&present_values);

        fields.push(ObjectField {
            name: field_name,
            shape,
            optional,
        });
    }

    ShapeExpr::Object(ObjectShape { fields })
}

fn unique_variant_name(tag_value: &str, used: &mut BTreeSet<String>) -> String {
    let base = sanitize_variant_name(tag_value);
    if used.insert(base.clone()) {
        return base;
    }

    let mut suffix = 2usize;
    loop {
        let candidate = format!("{base}{suffix}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

fn sanitize_type_name(name: &str) -> String {
    let candidate = sanitize_pascal_ident(name);
    if candidate.is_empty() {
        "Root".to_string()
    } else {
        candidate
    }
}

fn sanitize_variant_name(name: &str) -> String {
    let candidate = sanitize_pascal_ident(name);
    if candidate.is_empty() {
        "Variant".to_string()
    } else {
        candidate
    }
}

fn sanitize_pascal_ident(name: &str) -> String {
    let mut out = String::new();
    let mut capitalize = true;

    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            if out.is_empty() && ch.is_ascii_digit() {
                out.push('V');
            }
            if capitalize {
                out.push(ch.to_ascii_uppercase());
                capitalize = false;
            } else {
                out.push(ch);
            }
        } else {
            capitalize = true;
        }
    }

    out
}

fn render_shape_expr(shape: &ShapeExpr, indent: usize) -> String {
    match shape {
        ShapeExpr::Primitive(primitive) => render_primitive(*primitive).to_string(),
        ShapeExpr::List(inner) => format!("[{}]", render_shape_expr(inner, indent)),
        ShapeExpr::Dict(inner) => format!("dict<{}>", render_shape_expr(inner, indent)),
        ShapeExpr::Optional(inner) => format!("optional<{}>", render_shape_expr(inner, indent)),
        ShapeExpr::Ref(type_ref) => {
            if type_ref.args.is_empty() {
                type_ref.name.clone()
            } else {
                let args = type_ref
                    .args
                    .iter()
                    .map(|arg| render_shape_expr(arg, indent))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{}<{}>", type_ref.name, args)
            }
        }
        ShapeExpr::TypeParam(name) => name.clone(),
        ShapeExpr::Object(object) => render_object_shape(object, indent),
        ShapeExpr::Enum(tagged_enum) => render_enum_shape(tagged_enum, indent),
    }
}

fn render_object_shape(object: &ObjectShape, indent: usize) -> String {
    if object.fields.is_empty() {
        return "{}".to_string();
    }

    let mut out = String::from("{\n");
    for field in &object.fields {
        out.push_str(&" ".repeat(indent + 2));
        out.push_str(&field.name);
        if field.optional {
            out.push('?');
        }
        out.push_str(": ");
        out.push_str(&render_shape_expr(&field.shape, indent + 2));
        out.push_str(",\n");
    }
    out.push_str(&" ".repeat(indent));
    out.push('}');
    out
}

fn render_enum_shape(tagged_enum: &TaggedEnumShape, indent: usize) -> String {
    let mut out = format!("enum(tag=\"{}\") {{\n", tagged_enum.tag);
    for (variant, shape) in &tagged_enum.variants {
        out.push_str(&" ".repeat(indent + 2));
        out.push_str(variant);
        out.push_str(": ");
        out.push_str(&render_shape_expr(shape, indent + 2));
        out.push_str(",\n");
    }
    out.push_str(&" ".repeat(indent));
    out.push('}');
    out
}

fn render_primitive(primitive: PrimitiveType) -> &'static str {
    match primitive {
        PrimitiveType::Any => "any",
        PrimitiveType::Null => "null",
        PrimitiveType::Bool => "bool",
        PrimitiveType::String => "string",
        PrimitiveType::Int => "int",
        PrimitiveType::Float => "float",
        PrimitiveType::F32 => "f32",
        PrimitiveType::F64 => "f64",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::ast::{PrimitiveType, ShapeExpr};
    use crate::parser::parse_module;

    use super::{infer_shape_from_values, render_shape_module};

    #[test]
    fn infers_optional_fields_and_f64_numbers() {
        let samples = vec![
            json!({
                "id": 1,
                "score": 1.5,
                "enabled": true,
            }),
            json!({
                "id": 2,
                "score": 2,
            }),
        ];

        let shape = infer_shape_from_values(&samples);
        let ShapeExpr::Object(object) = shape else {
            panic!("expected object shape");
        };

        assert_eq!(object.fields.len(), 3);
        assert!(object.fields.iter().any(|field| {
            field.name == "enabled" && field.optional && matches!(field.shape, ShapeExpr::Primitive(PrimitiveType::Bool))
        }));
        assert!(object.fields.iter().any(|field| {
            field.name == "score" && matches!(field.shape, ShapeExpr::Primitive(PrimitiveType::F64))
        }));
    }

    #[test]
    fn infers_tagged_enum_from_kind_field() {
        let samples = vec![
            json!({
                "kind": "created",
                "at": "2026-03-07T10:00:00Z",
                "actor": "system",
            }),
            json!({
                "kind": "cancelled",
                "at": "2026-03-07T10:01:00Z",
                "reason": "fraud",
            }),
        ];

        let shape = infer_shape_from_values(&samples);
        let ShapeExpr::Enum(tagged_enum) = shape else {
            panic!("expected enum shape");
        };

        assert_eq!(tagged_enum.tag, "kind");
        assert!(tagged_enum.variants.contains_key("Cancelled"));
        assert!(tagged_enum.variants.contains_key("Created"));
    }

    #[test]
    fn renders_inferred_schema_as_parseable_module() {
        let samples = vec![
            json!({
                "kind": "created",
                "payload": {
                    "id": 1,
                    "tags": ["a", "b"],
                }
            }),
            json!({
                "kind": "deleted",
                "payload": {
                    "id": 2,
                    "tags": [],
                }
            }),
        ];

        let shape = infer_shape_from_values(&samples);
        let rendered = render_shape_module("root_event", &shape);
        let module = parse_module(&rendered).expect("generated schema should parse");
        assert_eq!(module.definitions.len(), 1);
    }
}
