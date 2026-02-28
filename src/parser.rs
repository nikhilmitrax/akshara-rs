use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::ast::{
    CustomTypeDef, Definition, DiffRule, Module, ObjectField, ObjectShape, PrimitiveType, ShapeDef,
    ShapeExpr, TaggedEnumShape, TypeRef,
};

#[derive(Debug, Clone)]
pub struct ParseError {
    pub message: String,
    pub line: usize,
    pub column: usize,
}

impl ParseError {
    fn new(message: impl Into<String>, line: usize, column: usize) -> Self {
        Self {
            message: message.into(),
            line,
            column,
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}:{}", self.message, self.line, self.column)
    }
}

impl std::error::Error for ParseError {}

#[derive(Debug, Clone)]
enum TokenKind {
    Ident(String),
    StringLit(String),
    Number(String),
    Symbol(char),
    Eof,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    line: usize,
    column: usize,
}

impl Token {
    fn eof(line: usize, column: usize) -> Self {
        Self {
            kind: TokenKind::Eof,
            line,
            column,
        }
    }
}

struct Lexer<'a> {
    chars: std::iter::Peekable<std::str::Chars<'a>>,
    line: usize,
    column: usize,
}

impl<'a> Lexer<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            chars: input.chars().peekable(),
            line: 1,
            column: 1,
        }
    }

    fn bump(&mut self) -> Option<char> {
        let next = self.chars.next()?;
        if next == '\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(next)
    }

    fn peek(&mut self) -> Option<char> {
        self.chars.peek().copied()
    }

    fn tokenize(mut self) -> Result<Vec<Token>, ParseError> {
        let mut tokens = Vec::new();

        while let Some(ch) = self.peek() {
            if ch.is_whitespace() {
                self.bump();
                continue;
            }

            if ch == '#' {
                self.skip_line_comment();
                continue;
            }

            if ch == '/' {
                let line = self.line;
                let column = self.column;
                self.bump();
                if self.peek() == Some('/') {
                    self.bump();
                    self.skip_line_comment();
                    continue;
                }
                return Err(ParseError::new("unexpected '/'", line, column));
            }

            if is_ident_start(ch) {
                tokens.push(self.lex_ident());
                continue;
            }

            if ch.is_ascii_digit() {
                tokens.push(self.lex_number());
                continue;
            }

            if ch == '"' {
                tokens.push(self.lex_string()?);
                continue;
            }

            let line = self.line;
            let column = self.column;
            if "{}[]():,;=?<>".contains(ch) {
                self.bump();
                tokens.push(Token {
                    kind: TokenKind::Symbol(ch),
                    line,
                    column,
                });
                continue;
            }

            return Err(ParseError::new(
                format!("unexpected character '{ch}'"),
                line,
                column,
            ));
        }

        tokens.push(Token::eof(self.line, self.column));
        Ok(tokens)
    }

    fn skip_line_comment(&mut self) {
        while let Some(ch) = self.peek() {
            self.bump();
            if ch == '\n' {
                break;
            }
        }
    }

    fn lex_ident(&mut self) -> Token {
        let line = self.line;
        let column = self.column;
        let mut buf = String::new();
        while let Some(ch) = self.peek() {
            if is_ident_continue(ch) {
                buf.push(ch);
                self.bump();
            } else {
                break;
            }
        }
        Token {
            kind: TokenKind::Ident(buf),
            line,
            column,
        }
    }

    fn lex_number(&mut self) -> Token {
        let line = self.line;
        let column = self.column;
        let mut buf = String::new();
        while let Some(ch) = self.peek() {
            if ch.is_ascii_digit() {
                buf.push(ch);
                self.bump();
            } else {
                break;
            }
        }
        Token {
            kind: TokenKind::Number(buf),
            line,
            column,
        }
    }

    fn lex_string(&mut self) -> Result<Token, ParseError> {
        let line = self.line;
        let column = self.column;
        self.bump();

        let mut buf = String::new();

        while let Some(ch) = self.bump() {
            match ch {
                '"' => {
                    return Ok(Token {
                        kind: TokenKind::StringLit(buf),
                        line,
                        column,
                    });
                }
                '\\' => {
                    let escaped = self.bump().ok_or_else(|| {
                        ParseError::new("unterminated string escape", self.line, self.column)
                    })?;
                    let value = match escaped {
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        '"' => '"',
                        '\\' => '\\',
                        _ => {
                            return Err(ParseError::new(
                                format!("unsupported escape \\{escaped}"),
                                self.line,
                                self.column,
                            ));
                        }
                    };
                    buf.push(value);
                }
                _ => buf.push(ch),
            }
        }

        Err(ParseError::new("unterminated string", line, column))
    }
}

