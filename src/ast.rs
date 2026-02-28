use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct Module {
    pub imports: Vec<String>,
    pub definitions: Vec<Definition>,
}

#[derive(Debug, Clone)]
pub enum Definition {
    Shape(ShapeDef),
    Custom(CustomTypeDef),
}

#[derive(Debug, Clone)]
pub struct ShapeDef {
    pub name: String,
    pub type_params: Vec<String>,
    pub shape: ShapeExpr,
}

#[derive(Debug, Clone)]
pub struct CustomTypeDef {
    pub name: String,
    pub type_params: Vec<String>,
    pub shape: ShapeExpr,
    pub diff: DiffRule,
}

#[derive(Debug, Clone)]
pub enum ShapeExpr {
    Primitive(PrimitiveType),
    List(Box<ShapeExpr>),
    Dict(Box<ShapeExpr>),
    Object(ObjectShape),
    Enum(TaggedEnumShape),
    Optional(Box<ShapeExpr>),
    Ref(TypeRef),
    TypeParam(String),
}

#[derive(Debug, Clone)]
pub struct TypeRef {
    pub name: String,
    pub args: Vec<ShapeExpr>,
}

#[derive(Debug, Clone)]
pub struct ObjectShape {
    pub fields: Vec<ObjectField>,
}

#[derive(Debug, Clone)]
pub struct ObjectField {
    pub name: String,
    pub shape: ShapeExpr,
    pub optional: bool,
}

#[derive(Debug, Clone)]
pub struct TaggedEnumShape {
    pub tag: String,
    pub variants: BTreeMap<String, ShapeExpr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrimitiveType {
    Any,
    Null,
    Bool,
    String,
    Int,
    Float,
    F32,
    F64,
}

impl PrimitiveType {
    pub fn from_ident(name: &str) -> Option<Self> {
        match name {
            "any" => Some(Self::Any),
            "null" => Some(Self::Null),
            "bool" => Some(Self::Bool),
            "string" => Some(Self::String),
            "int" => Some(Self::Int),
            "float" => Some(Self::Float),
            "f32" => Some(Self::F32),
            "f64" => Some(Self::F64),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum DiffRule {
    Exact,
    Approx { decimals: u32 },
    AlwaysDifferent,
    Comparator { name: String },
}

impl Default for DiffRule {
    fn default() -> Self {
        Self::Exact
    }
}
