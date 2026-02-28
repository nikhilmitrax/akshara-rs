use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, anyhow, bail};
use serde_json::{Map, Value};

use crate::ast::{
    CustomTypeDef, DiffRule, ObjectShape, PrimitiveType, ShapeDef, ShapeExpr, TaggedEnumShape,
    TypeRef,
};
use crate::comparator;
use crate::loader::SchemaRegistry;

#[derive(Debug, Clone)]
pub struct ValidationIssue {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct DiffIssue {
    pub path: String,
    pub message: String,
}

type TypeEnv = BTreeMap<String, ShapeExpr>;

pub fn validate_root(
    registry: &SchemaRegistry,
    root_shape: &ShapeExpr,
    value: &Value,
) -> Result<Vec<ValidationIssue>> {
    let mut issues = Vec::new();
    let env = TypeEnv::new();
    validate_shape(
        registry,
        root_shape,
        &env,
        value,
        "$",
        &mut Vec::new(),
        &mut issues,
    )?;
    Ok(issues)
}

pub fn diff_root(
    registry: &SchemaRegistry,
    root_shape: &ShapeExpr,
    left: &Value,
    right: &Value,
) -> Result<Vec<DiffIssue>> {
    let mut diffs = Vec::new();
    let env = TypeEnv::new();
    diff_shape(
        registry,
        root_shape,
        &env,
        left,
        right,
        "$",
        &mut Vec::new(),
        &mut diffs,
    )?;
    Ok(diffs)
}

fn validate_shape(
    registry: &SchemaRegistry,
    shape: &ShapeExpr,
    env: &TypeEnv,
    value: &Value,
    path: &str,
    stack: &mut Vec<String>,
    issues: &mut Vec<ValidationIssue>,
) -> Result<()> {
    match shape {
        ShapeExpr::Primitive(primitive) => {
            if !matches_primitive(*primitive, value) {
                issues.push(ValidationIssue {
                    path: path.to_string(),
                    message: format!("expected {}", primitive_name(*primitive)),
                });
            }
        }
        ShapeExpr::List(inner) => {
            let Some(items) = value.as_array() else {
                issues.push(ValidationIssue {
                    path: path.to_string(),
                    message: "expected list".to_string(),
                });
                return Ok(());
            };
            for (index, item) in items.iter().enumerate() {
                let child_path = format!("{path}[{index}]");
                validate_shape(registry, inner, env, item, &child_path, stack, issues)?;
            }
        }
        ShapeExpr::Dict(inner) => {
            let Some(entries) = value.as_object() else {
                issues.push(ValidationIssue {
                    path: path.to_string(),
                    message: "expected object/dict".to_string(),
                });
                return Ok(());
            };

            for (key, item) in entries {
                let child_path = format!("{path}.{key}");
                validate_shape(registry, inner, env, item, &child_path, stack, issues)?;
            }
        }
        ShapeExpr::Object(object) => {
            validate_object(registry, object, env, value, path, stack, issues)?
        }
        ShapeExpr::Enum(tagged_enum) => {
            validate_tagged_enum(registry, tagged_enum, env, value, path, stack, issues)?
        }
        ShapeExpr::Optional(inner) => {
            if !value.is_null() {
                validate_shape(registry, inner, env, value, path, stack, issues)?;
            }
        }
        ShapeExpr::TypeParam(name) => {
            let resolved = env
                .get(name)
                .ok_or_else(|| anyhow!("unbound type parameter '{name}'"))?;
            validate_shape(registry, resolved, env, value, path, stack, issues)?;
        }
        ShapeExpr::Ref(type_ref) => match resolve_type_ref(registry, type_ref, env)? {
            ResolvedType::Shape {
                def,
                bindings,
                call_key,
            } => {
                check_recursion_limit(stack)?;
                stack.push(call_key);
                validate_shape(registry, &def.shape, &bindings, value, path, stack, issues)?;
                stack.pop();
            }
            ResolvedType::Custom {
                def,
                bindings,
                call_key,
            } => {
                check_recursion_limit(stack)?;
                stack.push(call_key);
                validate_shape(registry, &def.shape, &bindings, value, path, stack, issues)?;
                stack.pop();
            }
        },
    }

    Ok(())
}

fn validate_object(
    registry: &SchemaRegistry,
    object: &ObjectShape,
    env: &TypeEnv,
    value: &Value,
    path: &str,
    stack: &mut Vec<String>,
    issues: &mut Vec<ValidationIssue>,
) -> Result<()> {
    let Some(actual) = value.as_object() else {
        issues.push(ValidationIssue {
            path: path.to_string(),
            message: "expected object".to_string(),
        });
        return Ok(());
    };

    let known_keys: BTreeSet<&str> = object
        .fields
        .iter()
        .map(|field| field.name.as_str())
        .collect();

    for field in &object.fields {
        match actual.get(&field.name) {
            Some(field_value) => {
                let child_path = format!("{path}.{}", field.name);
                validate_shape(
                    registry,
                    &field.shape,
                    env,
                    field_value,
                    &child_path,
                    stack,
                    issues,
                )?;
            }
            None => {
                if !field.optional {
                    issues.push(ValidationIssue {
                        path: format!("{path}.{}", field.name),
                        message: "required field is missing".to_string(),
                    });
                }
            }
        }
    }

    for key in actual.keys() {
        if !known_keys.contains(key.as_str()) {
            issues.push(ValidationIssue {
                path: format!("{path}.{key}"),
                message: "unexpected field".to_string(),
            });
        }
    }

    Ok(())
}

fn validate_tagged_enum(
    registry: &SchemaRegistry,
    tagged_enum: &TaggedEnumShape,
    env: &TypeEnv,
    value: &Value,
    path: &str,
    stack: &mut Vec<String>,
    issues: &mut Vec<ValidationIssue>,
) -> Result<()> {
    let Some(actual) = value.as_object() else {
        issues.push(ValidationIssue {
            path: path.to_string(),
            message: "expected object for tagged enum".to_string(),
        });
        return Ok(());
    };

    let Some(tag_value) = actual.get(&tagged_enum.tag) else {
        issues.push(ValidationIssue {
            path: format!("{path}.{}", tagged_enum.tag),
            message: "enum tag is missing".to_string(),
        });
        return Ok(());
    };

    let Some(variant_name) = tag_value.as_str() else {
        issues.push(ValidationIssue {
            path: format!("{path}.{}", tagged_enum.tag),
            message: "enum tag must be a string".to_string(),
        });
        return Ok(());
    };

    let Some(variant_shape) = tagged_enum.variants.get(variant_name) else {
        issues.push(ValidationIssue {
            path: format!("{path}.{}", tagged_enum.tag),
            message: format!("unknown enum variant '{variant_name}'"),
        });
        return Ok(());
    };

    let payload = enum_payload(actual, &tagged_enum.tag);
    validate_shape(registry, variant_shape, env, &payload, path, stack, issues)
}

fn diff_shape(
    registry: &SchemaRegistry,
    shape: &ShapeExpr,
    env: &TypeEnv,
    left: &Value,
    right: &Value,
    path: &str,
    stack: &mut Vec<String>,
    diffs: &mut Vec<DiffIssue>,
) -> Result<()> {
    match shape {
        ShapeExpr::Primitive(primitive) => {
            if !primitive_equal(*primitive, left, right) {
                diffs.push(DiffIssue {
                    path: path.to_string(),
                    message: format!(
                        "{} differs: left={} right={}",
                        primitive_name(*primitive),
                        render_value(left),
                        render_value(right)
                    ),
                });
            }
        }
        ShapeExpr::List(inner) => {
            let (Some(left_items), Some(right_items)) = (left.as_array(), right.as_array()) else {
                diffs.push(DiffIssue {
                    path: path.to_string(),
                    message: "expected list on both sides".to_string(),
                });
                return Ok(());
            };

            let max_len = left_items.len().max(right_items.len());
            for index in 0..max_len {
                let child_path = format!("{path}[{index}]");
                match (left_items.get(index), right_items.get(index)) {
                    (Some(l), Some(r)) => {
                        diff_shape(registry, inner, env, l, r, &child_path, stack, diffs)?
                    }
                    (Some(l), None) => diffs.push(DiffIssue {
                        path: child_path,
                        message: format!("missing on right; left={}", render_value(l)),
                    }),
                    (None, Some(r)) => diffs.push(DiffIssue {
                        path: child_path,
                        message: format!("missing on left; right={}", render_value(r)),
                    }),
                    (None, None) => {}
                }
            }
        }
        ShapeExpr::Dict(inner) => {
            let (Some(left_map), Some(right_map)) = (left.as_object(), right.as_object()) else {
                diffs.push(DiffIssue {
                    path: path.to_string(),
                    message: "expected object/dict on both sides".to_string(),
                });
                return Ok(());
            };

            diff_object_maps(
                registry, inner, env, left_map, right_map, path, stack, diffs,
            )?;
        }
        ShapeExpr::Object(object) => {
            diff_object_shape(registry, object, env, left, right, path, stack, diffs)?
        }
        ShapeExpr::Enum(tagged_enum) => {
            diff_tagged_enum(registry, tagged_enum, env, left, right, path, stack, diffs)?
        }
        ShapeExpr::Optional(inner) => match (left.is_null(), right.is_null()) {
            (true, true) => {}
            (true, false) => diffs.push(DiffIssue {
                path: path.to_string(),
                message: format!("left is null; right={}", render_value(right)),
            }),
            (false, true) => diffs.push(DiffIssue {
                path: path.to_string(),
                message: format!("right is null; left={}", render_value(left)),
            }),
            (false, false) => diff_shape(registry, inner, env, left, right, path, stack, diffs)?,
        },
        ShapeExpr::TypeParam(name) => {
            let resolved = env
                .get(name)
                .ok_or_else(|| anyhow!("unbound type parameter '{name}'"))?;
            diff_shape(registry, resolved, env, left, right, path, stack, diffs)?;
        }
        ShapeExpr::Ref(type_ref) => match resolve_type_ref(registry, type_ref, env)? {
            ResolvedType::Shape {
                def,
                bindings,
                call_key,
            } => {
                check_recursion_limit(stack)?;
                stack.push(call_key);
                diff_shape(
                    registry, &def.shape, &bindings, left, right, path, stack, diffs,
                )?;
                stack.pop();
            }
            ResolvedType::Custom {
                def,
                bindings,
                call_key,
            } => {
                check_recursion_limit(stack)?;
                stack.push(call_key);
                diff_custom(registry, def, &bindings, left, right, path, stack, diffs)?;
                stack.pop();
            }
        },
    }

    Ok(())
}

fn diff_custom(
    registry: &SchemaRegistry,
    custom: &CustomTypeDef,
    env: &TypeEnv,
    left: &Value,
    right: &Value,
    path: &str,
    stack: &mut Vec<String>,
    diffs: &mut Vec<DiffIssue>,
) -> Result<()> {
    let mut validation = Vec::new();
    validate_shape(
        registry,
        &custom.shape,
        env,
        left,
        path,
        stack,
        &mut validation,
    )?;
    validate_shape(
        registry,
        &custom.shape,
        env,
        right,
        path,
        stack,
        &mut validation,
    )?;

    if !validation.is_empty() {
        for issue in validation {
            diffs.push(DiffIssue {
                path: issue.path,
                message: format!("custom type validation failed: {}", issue.message),
            });
        }
        return Ok(());
    }

    match &custom.diff {
        DiffRule::Exact => {
            diff_shape(
                registry,
                &custom.shape,
                env,
                left,
                right,
                path,
                stack,
                diffs,
            )?;
        }
        DiffRule::Approx { decimals } => {
            let (Some(l), Some(r)) = (left.as_f64(), right.as_f64()) else {
                diffs.push(DiffIssue {
                    path: path.to_string(),
                    message: "approx diff expects numeric values".to_string(),
                });
                return Ok(());
            };

            if !approx_equal(l, r, *decimals) {
                diffs.push(DiffIssue {
                    path: path.to_string(),
                    message: format!(
                        "approx({decimals}) differs: left={} right={}",
                        render_value(left),
                        render_value(right)
                    ),
                });
            }
        }
        DiffRule::AlwaysDifferent => {
            diffs.push(DiffIssue {
                path: path.to_string(),
                message: format!(
                    "always_different custom type changed: left={} right={}",
                    render_value(left),
                    render_value(right)
                ),
            });
        }
        DiffRule::Comparator { name } => {
            let outcome = comparator::compare(name, left, right)?;
            if !outcome.equal {
                diffs.push(DiffIssue {
                    path: path.to_string(),
                    message: outcome.detail.unwrap_or_else(|| {
                        format!(
                            "comparator '{}' reported a difference: left={} right={}",
                            name,
                            render_value(left),
                            render_value(right)
                        )
                    }),
                });
            }
        }
    }

    Ok(())
}

fn diff_object_shape(
    registry: &SchemaRegistry,
    object: &ObjectShape,
    env: &TypeEnv,
    left: &Value,
    right: &Value,
    path: &str,
    stack: &mut Vec<String>,
    diffs: &mut Vec<DiffIssue>,
) -> Result<()> {
    let (Some(left_map), Some(right_map)) = (left.as_object(), right.as_object()) else {
        diffs.push(DiffIssue {
            path: path.to_string(),
            message: "expected object on both sides".to_string(),
        });
        return Ok(());
    };

    let known_keys: BTreeSet<&str> = object
        .fields
        .iter()
        .map(|field| field.name.as_str())
        .collect();

    for field in &object.fields {
        let child_path = format!("{path}.{}", field.name);
        match (left_map.get(&field.name), right_map.get(&field.name)) {
            (Some(l), Some(r)) => {
                diff_shape(registry, &field.shape, env, l, r, &child_path, stack, diffs)?;
            }
            (Some(l), None) => {
                diffs.push(DiffIssue {
                    path: child_path,
                    message: format!("missing on right; left={}", render_value(l)),
                });
            }
            (None, Some(r)) => {
                diffs.push(DiffIssue {
                    path: child_path,
                    message: format!("missing on left; right={}", render_value(r)),
                });
            }
            (None, None) if !field.optional => {
                diffs.push(DiffIssue {
                    path: child_path,
                    message: "missing on both sides for required field".to_string(),
                });
            }
            (None, None) => {}
        }
    }

    for key in left_map.keys() {
        if !known_keys.contains(key.as_str()) {
            diffs.push(DiffIssue {
                path: format!("{path}.{key}"),
                message: "unexpected field on left".to_string(),
            });
        }
    }

    for key in right_map.keys() {
        if !known_keys.contains(key.as_str()) {
            diffs.push(DiffIssue {
                path: format!("{path}.{key}"),
                message: "unexpected field on right".to_string(),
            });
        }
    }

    Ok(())
}

fn diff_object_maps(
    registry: &SchemaRegistry,
    item_shape: &ShapeExpr,
    env: &TypeEnv,
    left: &Map<String, Value>,
    right: &Map<String, Value>,
    path: &str,
    stack: &mut Vec<String>,
    diffs: &mut Vec<DiffIssue>,
) -> Result<()> {
    let mut keys = BTreeSet::new();
    keys.extend(left.keys().cloned());
    keys.extend(right.keys().cloned());

    for key in keys {
        let child_path = format!("{path}.{key}");
        match (left.get(&key), right.get(&key)) {
            (Some(l), Some(r)) => {
                diff_shape(registry, item_shape, env, l, r, &child_path, stack, diffs)?
            }
            (Some(l), None) => diffs.push(DiffIssue {
                path: child_path,
                message: format!("missing on right; left={}", render_value(l)),
            }),
            (None, Some(r)) => diffs.push(DiffIssue {
                path: child_path,
                message: format!("missing on left; right={}", render_value(r)),
            }),
            (None, None) => {}
        }
    }

    Ok(())
}

fn diff_tagged_enum(
    registry: &SchemaRegistry,
    tagged_enum: &TaggedEnumShape,
    env: &TypeEnv,
    left: &Value,
    right: &Value,
    path: &str,
    stack: &mut Vec<String>,
    diffs: &mut Vec<DiffIssue>,
) -> Result<()> {
    let (Some(left_map), Some(right_map)) = (left.as_object(), right.as_object()) else {
        diffs.push(DiffIssue {
            path: path.to_string(),
            message: "expected object for tagged enum on both sides".to_string(),
        });
        return Ok(());
    };

    let left_tag = left_map.get(&tagged_enum.tag).and_then(Value::as_str);
    let right_tag = right_map.get(&tagged_enum.tag).and_then(Value::as_str);

    match (left_tag, right_tag) {
        (Some(lv), Some(rv)) if lv == rv => {
            let Some(variant_shape) = tagged_enum.variants.get(lv) else {
                diffs.push(DiffIssue {
                    path: format!("{path}.{}", tagged_enum.tag),
                    message: format!("unknown enum variant '{lv}'"),
                });
                return Ok(());
            };

            let left_payload = enum_payload(left_map, &tagged_enum.tag);
            let right_payload = enum_payload(right_map, &tagged_enum.tag);
            diff_shape(
                registry,
                variant_shape,
                env,
                &left_payload,
                &right_payload,
                path,
                stack,
                diffs,
            )?;
        }
        (Some(lv), Some(rv)) => diffs.push(DiffIssue {
            path: format!("{path}.{}", tagged_enum.tag),
            message: format!("enum tag changed: left='{lv}' right='{rv}'"),
        }),
        _ => diffs.push(DiffIssue {
            path: format!("{path}.{}", tagged_enum.tag),
            message: "enum tag missing or not a string on one side".to_string(),
        }),
    }

    Ok(())
}

fn enum_payload(source: &Map<String, Value>, tag: &str) -> Value {
    let mut payload = BTreeMap::new();
    for (key, value) in source {
        if key != tag {
            payload.insert(key.clone(), value.clone());
        }
    }
    Value::Object(payload.into_iter().collect())
}

enum ResolvedType<'a> {
    Shape {
        def: &'a ShapeDef,
        bindings: TypeEnv,
        call_key: String,
    },
    Custom {
        def: &'a CustomTypeDef,
        bindings: TypeEnv,
        call_key: String,
    },
}

