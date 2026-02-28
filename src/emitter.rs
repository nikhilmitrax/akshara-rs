use std::collections::{BTreeMap, BTreeSet, VecDeque};

use anyhow::{Result, anyhow, bail};

use crate::ast::{CustomTypeDef, ObjectShape, PrimitiveType, ShapeExpr, TaggedEnumShape, TypeRef};
use crate::loader::SchemaRegistry;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetLang {
    Rust,
    Python,
}

#[derive(Debug, Clone)]
enum PendingDef {
    Shape(String),
    Custom(String),
    Inline(String),
}

#[derive(Debug, Clone)]
struct InlineDef {
    name: String,
    type_params: Vec<String>,
    shape: ShapeExpr,
}

pub fn emit_models(
    registry: &SchemaRegistry,
    root: &ShapeExpr,
    target: TargetLang,
) -> Result<String> {
    let mut emitter = Emitter::new(registry, root, target);
    emitter.emit()
}

struct Emitter<'a> {
    registry: &'a SchemaRegistry,
    root: &'a ShapeExpr,
    target: TargetLang,
    pending: VecDeque<PendingDef>,
    seen: BTreeSet<String>,
    inline_defs: BTreeMap<String, InlineDef>,
    used_type_names: BTreeSet<String>,
    definitions: Vec<String>,
    type_vars: BTreeSet<String>,
    inline_custom_stack: Vec<String>,
    root_alias: Option<String>,
}

impl<'a> Emitter<'a> {
    fn new(registry: &'a SchemaRegistry, root: &'a ShapeExpr, target: TargetLang) -> Self {
        let mut used_type_names = BTreeSet::new();
        used_type_names.extend(registry.shapes.keys().cloned());
        used_type_names.extend(registry.customs.keys().cloned());

        Self {
            registry,
            root,
            target,
            pending: VecDeque::new(),
            seen: BTreeSet::new(),
            inline_defs: BTreeMap::new(),
            used_type_names,
            definitions: Vec::new(),
            type_vars: BTreeSet::new(),
            inline_custom_stack: Vec::new(),
            root_alias: None,
        }
    }

    fn emit(&mut self) -> Result<String> {
        let root_name = self.unique_type_name("RootModel");

        match self.root {
            ShapeExpr::Object(_) | ShapeExpr::Enum(_) => {
                self.inline_defs.insert(
                    root_name.clone(),
                    InlineDef {
                        name: root_name.clone(),
                        type_params: Vec::new(),
                        shape: self.root.clone(),
                    },
                );
                self.enqueue(PendingDef::Inline(root_name.clone()));
                self.root_alias = Some(root_name);
            }
            _ => {
                let root_ty = self.render_type(self.root, "RootModel", "root", &[])?;
                self.root_alias = Some(root_ty);
            }
        }

        while let Some(next) = self.pending.pop_front() {
            self.emit_named(next)?;
        }

        Ok(self.compose_output())
    }

    fn emit_named(&mut self, pending: PendingDef) -> Result<()> {
        match pending {
            PendingDef::Shape(name) => {
                let def = self
                    .registry
                    .resolve_shape(&name)
                    .ok_or_else(|| anyhow!("unknown shape '{name}'"))?
                    .clone();
                self.emit_definition(&def.name, &def.type_params, &def.shape)
            }
            PendingDef::Custom(name) => {
                let def = self
                    .registry
                    .resolve_custom(&name)
                    .ok_or_else(|| anyhow!("unknown custom '{name}'"))?
                    .clone();
                self.emit_definition(&def.name, &def.type_params, &def.shape)
            }
            PendingDef::Inline(name) => {
                let def = self
                    .inline_defs
                    .get(&name)
                    .ok_or_else(|| anyhow!("unknown inline type '{name}'"))?
                    .clone();
                self.emit_definition(&def.name, &def.type_params, &def.shape)
            }
        }
    }

    fn emit_definition(
        &mut self,
        name: &str,
        type_params: &[String],
        shape: &ShapeExpr,
    ) -> Result<()> {
        for param in type_params {
            self.type_vars.insert(param.clone());
        }

        match shape {
            ShapeExpr::Object(obj) => self.emit_object(name, type_params, obj),
            ShapeExpr::Enum(tagged_enum) => self.emit_enum(name, type_params, tagged_enum),
            _ => {
                let target_ty = self.render_type(shape, name, "value", type_params)?;
                self.definitions
                    .push(self.render_alias_definition(name, type_params, &target_ty));
                Ok(())
            }
        }
    }