fn is_ident_start(ch: char) -> bool {
    ch == '_' || ch.is_ascii_alphabetic()
}

fn is_ident_continue(ch: char) -> bool {
    is_ident_start(ch) || ch.is_ascii_digit()
}

pub fn parse_module(source: &str) -> Result<Module, ParseError> {
    let tokens = Lexer::new(source).tokenize()?;
    Parser::new(tokens).parse_module()
}

pub fn parse_shape_expression(source: &str) -> Result<ShapeExpr, ParseError> {
    let tokens = Lexer::new(source).tokenize()?;
    let mut parser = Parser::new(tokens);
    let expr = parser.parse_shape_expr()?;
    if !parser.is_eof() {
        let token = parser.current();
        return Err(ParseError::new(
            "expected end of expression",
            token.line,
            token.column,
        ));
    }
    Ok(expr)
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
    active_type_params: BTreeSet<String>,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            index: 0,
            active_type_params: BTreeSet::new(),
        }
    }

    fn parse_module(&mut self) -> Result<Module, ParseError> {
        let mut imports = Vec::new();
        let mut definitions = Vec::new();

        while !self.is_eof() {
            if self.check_keyword("import") {
                imports.push(self.parse_import()?);
                self.consume_symbol(';');
                continue;
            }

            if self.check_keyword("shape") {
                definitions.push(Definition::Shape(self.parse_shape_definition()?));
                self.consume_symbol(';');
                continue;
            }

            if self.check_keyword("custom") {
                definitions.push(Definition::Custom(self.parse_custom_definition()?));
                self.consume_symbol(';');
                continue;
            }

            let token = self.current();
            return Err(ParseError::new(
                "expected import, shape, or custom",
                token.line,
                token.column,
            ));
        }

        Ok(Module {
            imports,
            definitions,
        })
    }

    fn parse_import(&mut self) -> Result<String, ParseError> {
        self.expect_keyword("import")?;
        let token = self.advance();
        match &token.kind {
            TokenKind::StringLit(value) => Ok(value.clone()),
            _ => Err(ParseError::new(
                "expected a string literal after import",
                token.line,
                token.column,
            )),
        }
    }

    fn parse_shape_definition(&mut self) -> Result<ShapeDef, ParseError> {
        self.expect_keyword("shape")?;
        let name = self.expect_ident()?;
        let type_params = self.parse_type_param_list()?;

        self.expect_symbol('=')?;

        let shape = self.with_type_params(&type_params, |parser| parser.parse_shape_expr())?;

        Ok(ShapeDef {
            name,
            type_params,
            shape,
        })
    }

    fn parse_custom_definition(&mut self) -> Result<CustomTypeDef, ParseError> {
        self.expect_keyword("custom")?;
        let name = self.expect_ident()?;
        let type_params = self.parse_type_param_list()?;

        self.expect_symbol('{')?;

        let (shape, diff) = self.with_type_params(&type_params, |parser| {
            let mut shape = None;
            let mut diff = DiffRule::Exact;

            while !parser.consume_symbol('}') {
                let key = parser.expect_ident()?;
                parser.expect_symbol(':')?;

                match key.as_str() {
                    "shape" => {
                        shape = Some(parser.parse_shape_expr()?);
                    }
                    "diff" => {
                        diff = parser.parse_diff_rule()?;
                    }
                    _ => {
                        let token = parser.current();
                        return Err(ParseError::new(
                            format!("unknown custom field '{key}'"),
                            token.line,
                            token.column,
                        ));
                    }
                }

                parser.consume_symbol(',');
            }

            let shape = shape.ok_or_else(|| {
                let token = parser.current();
                ParseError::new("custom type is missing a shape", token.line, token.column)
            })?;

            Ok((shape, diff))
        })?;

        Ok(CustomTypeDef {
            name,
            type_params,
            shape,
            diff,
        })
    }

    fn parse_diff_rule(&mut self) -> Result<DiffRule, ParseError> {
        let name = self.expect_ident()?;
        match name.as_str() {
            "exact" => Ok(DiffRule::Exact),
            "always_different" => Ok(DiffRule::AlwaysDifferent),
            "approx" => {
                self.expect_symbol('(')?;
                let decimals_token = self.advance();
                let decimals = match &decimals_token.kind {
                    TokenKind::Number(raw) => raw.parse::<u32>().map_err(|_| {
                        ParseError::new(
                            "invalid number in approx(...)",
                            decimals_token.line,
                            decimals_token.column,
                        )
                    })?,
                    _ => {
                        return Err(ParseError::new(
                            "approx(...) expects a number",
                            decimals_token.line,
                            decimals_token.column,
                        ));
                    }
                };
                self.expect_symbol(')')?;
                Ok(DiffRule::Approx { decimals })
            }
            "comparator" => {
                self.expect_symbol('(')?;
                let token = self.advance();
                let comparator_name = match &token.kind {
                    TokenKind::StringLit(value) => value.clone(),
                    _ => {
                        return Err(ParseError::new(
                            "comparator(...) expects a string literal",
                            token.line,
                            token.column,
                        ));
                    }
                };
                self.expect_symbol(')')?;
                Ok(DiffRule::Comparator {
                    name: comparator_name,
                })
            }
            _ => {
                let token = self.current();
                Err(ParseError::new(
                    format!("unknown diff rule '{name}'"),
                    token.line,
                    token.column,
                ))
            }
        }
    }

    fn parse_shape_expr(&mut self) -> Result<ShapeExpr, ParseError> {
        if self.consume_symbol('{') {
            return self.parse_object_shape();
        }

        if self.consume_symbol('[') {
            let inner = self.parse_shape_expr()?;
            self.expect_symbol(']')?;
            return Ok(ShapeExpr::List(Box::new(inner)));
        }

        if self.check_keyword("dict") {
            self.expect_keyword("dict")?;
            self.expect_symbol('<')?;
            let inner = self.parse_shape_expr()?;
            self.expect_symbol('>')?;
            return Ok(ShapeExpr::Dict(Box::new(inner)));
        }

        if self.check_keyword("optional") {
            self.expect_keyword("optional")?;
            self.expect_symbol('<')?;
            let inner = self.parse_shape_expr()?;
            self.expect_symbol('>')?;
            return Ok(ShapeExpr::Optional(Box::new(inner)));
        }

        if self.check_keyword("enum") {
            return self.parse_enum_shape();
        }

        let ident = self.expect_ident()?;
        let type_args = self.parse_type_arg_list()?;

        if let Some(primitive) = PrimitiveType::from_ident(&ident) {
            if !type_args.is_empty() {
                let token = self.current();
                return Err(ParseError::new(
                    format!("primitive type '{ident}' cannot have type arguments"),
                    token.line,
                    token.column,
                ));
            }
            return Ok(ShapeExpr::Primitive(primitive));
        }

        if self.active_type_params.contains(&ident) {
            if !type_args.is_empty() {
                let token = self.current();
                return Err(ParseError::new(
                    format!("type parameter '{ident}' cannot have type arguments"),
                    token.line,
                    token.column,
                ));
            }
            return Ok(ShapeExpr::TypeParam(ident));
        }

        Ok(ShapeExpr::Ref(TypeRef {
            name: ident,
            args: type_args,
        }))
    }

    fn parse_object_shape(&mut self) -> Result<ShapeExpr, ParseError> {
        let mut fields = Vec::new();

        while !self.consume_symbol('}') {
            let name = self.expect_ident()?;
            let optional = self.consume_symbol('?');
            self.expect_symbol(':')?;
            let shape = self.parse_shape_expr()?;
            fields.push(ObjectField {
                name,
                shape,
                optional,
            });
            self.consume_symbol(',');
        }

        Ok(ShapeExpr::Object(ObjectShape { fields }))
    }

    fn parse_enum_shape(&mut self) -> Result<ShapeExpr, ParseError> {
        self.expect_keyword("enum")?;
        self.expect_symbol('(')?;
        self.expect_keyword("tag")?;
        self.expect_symbol('=')?;

        let tag_token = self.advance();
        let tag = match &tag_token.kind {
            TokenKind::StringLit(value) => value.clone(),
            _ => {
                return Err(ParseError::new(
                    "enum tag must be a string literal",
                    tag_token.line,
                    tag_token.column,
                ));
            }
        };

        self.expect_symbol(')')?;
        self.expect_symbol('{')?;

        let mut variants = BTreeMap::new();

        while !self.consume_symbol('}') {
            let variant = self.expect_ident()?;
            self.expect_symbol(':')?;
            let shape = self.parse_shape_expr()?;
            if variants.insert(variant.clone(), shape).is_some() {
                let token = self.current();
                return Err(ParseError::new(
                    format!("duplicate enum variant '{variant}'"),
                    token.line,
                    token.column,
                ));
            }
            self.consume_symbol(',');
        }

        Ok(ShapeExpr::Enum(TaggedEnumShape { tag, variants }))
    }

    fn parse_type_param_list(&mut self) -> Result<Vec<String>, ParseError> {
        if !self.consume_symbol('<') {
            return Ok(Vec::new());
        }

        let mut params = Vec::new();
        let mut seen = BTreeSet::new();

        loop {
            let name = self.expect_ident()?;
            if !seen.insert(name.clone()) {
                let token = self.current();
                return Err(ParseError::new(
                    format!("duplicate type parameter '{name}'"),
                    token.line,
                    token.column,
                ));
            }
            params.push(name);

            if self.consume_symbol('>') {
                break;
            }
            self.expect_symbol(',')?;
        }

        Ok(params)
    }

    fn parse_type_arg_list(&mut self) -> Result<Vec<ShapeExpr>, ParseError> {
        if !self.consume_symbol('<') {
            return Ok(Vec::new());
        }

        let mut args = Vec::new();

        loop {
            args.push(self.parse_shape_expr()?);
            if self.consume_symbol('>') {
                break;
            }
            self.expect_symbol(',')?;
        }

        Ok(args)
    }

    fn with_type_params<T>(
        &mut self,
        params: &[String],
        parser: impl FnOnce(&mut Parser) -> Result<T, ParseError>,
    ) -> Result<T, ParseError> {
        let prev = std::mem::take(&mut self.active_type_params);
        self.active_type_params = params.iter().cloned().collect();

        let result = parser(self);
        self.active_type_params = prev;
        result
    }

    fn check_keyword(&self, expected: &str) -> bool {
        matches!(&self.current().kind, TokenKind::Ident(actual) if actual == expected)
    }

    fn expect_keyword(&mut self, expected: &str) -> Result<(), ParseError> {
        if !self.check_keyword(expected) {
            let token = self.current();
            return Err(ParseError::new(
                format!("expected keyword '{expected}'"),
                token.line,
                token.column,
            ));
        }
        self.advance();
        Ok(())
    }

    fn expect_ident(&mut self) -> Result<String, ParseError> {
        let token = self.advance();
        match &token.kind {
            TokenKind::Ident(value) => Ok(value.clone()),
            _ => Err(ParseError::new(
                "expected identifier",
                token.line,
                token.column,
            )),
        }
    }

    fn expect_symbol(&mut self, symbol: char) -> Result<(), ParseError> {
        if self.consume_symbol(symbol) {
            Ok(())
        } else {
            let token = self.current();
            Err(ParseError::new(
                format!("expected '{symbol}'"),
                token.line,
                token.column,
            ))
        }
    }

    fn consume_symbol(&mut self, symbol: char) -> bool {
        if matches!(self.current().kind, TokenKind::Symbol(actual) if actual == symbol) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn is_eof(&self) -> bool {
        matches!(self.current().kind, TokenKind::Eof)
    }

    fn current(&self) -> &Token {
        &self.tokens[self.index]
    }

    fn advance(&mut self) -> &Token {
        let idx = self.index;
        if !self.is_eof() {
            self.index += 1;
        }
        &self.tokens[idx]
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_module, parse_shape_expression};

    #[test]
    fn parses_generics_and_comparators() {
        let source = r#"
            import "common.shape";

            custom ApproxF32 {
                shape: f32,
                diff: comparator("approx_2dp"),
            }

            shape Point<T> = { x: T, y: T }
            shape Poly<T> = { points: [Point<T>] }
            custom Wrapped<T> { shape: { value: T }, diff: exact }

            shape User = {
                id: int,
                attrs: dict<string>,
                points: [Poly<ApproxF32>],
            }
        "#;

        let module = parse_module(source).expect("should parse");
        assert_eq!(module.imports.len(), 1);
        assert_eq!(module.definitions.len(), 5);
    }

    #[test]
    fn parses_inline_shape_expression() {
        let expr = parse_shape_expression("Poly<Point<f32>>").expect("expression should parse");
        let text = format!("{expr:?}");
        assert!(text.contains("Poly"));
    }
}