fn resolve_type_ref<'a>(
    registry: &'a SchemaRegistry,
    type_ref: &TypeRef,
    env: &TypeEnv,
) -> Result<ResolvedType<'a>> {
    let mut resolved_args = Vec::with_capacity(type_ref.args.len());
    for arg in &type_ref.args {
        resolved_args.push(substitute_type_params(arg, env)?);
    }

    if let Some(shape_def) = registry.resolve_shape(&type_ref.name) {
        let bindings = bind_type_params(&shape_def.type_params, &resolved_args, &shape_def.name)?;
        let call_key = format!("{}{}", type_ref.name, format_type_args(&resolved_args));
        return Ok(ResolvedType::Shape {
            def: shape_def,
            bindings,
            call_key,
        });
    }

    if let Some(custom_def) = registry.resolve_custom(&type_ref.name) {
        let bindings = bind_type_params(&custom_def.type_params, &resolved_args, &custom_def.name)?;
        let call_key = format!("{}{}", type_ref.name, format_type_args(&resolved_args));
        return Ok(ResolvedType::Custom {
            def: custom_def,
            bindings,
            call_key,
        });
    }

    bail!("unknown type reference '{}'", type_ref.name)
}

fn bind_type_params(params: &[String], args: &[ShapeExpr], type_name: &str) -> Result<TypeEnv> {
    if params.len() != args.len() {
        bail!(
            "type '{}' expects {} generic arguments, got {}",
            type_name,
            params.len(),
            args.len()
        );
    }

    let mut env = TypeEnv::new();
    for (param, arg) in params.iter().zip(args.iter()) {
        env.insert(param.clone(), arg.clone());
    }
    Ok(env)
}