    fn emit_object(
        &mut self,
        name: &str,
        type_params: &[String],
        object: &ObjectShape,
    ) -> Result<()> {
        let mut fields = Vec::new();
        for field in &object.fields {
            let field_ty = self.render_field_type(
                &field.shape,
                field.optional,
                name,
                &field.name,
                type_params,
            )?;
            fields.push((field.name.clone(), field_ty));
        }

        self.definitions
            .push(self.render_struct_definition(name, type_params, &fields));
        Ok(())
    }

    fn emit_enum(
        &mut self,
        name: &str,
        type_params: &[String],
        tagged_enum: &TaggedEnumShape,
    ) -> Result<()> {
        let mut variants = Vec::new();
        for (variant, shape) in &tagged_enum.variants {
            match shape {
                ShapeExpr::Object(obj) => {
                    let mut fields = Vec::new();
                    for field in &obj.fields {
                        let field_ty = self.render_field_type(
                            &field.shape,
                            field.optional,
                            name,
                            &format!("{}{}", variant, field.name),
                            type_params,
                        )?;
                        fields.push((field.name.clone(), field_ty));
                    }
                    variants.push(EnumVariant::Struct {
                        name: variant.clone(),
                        fields,
                    });
                }
                other => {
                    let ty =
                        self.render_type(other, name, &format!("{}Value", variant), type_params)?;
                    variants.push(EnumVariant::Tuple {
                        name: variant.clone(),
                        ty,
                    });
                }
            }
        }

        self.definitions.push(self.render_enum_definition(
            name,
            type_params,
            &tagged_enum.tag,
            &variants,
        ));
        Ok(())
    }

    fn render_field_type(
        &mut self,
        shape: &ShapeExpr,
        field_optional: bool,
        parent_name: &str,
        field_name: &str,
        type_params: &[String],
    ) -> Result<String> {
        let mut ty = self.render_type(shape, parent_name, field_name, type_params)?;
        if field_optional && !self.is_optional_type(&ty) {
            ty = self.wrap_optional(&ty);
        }
        Ok(ty)
    }

    fn render_type(
        &mut self,
        shape: &ShapeExpr,
        parent_name: &str,
        hint: &str,
        current_type_params: &[String],
    ) -> Result<String> {
        match shape {
            ShapeExpr::Primitive(primitive) => Ok(self.render_primitive(*primitive)),
            ShapeExpr::List(inner) => {
                let item_ty = self.render_type(inner, parent_name, "Item", current_type_params)?;
                Ok(self.wrap_list(&item_ty))
            }
            ShapeExpr::Dict(inner) => {
                let item_ty = self.render_type(inner, parent_name, "Value", current_type_params)?;
                Ok(self.wrap_dict(&item_ty))
            }
            ShapeExpr::Optional(inner) => {
                let inner_ty = self.render_type(inner, parent_name, hint, current_type_params)?;
                Ok(self.wrap_optional(&inner_ty))
            }
            ShapeExpr::TypeParam(name) => Ok(name.clone()),
            ShapeExpr::Object(_) | ShapeExpr::Enum(_) => {
                let inline_name =
                    self.create_inline_type(parent_name, hint, current_type_params, shape.clone());
                Ok(self.render_named_type(&inline_name, current_type_params))
            }
            ShapeExpr::Ref(type_ref) => {
                self.render_type_ref(type_ref, parent_name, hint, current_type_params)
            }
        }
    }

