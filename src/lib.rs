pub mod ast;
pub mod comparator;
pub mod emitter;
pub mod engine;
pub mod infer;
pub mod loader;
pub mod parser;

pub use emitter::{TargetLang, emit_models};
pub use engine::{DiffIssue, ValidationIssue, diff_root, validate_root};
pub use infer::{infer_shape_from_values, render_shape_module};
pub use loader::{SchemaRegistry, load_registry};
pub use parser::{ParseError, parse_module, parse_shape_expression};

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::{infer_shape_from_values, render_shape_module};

    #[test]
    fn library_surface_supports_schema_inference() {
        let samples = vec![json!({"kind": "created", "id": 1}), json!({"kind": "deleted", "id": 2})];
        let inferred = infer_shape_from_values(&samples);
        let rendered = render_shape_module("Event", &inferred);
        assert!(rendered.contains("shape Event ="));
    }
}