fn substitute_type_params(shape: &ShapeExpr, env: &TypeEnv) -> Result<ShapeExpr> {
    match shape {
        ShapeExpr::Primitive(primitive) => Ok(ShapeExpr::Primitive(*primitive)),
        ShapeExpr::List(inner) => Ok(ShapeExpr::List(Box::new(substitute_type_params(
            inner, env,
        )?))),
        ShapeExpr::Dict(inner) => Ok(ShapeExpr::Dict(Box::new(substitute_type_params(
            inner, env,
        )?))),
        ShapeExpr::Object(object) => {
            let mut fields = Vec::with_capacity(object.fields.len());
            for field in &object.fields {
                fields.push(crate::ast::ObjectField {
                    name: field.name.clone(),
                    optional: field.optional,
                    shape: substitute_type_params(&field.shape, env)?,
                });
            }
            Ok(ShapeExpr::Object(crate::ast::ObjectShape { fields }))
        }
        ShapeExpr::Enum(tagged_enum) => {
            let mut variants = BTreeMap::new();
            for (variant, variant_shape) in &tagged_enum.variants {
                variants.insert(variant.clone(), substitute_type_params(variant_shape, env)?);
            }
            Ok(ShapeExpr::Enum(crate::ast::TaggedEnumShape {
                tag: tagged_enum.tag.clone(),
                variants,
            }))
        }
        ShapeExpr::Optional(inner) => Ok(ShapeExpr::Optional(Box::new(substitute_type_params(
            inner, env,
        )?))),
        ShapeExpr::Ref(type_ref) => {
            let mut args = Vec::with_capacity(type_ref.args.len());
            for arg in &type_ref.args {
                args.push(substitute_type_params(arg, env)?);
            }
            Ok(ShapeExpr::Ref(TypeRef {
                name: type_ref.name.clone(),
                args,
            }))
        }
        ShapeExpr::TypeParam(name) => env
            .get(name)
            .cloned()
            .ok_or_else(|| anyhow!("unbound type parameter '{name}'")),
    }
}