    fn render_type_ref(
        &mut self,
        type_ref: &TypeRef,
        parent_name: &str,
        hint: &str,
        current_type_params: &[String],
    ) -> Result<String> {
        if let Some(custom) = self.registry.resolve_custom(&type_ref.name) {
            if self.can_inline_custom(custom) && !self.inline_custom_stack.contains(&custom.name) {
                let bindings = bind_type_params(&custom.type_params, &type_ref.args, &custom.name)?;
                let substituted = substitute_type_params(&custom.shape, &bindings)?;

                self.inline_custom_stack.push(custom.name.clone());
                let rendered =
                    self.render_type(&substituted, parent_name, hint, current_type_params);
                self.inline_custom_stack.pop();

                return rendered;
            }

            self.enqueue(PendingDef::Custom(custom.name.clone()));
            let args =
                self.render_type_args(&type_ref.args, parent_name, hint, current_type_params)?;
            return Ok(self.render_named_type(&custom.name, &args));
        }

        if let Some(shape_def) = self.registry.resolve_shape(&type_ref.name) {
            self.enqueue(PendingDef::Shape(shape_def.name.clone()));
            let args =
                self.render_type_args(&type_ref.args, parent_name, hint, current_type_params)?;
            return Ok(self.render_named_type(&shape_def.name, &args));
        }

        bail!("unknown type reference '{}'", type_ref.name)
    }

    fn render_type_args(
        &mut self,
        args: &[ShapeExpr],
        parent_name: &str,
        hint: &str,
        current_type_params: &[String],
    ) -> Result<Vec<String>> {
        let mut rendered = Vec::with_capacity(args.len());
        for (index, arg) in args.iter().enumerate() {
            rendered.push(self.render_type(
                arg,
                parent_name,
                &format!("{}Arg{}", hint, index),
                current_type_params,
            )?);
        }
        Ok(rendered)
    }

    fn create_inline_type(
        &mut self,
        parent_name: &str,
        hint: &str,
        type_params: &[String],
        shape: ShapeExpr,
    ) -> String {
        let suggested = format!("{}{}", parent_name, to_pascal(hint));
        let name = self.unique_type_name(&suggested);

        self.inline_defs.insert(
            name.clone(),
            InlineDef {
                name: name.clone(),
                type_params: type_params.to_vec(),
                shape,
            },
        );
        self.enqueue(PendingDef::Inline(name.clone()));
        name
    }

    fn enqueue(&mut self, pending: PendingDef) {
        let key = match &pending {
            PendingDef::Shape(name) => format!("shape:{name}"),
            PendingDef::Custom(name) => format!("custom:{name}"),
            PendingDef::Inline(name) => format!("inline:{name}"),
        };

        if self.seen.insert(key) {
            self.pending.push_back(pending);
        }
    }

    fn unique_type_name(&mut self, base: &str) -> String {
        if !self.used_type_names.contains(base) {
            self.used_type_names.insert(base.to_string());
            return base.to_string();
        }

        let mut idx = 2usize;
        loop {
            let candidate = format!("{base}{idx}");
            if !self.used_type_names.contains(&candidate) {
                self.used_type_names.insert(candidate.clone());
                return candidate;
            }
            idx += 1;
        }
    }

    fn can_inline_custom(&self, custom: &CustomTypeDef) -> bool {
        !matches!(custom.shape, ShapeExpr::Object(_) | ShapeExpr::Enum(_))
    }

    fn render_primitive(&self, primitive: PrimitiveType) -> String {
        match self.target {
            TargetLang::Rust => match primitive {
                PrimitiveType::Any => "serde_json::Value".to_string(),
                PrimitiveType::Null => "()".to_string(),
                PrimitiveType::Bool => "bool".to_string(),
                PrimitiveType::String => "String".to_string(),
                PrimitiveType::Int => "i64".to_string(),
                PrimitiveType::Float => "f64".to_string(),
                PrimitiveType::F32 => "f32".to_string(),
                PrimitiveType::F64 => "f64".to_string(),
            },
            TargetLang::Python => match primitive {
                PrimitiveType::Any => "Any".to_string(),
                PrimitiveType::Null => "None".to_string(),
                PrimitiveType::Bool => "bool".to_string(),
                PrimitiveType::String => "str".to_string(),
                PrimitiveType::Int => "int".to_string(),
                PrimitiveType::Float | PrimitiveType::F32 | PrimitiveType::F64 => {
                    "float".to_string()
                }
            },
        }
    }

    fn wrap_list(&self, inner: &str) -> String {
        match self.target {
            TargetLang::Rust => format!("Vec<{inner}>"),
            TargetLang::Python => format!("List[{inner}]"),
        }
    }

