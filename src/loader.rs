use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

use crate::ast::{CustomTypeDef, Definition, DiffRule, ShapeDef, ShapeExpr, TypeRef};
use crate::comparator;
use crate::parser::parse_module;

#[derive(Debug, Clone)]
pub struct SchemaRegistry {
    pub shapes: BTreeMap<String, ShapeDef>,
    pub customs: BTreeMap<String, CustomTypeDef>,
}

impl SchemaRegistry {
    pub fn resolve_shape(&self, name: &str) -> Option<&ShapeDef> {
        self.shapes.get(name)
    }

    pub fn resolve_custom(&self, name: &str) -> Option<&CustomTypeDef> {
        self.customs.get(name)
    }

    pub fn has_type(&self, name: &str) -> bool {
        self.shapes.contains_key(name) || self.customs.contains_key(name)
    }
}

pub fn load_registry(entry_file: &Path) -> Result<SchemaRegistry> {
    let mut loader = Loader {
        visited: BTreeSet::new(),
        registry: SchemaRegistry {
            shapes: BTreeMap::new(),
            customs: BTreeMap::new(),
        },
    };
    loader.load_file(entry_file)?;
    validate_registry(&loader.registry)?;
    Ok(loader.registry)
}

struct Loader {
    visited: BTreeSet<PathBuf>,
    registry: SchemaRegistry,
}

impl Loader {
    fn load_file(&mut self, path: &Path) -> Result<()> {
        let canonical = fs::canonicalize(path)
            .with_context(|| format!("failed to open schema file {}", path.display()))?;

        if self.visited.contains(&canonical) {
            return Ok(());
        }
        self.visited.insert(canonical.clone());

        let source = fs::read_to_string(&canonical)
            .with_context(|| format!("failed to read schema file {}", canonical.display()))?;

        let module =
            parse_module(&source).map_err(|e| anyhow!("{} in {}", e, canonical.display()))?;

        let base_dir = canonical
            .parent()
            .ok_or_else(|| anyhow!("schema file has no parent directory"))?;

        for import in &module.imports {
            let import_path = base_dir.join(import);
            self.load_file(&import_path).with_context(|| {
                format!("while importing '{import}' from {}", canonical.display())
            })?;
        }

        for definition in module.definitions {
            match definition {
                Definition::Shape(def) => {
                    if self.registry.has_type(&def.name) {
                        bail!(
                            "duplicate type definition '{}', seen in {}",
                            def.name,
                            canonical.display()
                        );
                    }
                    self.registry.shapes.insert(def.name.clone(), def);
                }
                Definition::Custom(def) => {
                    if self.registry.has_type(&def.name) {
                        bail!(
                            "duplicate type definition '{}', seen in {}",
                            def.name,
                            canonical.display()
                        );
                    }
                    if let DiffRule::Comparator { name } = &def.diff {
                        if !comparator::is_registered(name) {
                            let supported = comparator::registered_names().join(", ");
                            bail!(
                                "unknown comparator '{}' in custom type '{}'; supported comparators: {}",
                                name,
                                def.name,
                                supported
                            );
                        }
                    }
                    self.registry.customs.insert(def.name.clone(), def);
                }
            }
        }

        Ok(())
    }
}

fn validate_registry(registry: &SchemaRegistry) -> Result<()> {
    for shape in registry.shapes.values() {
        let mut params = BTreeSet::new();
        for param in &shape.type_params {
            params.insert(param.clone());
        }
        validate_shape_expr(registry, &shape.shape, &params)
            .with_context(|| format!("in shape '{}'<...>", shape.name))?;
    }

    for custom in registry.customs.values() {
        let mut params = BTreeSet::new();
        for param in &custom.type_params {
            params.insert(param.clone());
        }
        validate_shape_expr(registry, &custom.shape, &params)
            .with_context(|| format!("in custom '{}'<...>", custom.name))?;
    }

    Ok(())
}