fn format_type_args(args: &[ShapeExpr]) -> String {
    if args.is_empty() {
        String::new()
    } else {
        let rendered: Vec<String> = args.iter().map(render_shape_expr).collect();
        format!("<{}>", rendered.join(","))
    }
}

fn render_shape_expr(shape: &ShapeExpr) -> String {
    match shape {
        ShapeExpr::Primitive(primitive) => primitive_name(*primitive).to_string(),
        ShapeExpr::List(inner) => format!("[{}]", render_shape_expr(inner)),
        ShapeExpr::Dict(inner) => format!("dict<{}>", render_shape_expr(inner)),
        ShapeExpr::Object(_) => "{...}".to_string(),
        ShapeExpr::Enum(_) => "enum(...)".to_string(),
        ShapeExpr::Optional(inner) => format!("optional<{}>", render_shape_expr(inner)),
        ShapeExpr::Ref(type_ref) => {
            let args = format_type_args(&type_ref.args);
            format!("{}{}", type_ref.name, args)
        }
        ShapeExpr::TypeParam(name) => format!("${name}"),
    }
}

fn check_recursion_limit(stack: &[String]) -> Result<()> {
    if stack.len() > 256 {
        bail!("shape recursion depth exceeded (possible cycle)");
    }
    Ok(())
}