    fn wrap_dict(&self, inner: &str) -> String {
        match self.target {
            TargetLang::Rust => format!("BTreeMap<String, {inner}>"),
            TargetLang::Python => format!("Dict[str, {inner}]"),
        }
    }

    fn wrap_optional(&self, inner: &str) -> String {
        match self.target {
            TargetLang::Rust => format!("Option<{inner}>"),
            TargetLang::Python => format!("Optional[{inner}]"),
        }
    }

    fn is_optional_type(&self, ty: &str) -> bool {
        match self.target {
            TargetLang::Rust => ty.starts_with("Option<"),
            TargetLang::Python => ty.starts_with("Optional["),
        }
    }

    fn render_named_type(&self, name: &str, args: &[String]) -> String {
        if args.is_empty() {
            return name.to_string();
        }

        match self.target {
            TargetLang::Rust => format!("{name}<{}>", args.join(", ")),
            TargetLang::Python => format!("{name}[{}]", args.join(", ")),
        }
    }

    fn render_type_params_decl(&self, type_params: &[String]) -> String {
        if type_params.is_empty() {
            String::new()
        } else {
            format!("<{}>", type_params.join(", "))
        }
    }

    fn render_struct_definition(
        &self,
        name: &str,
        type_params: &[String],
        fields: &[(String, String)],
    ) -> String {
        match self.target {
            TargetLang::Rust => {
                let mut out = String::new();
                out.push_str("#[derive(Debug, Clone, Serialize, Deserialize)]\n");
                out.push_str(&format!(
                    "pub struct {}{} {{\n",
                    name,
                    self.render_type_params_decl(type_params)
                ));
                if fields.is_empty() {
                    out.push_str("}\n");
                    return out;
                }
                for (field_name, field_ty) in fields {
                    out.push_str(&format!(
                        "    pub {}: {},\n",
                        sanitize_rust_ident(field_name),
                        field_ty
                    ));
                }
                out.push_str("}\n");
                out
            }
            TargetLang::Python => {
                let mut out = String::new();
                out.push_str("@dataclass\n");
                if type_params.is_empty() {
                    out.push_str(&format!("class {name}:\n"));
                } else {
                    out.push_str(&format!(
                        "class {}(Generic[{}]):\n",
                        name,
                        type_params.join(", ")
                    ));
                }

                if fields.is_empty() {
                    out.push_str("    pass\n");
                    return out;
                }

                for (field_name, field_ty) in fields {
                    out.push_str(&format!(
                        "    {}: {}\n",
                        sanitize_python_ident(field_name),
                        field_ty
                    ));
                }
                out
            }
        }
    }

    fn render_alias_definition(
        &self,
        name: &str,
        type_params: &[String],
        target_ty: &str,
    ) -> String {
        match self.target {
            TargetLang::Rust => format!(
                "pub type {}{} = {};\n",
                name,
                self.render_type_params_decl(type_params),
                target_ty
            ),
            TargetLang::Python => format!("{} = {}\n", name, target_ty),
        }
    }

    fn render_enum_definition(
        &self,
        name: &str,
        type_params: &[String],
        tag_name: &str,
        variants: &[EnumVariant],
    ) -> String {
        match self.target {
            TargetLang::Rust => self.render_rust_enum(name, type_params, tag_name, variants),
            TargetLang::Python => self.render_python_enum(name, type_params, tag_name, variants),
        }
    }

    fn render_rust_enum(
        &self,
        name: &str,
        type_params: &[String],
        tag_name: &str,
        variants: &[EnumVariant],
    ) -> String {
        let mut out = String::new();
        out.push_str("#[derive(Debug, Clone, Serialize, Deserialize)]\n");
        out.push_str(&format!("#[serde(tag = \"{}\")]\n", tag_name));
        out.push_str(&format!(
            "pub enum {}{} {{\n",
            name,
            self.render_type_params_decl(type_params)
        ));

        for variant in variants {
            match variant {
                EnumVariant::Struct { name, fields } if fields.is_empty() => {
                    out.push_str(&format!("    {},\n", name));
                }
                EnumVariant::Struct { name, fields } => {
                    out.push_str(&format!("    {} {{\n", name));
                    for (field_name, field_ty) in fields {
                        out.push_str(&format!(
                            "        {}: {},\n",
                            sanitize_rust_ident(field_name),
                            field_ty
                        ));
                    }
                    out.push_str("    },\n");
                }
                EnumVariant::Tuple { name, ty } => {
                    out.push_str(&format!("    {}({}),\n", name, ty));
                }
            }
        }

        out.push_str("}\n");
        out
    }