fn validate_shape_expr(
    registry: &SchemaRegistry,
    expr: &ShapeExpr,
    type_params: &BTreeSet<String>,
) -> Result<()> {
    match expr {
        ShapeExpr::Primitive(_) => Ok(()),
        ShapeExpr::List(inner) | ShapeExpr::Dict(inner) | ShapeExpr::Optional(inner) => {
            validate_shape_expr(registry, inner, type_params)
        }
        ShapeExpr::Object(obj) => {
            for field in &obj.fields {
                validate_shape_expr(registry, &field.shape, type_params)
                    .with_context(|| format!("in object field '{}'", field.name))?;
            }
            Ok(())
        }
        ShapeExpr::Enum(tagged_enum) => {
            for (variant, shape) in &tagged_enum.variants {
                validate_shape_expr(registry, shape, type_params)
                    .with_context(|| format!("in enum variant '{variant}'"))?;
            }
            Ok(())
        }
        ShapeExpr::TypeParam(name) => {
            if !type_params.contains(name) {
                bail!("unknown type parameter '{name}'")
            }
            Ok(())
        }
        ShapeExpr::Ref(type_ref) => {
            validate_type_ref(registry, type_ref, type_params)?;
            for arg in &type_ref.args {
                validate_shape_expr(registry, arg, type_params)
                    .with_context(|| format!("in type argument of '{}'<...>", type_ref.name))?;
            }
            Ok(())
        }
    }
}

fn validate_type_ref(
    registry: &SchemaRegistry,
    type_ref: &TypeRef,
    _type_params: &BTreeSet<String>,
) -> Result<()> {
    if let Some(shape) = registry.resolve_shape(&type_ref.name) {
        if shape.type_params.len() != type_ref.args.len() {
            bail!(
                "type '{}' expects {} generic arguments, got {}",
                type_ref.name,
                shape.type_params.len(),
                type_ref.args.len()
            );
        }
        return Ok(());
    }

    if let Some(custom) = registry.resolve_custom(&type_ref.name) {
        if custom.type_params.len() != type_ref.args.len() {
            bail!(
                "type '{}' expects {} generic arguments, got {}",
                type_ref.name,
                custom.type_params.len(),
                type_ref.args.len()
            );
        }
        return Ok(());
    }

    bail!("unknown type reference '{}'<...>", type_ref.name)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::load_registry;

    #[test]
    fn loads_imported_files_and_generics() {
        let root = std::env::temp_dir().join(format!(
            "akshara-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("time")
                .as_nanos()
        ));
        fs::create_dir_all(&root).expect("create temp folder");

        let common = root.join("common.shape");
        let main = root.join("main.shape");

        fs::write(
            &common,
            r#"
            custom ApproxF32 { shape: f32, diff: comparator("approx_2dp") }
            shape Point<T> = { x: T, y: T }
        "#,
        )
        .expect("write common");

        fs::write(
            &main,
            r#"
            import "common.shape"
            shape Root = { score: ApproxF32, p: Point<f32> }
        "#,
        )
        .expect("write main");

        let registry = load_registry(&main).expect("registry should load");
        assert!(registry.shapes.contains_key("Root"));
        assert!(registry.shapes.contains_key("Point"));
        assert!(registry.customs.contains_key("ApproxF32"));

        fs::remove_dir_all(&root).expect("cleanup temp folder");
    }

    #[test]
    fn rejects_unknown_comparator() {
        let root = std::env::temp_dir().join(format!(
            "akshara-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("time")
                .as_nanos()
        ));
        fs::create_dir_all(&root).expect("create temp folder");
        let schema = root.join("schema.shape");

        fs::write(
            &schema,
            r#"
            custom Bad { shape: f32, diff: comparator("does_not_exist") }
            shape Root = { v: Bad }
        "#,
        )
        .expect("write schema");

        let err = load_registry(&schema).expect_err("registry should fail");
        assert!(err.to_string().contains("unknown comparator"));

        fs::remove_dir_all(&root).expect("cleanup temp folder");
    }
}