fn matches_primitive(primitive: PrimitiveType, value: &Value) -> bool {
    match primitive {
        PrimitiveType::Any => true,
        PrimitiveType::Null => value.is_null(),
        PrimitiveType::Bool => value.is_boolean(),
        PrimitiveType::String => value.is_string(),
        PrimitiveType::Int => value.as_i64().is_some() || value.as_u64().is_some(),
        PrimitiveType::Float | PrimitiveType::F32 | PrimitiveType::F64 => value.is_number(),
    }
}

fn primitive_equal(primitive: PrimitiveType, left: &Value, right: &Value) -> bool {
    match primitive {
        PrimitiveType::Any => left == right,
        PrimitiveType::Null => left.is_null() && right.is_null(),
        PrimitiveType::Bool => left.as_bool() == right.as_bool(),
        PrimitiveType::String => left.as_str() == right.as_str(),
        PrimitiveType::Int => as_i128(left)
            .zip(as_i128(right))
            .is_some_and(|(l, r)| l == r),
        PrimitiveType::Float | PrimitiveType::F32 | PrimitiveType::F64 => left
            .as_f64()
            .zip(right.as_f64())
            .is_some_and(|(l, r)| l == r),
    }
}

fn as_i128(value: &Value) -> Option<i128> {
    if let Some(v) = value.as_i64() {
        Some(v as i128)
    } else {
        value.as_u64().map(|v| v as i128)
    }
}