    fn render_python_enum(
        &self,
        name: &str,
        type_params: &[String],
        tag_name: &str,
        variants: &[EnumVariant],
    ) -> String {
        let mut out = String::new();
        let generic_clause = if type_params.is_empty() {
            String::new()
        } else {
            format!("(Generic[{}])", type_params.join(", "))
        };

        let mut variant_type_names = Vec::new();

        for variant in variants {
            let variant_name = match variant {
                EnumVariant::Struct {
                    name: variant_name, ..
                }
                | EnumVariant::Tuple {
                    name: variant_name, ..
                } => {
                    format!("{}{}", name, variant_name)
                }
            };

            out.push_str("@dataclass\n");
            out.push_str(&format!("class {}{}:\n", variant_name, generic_clause));

            match variant {
                EnumVariant::Struct { name: _, fields } => {
                    if fields.is_empty() {
                        out.push_str("    pass\n");
                    } else {
                        for (field_name, field_ty) in fields {
                            out.push_str(&format!(
                                "    {}: {}\n",
                                sanitize_python_ident(field_name),
                                field_ty
                            ));
                        }
                    }
                }
                EnumVariant::Tuple { ty, .. } => {
                    out.push_str(&format!("    value: {}\n", ty));
                }
            }

            let variant_literal = match variant {
                EnumVariant::Struct {
                    name: variant_name, ..
                }
                | EnumVariant::Tuple {
                    name: variant_name, ..
                } => variant_name,
            };

            out.push_str(&format!(
                "    {}: ClassVar[Literal[\"{}\"]] = \"{}\"\n\n",
                sanitize_python_ident(tag_name),
                variant_literal,
                variant_literal
            ));

            variant_type_names.push(variant_name);
        }

        out.push_str(&format!(
            "{} = Union[{}]\n",
            name,
            variant_type_names.join(", ")
        ));
        out
    }

    fn compose_output(&self) -> String {
        match self.target {
            TargetLang::Rust => {
                let mut out = String::new();
                out.push_str("use serde::{Deserialize, Serialize};\n");
                out.push_str("use std::collections::BTreeMap;\n\n");
                for (index, definition) in self.definitions.iter().enumerate() {
                    out.push_str(definition);
                    if index + 1 < self.definitions.len() {
                        out.push('\n');
                    }
                }
                if let Some(root_alias) = &self.root_alias {
                    if root_alias == "RootModel" {
                        return out;
                    }
                    if !self.definitions.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(&format!("pub type RootModel = {};\n", root_alias));
                }
                out
            }
            TargetLang::Python => {
                let mut out = String::new();
                out.push_str("from __future__ import annotations\n\n");
                out.push_str("from dataclasses import dataclass\n");
                out.push_str("from typing import Any, ClassVar, Dict, Generic, List, Literal, Optional, TypeVar, Union\n\n");

                if !self.type_vars.is_empty() {
                    for type_var in &self.type_vars {
                        out.push_str(&format!("{} = TypeVar(\"{}\")\n", type_var, type_var));
                    }
                    out.push('\n');
                }

                for (index, definition) in self.definitions.iter().enumerate() {
                    out.push_str(definition);
                    if index + 1 < self.definitions.len() {
                        out.push('\n');
                    }
                }

                if let Some(root_alias) = &self.root_alias {
                    if root_alias == "RootModel" {
                        return out;
                    }
                    if !self.definitions.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(&format!("RootModel = {}\n", root_alias));
                }

                out
            }
        }
    }
}

#[derive(Debug, Clone)]
enum EnumVariant {
    Struct {
        name: String,
        fields: Vec<(String, String)>,
    },
    Tuple {
        name: String,
        ty: String,
    },
}