fn primitive_name(primitive: PrimitiveType) -> &'static str {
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

fn approx_equal(left: f64, right: f64, decimals: u32) -> bool {
    let factor = 10_f64.powi(decimals as i32);
    (left * factor).round() == (right * factor).round()
}

fn render_value(value: &Value) -> String {
    value.to_string()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::loader::load_registry;
    use crate::parser::parse_shape_expression;

    use super::{diff_root, validate_root};

    fn fixture_registry() -> crate::loader::SchemaRegistry {
        let root = std::env::temp_dir().join(format!(
            "akshara-engine-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("time")
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("create temp directory");

        let schema = root.join("schema.shape");
        std::fs::write(
            &schema,
            r#"
            custom ApproxF32 { shape: f32, diff: comparator("approx_2dp") }
            custom UniqueInt { shape: int, diff: always_different }
            custom Wrapper<T> { shape: { value: T }, diff: exact }

            shape Point<T> = {
                x: T,
                y: T,
            }

            shape Payload<T> = {
                id: UniqueInt,
                score: ApproxF32,
                point: Point<T>,
                state: enum(tag="kind") {
                    Ready: { at: string },
                    Failed: { reason: string }
                }
            }
        "#,
        )
        .expect("write schema");

        let registry = load_registry(&schema).expect("load schema");
        std::fs::remove_dir_all(&root).expect("cleanup temp directory");
        registry
    }

    #[test]
    fn validates_tagged_enum_with_generics() {
        let registry = fixture_registry();
        let root_shape = parse_shape_expression("Payload<f32>").expect("parse shape expression");
        let data = json!({
            "id": 1,
            "score": 1.234,
            "point": { "x": 1.0, "y": 2.0 },
            "state": {
                "kind": "Ready",
                "at": "2026-01-01"
            }
        });

        let issues = validate_root(&registry, &root_shape, &data).expect("validation result");
        assert!(issues.is_empty(), "issues: {issues:?}");
    }

    #[test]
    fn diffs_custom_types_with_comparator() {
        let registry = fixture_registry();
        let root_shape = parse_shape_expression("Payload<f32>").expect("parse shape expression");
        let left = json!({
            "id": 100,
            "score": 1.234,
            "point": { "x": 1.0, "y": 2.0 },
            "state": {
                "kind": "Ready",
                "at": "2026-01-01"
            }
        });
        let right = json!({
            "id": 100,
            "score": 1.233,
            "point": { "x": 1.0, "y": 2.0 },
            "state": {
                "kind": "Ready",
                "at": "2026-01-01"
            }
        });

        let diffs = diff_root(&registry, &root_shape, &left, &right).expect("diff result");

        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0].path, "$.id");
    }

    #[test]
    fn supports_generic_custom_types() {
        let registry = fixture_registry();
        let root_shape =
            parse_shape_expression("Wrapper<ApproxF32>").expect("parse shape expression");

        let left = json!({ "value": 1.234 });
        let right = json!({ "value": 1.233 });

        let diffs = diff_root(&registry, &root_shape, &left, &right).expect("diff result");
        assert!(diffs.is_empty(), "diffs: {diffs:?}");
    }
}