fn bind_type_params(
    params: &[String],
    args: &[ShapeExpr],
    type_name: &str,
) -> Result<BTreeMap<String, ShapeExpr>> {
    if params.len() != args.len() {
        bail!(
            "type '{}' expects {} generic arguments, got {}",
            type_name,
            params.len(),
            args.len()
        );
    }

    let mut env = BTreeMap::new();
    for (param, arg) in params.iter().zip(args.iter()) {
        env.insert(param.clone(), arg.clone());
    }
    Ok(env)
}

fn substitute_type_params(
    shape: &ShapeExpr,
    env: &BTreeMap<String, ShapeExpr>,
) -> Result<ShapeExpr> {
    match shape {
        ShapeExpr::Primitive(primitive) => Ok(ShapeExpr::Primitive(*primitive)),
        ShapeExpr::List(inner) => Ok(ShapeExpr::List(Box::new(substitute_type_params(
            inner, env,
        )?))),
        ShapeExpr::Dict(inner) => Ok(ShapeExpr::Dict(Box::new(substitute_type_params(
            inner, env,
        )?))),
        ShapeExpr::Optional(inner) => Ok(ShapeExpr::Optional(Box::new(substitute_type_params(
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
        ShapeExpr::TypeParam(name) => Ok(env
            .get(name)
            .cloned()
            .unwrap_or_else(|| ShapeExpr::TypeParam(name.clone()))),
    }
}

fn to_pascal(input: &str) -> String {
    let mut out = String::new();
    for part in input.split('_') {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(chars);
        }
    }
    if out.is_empty() {
        "Generated".to_string()
    } else {
        out
    }
}

fn sanitize_rust_ident(name: &str) -> String {
    const RUST_KEYWORDS: &[&str] = &[
        "as", "break", "const", "continue", "crate", "else", "enum", "extern", "false", "fn",
        "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref",
        "return", "self", "Self", "static", "struct", "super", "trait", "true", "type", "unsafe",
        "use", "where", "while", "async", "await", "dyn", "abstract", "become", "box", "do",
        "final", "macro", "override", "priv", "try", "typeof", "unsized", "virtual", "yield",
    ];

    if RUST_KEYWORDS.contains(&name) {
        format!("r#{name}")
    } else {
        name.to_string()
    }
}

fn sanitize_python_ident(name: &str) -> String {
    const PY_KEYWORDS: &[&str] = &[
        "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class",
        "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global",
        "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return",
        "try", "while", "with", "yield",
    ];

    if PY_KEYWORDS.contains(&name) {
        format!("{name}_")
    } else {
        name.to_string()
    }
}

#[cfg(test)]
mod tests {
    use crate::loader::load_registry;
    use crate::parser::parse_shape_expression;

    use super::{TargetLang, emit_models};

    fn fixture_registry() -> crate::loader::SchemaRegistry {
        let root = std::env::temp_dir().join(format!(
            "akshara-emitter-{}",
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
            custom Wrapper<T> { shape: { value: T }, diff: exact }

            shape Point<T> = { x: T, y: T }

            shape Order = {
                amount: ApproxF32,
                point: Point<ApproxF32>,
                wrapped: Wrapper<ApproxF32>,
                customer: { name: string }
            }
        "#,
        )
        .expect("write schema");

        let registry = load_registry(&schema).expect("load schema");
        std::fs::remove_dir_all(&root).expect("cleanup temp directory");
        registry
    }

    #[test]
    fn emits_rust_models() {
        let registry = fixture_registry();
        let root_shape = parse_shape_expression("Order").expect("parse shape expression");

        let out = emit_models(&registry, &root_shape, TargetLang::Rust).expect("emit rust");
        assert!(out.contains("pub struct Point<T>"));
        assert!(out.contains("pub amount: f32"));
        assert!(out.contains("pub point: Point<f32>"));
        assert!(out.contains("pub struct OrderCustomer"));
        assert!(out.contains("pub struct Wrapper<T>"));
    }

    #[test]
    fn emits_python_models() {
        let registry = fixture_registry();
        let root_shape = parse_shape_expression("Order").expect("parse shape expression");

        let out = emit_models(&registry, &root_shape, TargetLang::Python).expect("emit python");
        assert!(out.contains("class Point(Generic[T]):"));
        assert!(out.contains("amount: float"));
        assert!(out.contains("point: Point[float]"));
        assert!(out.contains("class OrderCustomer:"));
        assert!(out.contains("RootModel = Order"));
    }
}
