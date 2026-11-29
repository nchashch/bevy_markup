//! Bounded recursive-descent & Pratt template parser (ADR 0053).
//!
//! Enforces compile-time bounds on source size, token count, AST node count,
//! expression depth, and block nesting depth so untrusted templates never
//! overflow a 2 MB worker thread or blow up memory.

use std::collections::HashMap;

use super::lexer::{self, Chunk, Token};
use super::{TemplateError, TemplateValue};

/// Compile-time bounds enforced on every template parsed into a `TemplateSet`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseLimits {
    pub max_source_bytes: usize,
    pub max_tokens: usize,
    pub max_ast_nodes: usize,
    pub max_expr_depth: usize,
    pub max_block_depth: usize,
}

impl Default for ParseLimits {
    fn default() -> Self {
        Self {
            max_source_bytes: 2 << 20, // 2 MiB
            max_tokens: 262_144,
            max_ast_nodes: 65_536,
            max_expr_depth: 32,
            max_block_depth: 32,
        }
    }
}

/// A compiled template ready for zero-allocation evaluation.
#[derive(Clone, Debug)]
pub struct CompiledTemplate {
    pub extends: Option<String>,
    pub blocks: HashMap<String, Vec<Node>>,
    pub macros: HashMap<String, MacroDef>,
    pub body: Vec<Node>,
}

#[derive(Clone, Debug)]
pub struct MacroDef {
    pub params: Vec<MacroParam>,
    pub body: Vec<Node>,
}

#[derive(Clone, Debug)]
pub struct MacroParam {
    pub name: String,
    pub default: Option<Literal>,
}

#[derive(Clone, Debug)]
pub enum Node {
    Text(String),
    Emit {
        expr: Expr,
        mode: EmitMode,
    },
    /// `{{ json(k=expr, ...) }}` — streams compact JSON directly to output.
    EmitJsonObject(Vec<(String, Expr)>),
    /// `{{ macro(args...) }}` or `{{ ns.macro(args...) }}`.
    EmitMacroCall {
        namespace: Option<String>,
        name: String,
        args: Vec<CallArg>,
    },
    /// `{{ caller() }}` inside a `{% macro %}` called via `{% call %}`.
    EmitCaller,
    /// `{{ t("key", a=x) }}` (`fallback: None`) or `{% t "key" a=x %}...{% endt %}`.
    Fluent {
        key: Expr,
        args: Vec<(String, Expr)>,
        fallback: Option<Vec<Node>>,
    },
    If {
        branches: Vec<(Expr, Vec<Node>)>,
        else_body: Vec<Node>,
    },
    For {
        vars: Vec<String>,
        iter: ForIter,
        body: Vec<Node>,
        else_body: Vec<Node>,
    },
    Include(String),
    Block {
        name: String,
        body: Vec<Node>,
    },
    Import {
        path: String,
        alias: String,
    },
    FromImport {
        path: String,
        names: Vec<(String, String)>,
    },
    Call {
        namespace: Option<String>,
        name: String,
        args: Vec<CallArg>,
        body: Vec<Node>,
    },
    Break,
    Continue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmitMode {
    HtmlEscaped,
    Raw,
    Json,
}

#[derive(Clone, Debug)]
pub enum CallArg {
    Positional(Expr),
    Named(String, Expr),
}

/// What a `{% for %}` loop may iterate over (no variable-built collections).
#[derive(Clone, Debug)]
pub enum ForIter {
    Expr(Expr),
    Range { start: Option<Expr>, end: Expr },
    /// Literal-only static list in a `for` header (e.g. `["a", "b"]`).
    StaticList(Vec<TemplateValue>),
}

/// A constant scalar literal.
#[derive(Clone, Debug, PartialEq)]
pub enum Literal {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

impl Literal {
    pub fn into_value(self) -> TemplateValue {
        match self {
            Self::Null => TemplateValue::Null,
            Self::Bool(b) => TemplateValue::Bool(b),
            Self::Int(n) => TemplateValue::Int(n),
            Self::Float(f) => TemplateValue::Float(f),
            Self::Str(s) => TemplateValue::Str(s),
        }
    }
}

/// A read-only expression that evaluates to a borrowed context ref or scalar.
#[derive(Clone, Debug)]
pub enum Expr {
    Literal(Literal),
    Ident(String),
    Field(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    BinOp {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    IsDefined {
        expr: Box<Expr>,
        negated: bool,
    },
    Len(Box<Expr>),
    Default {
        expr: Box<Expr>,
        fallback: Box<Expr>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

/// Parses `source` into a [`CompiledTemplate`] under `limits`.
pub fn parse(
    name: &str,
    source: &str,
    limits: ParseLimits,
) -> Result<CompiledTemplate, TemplateError> {
    let chunks = lexer::lex(name, source, limits.max_source_bytes, limits.max_tokens)?;
    let mut parser = TemplateParser {
        name,
        chunks: &chunks,
        pos: 0,
        limits,
        nodes_used: 0,
        extends: None,
        blocks: HashMap::new(),
        macros: HashMap::new(),
    };
    let body = parser.parse_nodes(0, &[])?;
    Ok(CompiledTemplate {
        extends: parser.extends,
        blocks: parser.blocks,
        macros: parser.macros,
        body,
    })
}

struct TemplateParser<'a> {
    name: &'a str,
    chunks: &'a [Chunk],
    pos: usize,
    limits: ParseLimits,
    nodes_used: usize,
    extends: Option<String>,
    blocks: HashMap<String, Vec<Node>>,
    macros: HashMap<String, MacroDef>,
}

impl<'a> TemplateParser<'a> {
    fn syntax(&self, msg: impl std::fmt::Display) -> TemplateError {
        TemplateError::syntax(format!("{}: {msg}", self.name))
    }

    fn limit(&self, msg: impl std::fmt::Display) -> TemplateError {
        TemplateError::limit(format!("{}: {msg}", self.name))
    }

    fn take_node(&mut self) -> Result<(), TemplateError> {
        if self.nodes_used >= self.limits.max_ast_nodes {
            return Err(self.limit(format!(
                "template exceeds MAX_AST_NODES ({})",
                self.limits.max_ast_nodes
            )));
        }
        self.nodes_used += 1;
        Ok(())
    }

    fn next_tag_tokens(&mut self) -> &'a [Token] {
        let Chunk::Tag(tokens) = &self.chunks[self.pos] else {
            unreachable!()
        };
        self.pos += 1;
        tokens
    }

    fn parse_nodes(&mut self, depth: usize, stop_at: &[&str]) -> Result<Vec<Node>, TemplateError> {
        if depth > self.limits.max_block_depth {
            return Err(self.limit(format!(
                "template nesting exceeds MAX_BLOCK_DEPTH ({})",
                self.limits.max_block_depth
            )));
        }
        let mut nodes = Vec::new();
        while self.pos < self.chunks.len() {
            match &self.chunks[self.pos] {
                Chunk::Text(text) => {
                    self.take_node()?;
                    nodes.push(Node::Text(text.clone()));
                    self.pos += 1;
                }
                Chunk::Expr(tokens) => {
                    self.pos += 1;
                    nodes.push(self.parse_emit_chunk(tokens)?);
                }
                Chunk::Tag(tokens) => {
                    let Some(Token::Ident(kw)) = tokens.first() else {
                        return Err(self.syntax("expected keyword after `{%`"));
                    };
                    if stop_at.contains(&kw.as_str()) {
                        return Ok(nodes);
                    }
                    self.pos += 1;
                    if let Some(node) = self.parse_tag(depth, kw, &tokens[1..])? {
                        nodes.push(node);
                    }
                }
            }
        }
        if !stop_at.is_empty() {
            return Err(self.syntax(format!("unclosed block (expected one of {stop_at:?})")));
        }
        Ok(nodes)
    }

    fn parse_emit_chunk(&mut self, tokens: &[Token]) -> Result<Node, TemplateError> {
        self.take_node()?;
        if tokens.is_empty() {
            return Err(self.syntax("empty `{{ }}` expression"));
        }
        if matches!(tokens, [Token::Ident(id), Token::LParen, Token::RParen] if id == "caller") {
            return Ok(Node::EmitCaller);
        }
        let mut ep = ExprParser::new(self.name, tokens, self.limits, &mut self.nodes_used);

        // `{{ json(k=v, ...) }}`
        if matches!(tokens, [Token::Ident(id), Token::LParen, ..] if id == "json") {
            ep.pos = 2;
            let pairs = ep.parse_named_args(true)?;
            ep.expect(&Token::RParen, "`)` after json() arguments")?;
            ep.expect_end()?;
            return Ok(Node::EmitJsonObject(pairs));
        }

        // `{{ t("key", a=x, ...) }}`
        if matches!(tokens, [Token::Ident(id), Token::LParen, ..] if id == "t") {
            ep.pos = 2;
            let key = ep.parse_expr(0)?;
            let args = if ep.eat(&Token::Comma) {
                ep.parse_named_args(true)?
            } else {
                Vec::new()
            };
            ep.expect(&Token::RParen, "`)` after t() arguments")?;
            ep.expect_end()?;
            return Ok(Node::Fluent {
                key,
                args,
                fallback: None,
            });
        }

        // `{{ [ns.]macro(...) }}`
        if let Some((namespace, name, call_start)) = detect_macro_call(tokens) {
            ep.pos = call_start;
            let args = ep.parse_call_args()?;
            ep.expect_end()?;
            return Ok(Node::EmitMacroCall {
                namespace,
                name,
                args,
            });
        }

        // General expression with optional terminal output filter (`| raw`, `| safe`, `| json`).
        let expr = ep.parse_expr(0)?;
        let mut mode = EmitMode::HtmlEscaped;
        while ep.eat(&Token::Pipe) {
            let filter = ep.expect_ident("filter name")?;
            match filter.as_str() {
                "raw" | "safe" => mode = EmitMode::Raw,
                "json" => mode = EmitMode::Json,
                "length" => return Err(self.syntax("unexpected `| length` after output filter")),
                other => {
                    return Err(self.syntax(format!(
                        "unsupported filter `|{other}` — transform data in Rust (`TemplateContext`) or Fluent (ADR 0053)"
                    )));
                }
            }
        }
        ep.expect_end()?;
        Ok(Node::Emit { expr, mode })
    }

    fn parse_tag(
        &mut self,
        depth: usize,
        kw: &str,
        rest: &'a [Token],
    ) -> Result<Option<Node>, TemplateError> {
        match kw {
            "if" => {
                self.take_node()?;
                let cond = self.parse_single_expr(rest)?;
                let mut branches = vec![(cond, self.parse_nodes(depth + 1, &["elif", "else", "endif"])?)];
                let mut else_body = Vec::new();
                loop {
                    let next = self.next_tag_tokens();
                    let Token::Ident(next_kw) = &next[0] else {
                        unreachable!()
                    };
                    match next_kw.as_str() {
                        "elif" => {
                            let cond = self.parse_single_expr(&next[1..])?;
                            let body = self.parse_nodes(depth + 1, &["elif", "else", "endif"])?;
                            branches.push((cond, body));
                        }
                        "else" => {
                            if next.len() > 1 {
                                return Err(self.syntax("unexpected tokens after `else`"));
                            }
                            else_body = self.parse_nodes(depth + 1, &["endif"])?;
                            self.pos += 1;
                            break;
                        }
                        "endif" => break,
                        _ => unreachable!(),
                    }
                }
                Ok(Some(Node::If {
                    branches,
                    else_body,
                }))
            }
            "for" => {
                self.take_node()?;
                let (vars, iter) = self.parse_for_header(rest)?;
                let body = self.parse_nodes(depth + 1, &["else", "endfor"])?;
                let next = self.next_tag_tokens();
                let else_body = if matches!(&next[0], Token::Ident(s) if s == "else") {
                    let b = self.parse_nodes(depth + 1, &["endfor"])?;
                    self.pos += 1;
                    b
                } else {
                    Vec::new()
                };
                Ok(Some(Node::For {
                    vars,
                    iter,
                    body,
                    else_body,
                }))
            }
            "break" | "continue" => {
                if !rest.is_empty() {
                    return Err(self.syntax(format!("unexpected tokens after `{kw}`")));
                }
                self.take_node()?;
                Ok(Some(if kw == "break" {
                    Node::Break
                } else {
                    Node::Continue
                }))
            }
            "include" => {
                self.take_node()?;
                match rest {
                    [Token::Str(path)] => Ok(Some(Node::Include(path.clone()))),
                    _ => Err(self.syntax("`include` takes a single string literal path")),
                }
            }
            "extends" => {
                if self.extends.is_some() {
                    return Err(self.syntax("duplicate `extends` tag"));
                }
                match rest {
                    [Token::Str(path)] => {
                        self.extends = Some(path.clone());
                        Ok(None)
                    }
                    _ => Err(self.syntax("`extends` takes a single string literal path")),
                }
            }
            "block" => {
                self.take_node()?;
                let [Token::Ident(name)] = rest else {
                    return Err(self.syntax("`block` requires a single identifier name"));
                };
                let body = self.parse_nodes(depth + 1, &["endblock"])?;
                self.pos += 1;
                self.blocks.insert(name.clone(), body.clone());
                Ok(Some(Node::Block {
                    name: name.clone(),
                    body,
                }))
            }
            "import" => {
                self.take_node()?;
                match rest {
                    [Token::Str(path), Token::Ident(as_kw), Token::Ident(alias)]
                        if as_kw == "as" =>
                    {
                        Ok(Some(Node::Import {
                            path: path.clone(),
                            alias: alias.clone(),
                        }))
                    }
                    _ => Err(self.syntax("expected `{% import \"path\" as alias %}`")),
                }
            }
            "from" => self.parse_from_import(rest),
            "macro" => {
                self.take_node()?;
                let (name, params) = self.parse_macro_header(rest)?;
                let body = self.parse_nodes(depth + 1, &["endmacro"])?;
                self.pos += 1;
                self.macros.insert(name, MacroDef { params, body });
                Ok(None)
            }
            "call" => {
                self.take_node()?;
                let Some((namespace, name, arg_start)) = detect_macro_call(rest) else {
                    return Err(self.syntax("expected `{% call [ns.]macro(...) %}`"));
                };
                let mut ep = ExprParser::new(self.name, rest, self.limits, &mut self.nodes_used);
                ep.pos = arg_start;
                let args = ep.parse_call_args()?;
                ep.expect_end()?;
                let body = self.parse_nodes(depth + 1, &["endcall"])?;
                self.pos += 1;
                Ok(Some(Node::Call {
                    namespace,
                    name,
                    args,
                    body,
                }))
            }
            "t" => {
                self.take_node()?;
                let mut ep = ExprParser::new(self.name, rest, self.limits, &mut self.nodes_used);
                let key = ep.parse_expr(0)?;
                let args = ep.parse_named_args(false)?;
                let fallback = self.parse_nodes(depth + 1, &["endt"])?;
                self.pos += 1;
                Ok(Some(Node::Fluent {
                    key,
                    args,
                    fallback: Some(fallback),
                }))
            }
            "set" | "set_global" | "with" | "filter" | "autoescape" => Err(self.syntax(format!(
                "`{{% {kw} %}}` is not supported — compute values in Rust (`TemplateContext`) or Fluent (ADR 0053)"
            ))),
            other => Err(self.syntax(format!("unknown tag `{{% {other} %}}`"))),
        }
    }

    fn parse_from_import(&mut self, rest: &[Token]) -> Result<Option<Node>, TemplateError> {
        self.take_node()?;
        let [Token::Str(path), Token::Ident(imp), tail @ ..] = rest else {
            return Err(self.syntax("expected `{% from \"path\" import name ... %}`"));
        };
        if imp != "import" || tail.is_empty() {
            return Err(self.syntax("expected `{% from \"path\" import name ... %}`"));
        }
        let mut names = Vec::new();
        let mut i = 0;
        while i < tail.len() {
            let Token::Ident(orig) = &tail[i] else {
                return Err(self.syntax("expected macro name in `from ... import`"));
            };
            i += 1;
            let alias = if matches!(tail.get(i), Some(Token::Ident(a)) if a == "as") {
                let Some(Token::Ident(alias)) = tail.get(i + 1) else {
                    return Err(self.syntax("expected alias after `as`"));
                };
                i += 2;
                alias.clone()
            } else {
                orig.clone()
            };
            names.push((orig.clone(), alias));
            if matches!(tail.get(i), Some(Token::Comma)) {
                i += 1;
            } else if i < tail.len() {
                return Err(self.syntax("expected `,` in `from ... import`"));
            }
        }
        Ok(Some(Node::FromImport {
            path: path.clone(),
            names,
        }))
    }

    fn parse_single_expr(&mut self, tokens: &[Token]) -> Result<Expr, TemplateError> {
        let mut ep = ExprParser::new(self.name, tokens, self.limits, &mut self.nodes_used);
        let expr = ep.parse_expr(0)?;
        ep.expect_end()?;
        Ok(expr)
    }

    fn parse_for_header(&mut self, tokens: &[Token]) -> Result<(Vec<String>, ForIter), TemplateError> {
        let mut i = 0;
        let mut vars = Vec::new();
        loop {
            let Some(Token::Ident(v)) = tokens.get(i) else {
                return Err(self.syntax("expected loop variable name after `for`"));
            };
            vars.push(v.clone());
            i += 1;
            if matches!(tokens.get(i), Some(Token::Comma)) {
                i += 1;
            } else {
                break;
            }
        }
        if vars.len() > 2 {
            return Err(self.syntax("`for` supports at most 2 loop variables"));
        }
        if !matches!(tokens.get(i), Some(Token::Ident(kw)) if kw == "in") {
            return Err(self.syntax("expected `in` in `for` tag"));
        }
        let rest = &tokens[i + 1..];
        if rest.is_empty() {
            return Err(self.syntax("missing iterable after `in`"));
        }
        if matches!(rest, [Token::Ident(id), Token::LParen, ..] if id == "range") {
            let mut ep = ExprParser::new(self.name, rest, self.limits, &mut self.nodes_used);
            ep.pos = 2;
            let first = ep.parse_expr(0)?;
            let (start, end) = if ep.eat(&Token::Comma) {
                (Some(first), ep.parse_expr(0)?)
            } else {
                (None, first)
            };
            ep.expect(&Token::RParen, "`)` after range()")?;
            ep.expect_end()?;
            return Ok((vars, ForIter::Range { start, end }));
        }
        if matches!(rest.first(), Some(Token::LBracket)) {
            let mut idx = 0;
            let items = parse_static_list(self.name, rest, &mut idx, 0)?;
            if idx != rest.len() {
                return Err(self.syntax("unexpected tokens after static list in `for`"));
            }
            return Ok((vars, ForIter::StaticList(items)));
        }
        Ok((vars, ForIter::Expr(self.parse_single_expr(rest)?)))
    }

    fn parse_macro_header(&mut self, tokens: &[Token]) -> Result<(String, Vec<MacroParam>), TemplateError> {
        let [Token::Ident(name), Token::LParen, rest @ ..] = tokens else {
            return Err(self.syntax("expected `macro name(params...)`"));
        };
        let mut i = 0;
        let mut params = Vec::new();
        while !matches!(rest.get(i), Some(Token::RParen) | None) {
            let Token::Ident(param) = &rest[i] else {
                return Err(self.syntax(format!("expected parameter name in macro `{name}`")));
            };
            i += 1;
            let default = if matches!(rest.get(i), Some(Token::Eq)) {
                let (lit, next) = parse_literal_token(self.name, rest, i + 1)?;
                i = next;
                Some(lit)
            } else {
                None
            };
            params.push(MacroParam {
                name: param.clone(),
                default,
            });
            if matches!(rest.get(i), Some(Token::Comma)) {
                i += 1;
            } else {
                break;
            }
        }
        if !matches!(rest.get(i), Some(Token::RParen)) || i + 1 != rest.len() {
            return Err(self.syntax(format!("expected `)` at end of macro `{name}` header")));
        }
        Ok((name.clone(), params))
    }
}

/// Detects `name(...)` or `ns.name(...)` (excluding built-ins).
fn detect_macro_call(tokens: &[Token]) -> Option<(Option<String>, String, usize)> {
    match tokens {
        [Token::Ident(ns), Token::Dot, Token::Ident(name), Token::LParen, ..] => {
            Some((Some(ns.clone()), name.clone(), 4))
        }
        [Token::Ident(name), Token::LParen, ..]
            if !matches!(name.as_str(), "len" | "t" | "json" | "caller") =>
        {
            Some((None, name.clone(), 2))
        }
        _ => None,
    }
}

fn parse_literal_token(
    name: &str,
    tokens: &[Token],
    pos: usize,
) -> Result<(Literal, usize), TemplateError> {
    match tokens.get(pos) {
        Some(Token::Str(s)) => Ok((Literal::Str(s.clone()), pos + 1)),
        Some(Token::Int(n)) => Ok((Literal::Int(*n), pos + 1)),
        Some(Token::Float(f)) => Ok((Literal::Float(*f), pos + 1)),
        Some(Token::Minus) => match tokens.get(pos + 1) {
            Some(Token::Int(n)) => Ok((Literal::Int(n.saturating_neg()), pos + 2)),
            Some(Token::Float(f)) => Ok((Literal::Float(-*f), pos + 2)),
            _ => Err(TemplateError::syntax(format!(
                "{name}: expected number after `-` in literal"
            ))),
        },
        Some(Token::Ident(id)) if id == "true" => Ok((Literal::Bool(true), pos + 1)),
        Some(Token::Ident(id)) if id == "false" => Ok((Literal::Bool(false), pos + 1)),
        Some(Token::Ident(id)) if id == "none" || id == "null" => Ok((Literal::Null, pos + 1)),
        _ => Err(TemplateError::syntax(format!(
            "{name}: macro default values must be constant scalars"
        ))),
    }
}

/// Parses a literal-only list for `for` headers (`["a", "b"]` or depth-2 nested).
fn parse_static_list(
    name: &str,
    tokens: &[Token],
    pos: &mut usize,
    depth: usize,
) -> Result<Vec<TemplateValue>, TemplateError> {
    if depth > 2 {
        return Err(TemplateError::syntax(format!(
            "{name}: static list in `for` nests too deeply"
        )));
    }
    if !matches!(tokens.get(*pos), Some(Token::LBracket)) {
        return Err(TemplateError::syntax(format!(
            "{name}: expected `[` in static list"
        )));
    }
    *pos += 1;
    let mut items = Vec::new();
    while !matches!(tokens.get(*pos), Some(Token::RBracket)) {
        if items.len() >= 256 {
            return Err(TemplateError::limit(format!(
                "{name}: static list in `for` exceeds 256 items"
            )));
        }
        if matches!(tokens.get(*pos), Some(Token::LBracket)) {
            items.push(TemplateValue::List(parse_static_list(
                name,
                tokens,
                pos,
                depth + 1,
            )?));
        } else {
            let (lit, next) = parse_literal_token(name, tokens, *pos).map_err(|_| {
                TemplateError::syntax(format!(
                    "{name}: `for` list literals may only contain constant scalars (pass dynamic lists via `TemplateContext`)"
                ))
            })?;
            *pos = next;
            items.push(lit.into_value());
        }
        if matches!(tokens.get(*pos), Some(Token::Comma)) {
            *pos += 1;
        } else {
            break;
        }
    }
    if !matches!(tokens.get(*pos), Some(Token::RBracket)) {
        return Err(TemplateError::syntax(format!(
            "{name}: unclosed `[` in static list"
        )));
    }
    *pos += 1;
    Ok(items)
}

/// Binding precedence for binary operators (higher binds tighter).
fn binop_prec(tok: &Token) -> Option<(BinOp, u8)> {
    match tok {
        Token::Ident(kw) if kw == "or" => Some((BinOp::Or, 1)),
        Token::Ident(kw) if kw == "and" => Some((BinOp::And, 2)),
        Token::EqEq => Some((BinOp::Eq, 3)),
        Token::NotEq => Some((BinOp::Ne, 3)),
        Token::Lt => Some((BinOp::Lt, 3)),
        Token::Le => Some((BinOp::Le, 3)),
        Token::Gt => Some((BinOp::Gt, 3)),
        Token::Ge => Some((BinOp::Ge, 3)),
        Token::Plus => Some((BinOp::Add, 4)),
        Token::Minus => Some((BinOp::Sub, 4)),
        Token::Star => Some((BinOp::Mul, 5)),
        Token::Slash => Some((BinOp::Div, 5)),
        Token::Percent => Some((BinOp::Rem, 5)),
        _ => None,
    }
}

struct ExprParser<'a, 'b> {
    name: &'a str,
    tokens: &'a [Token],
    pos: usize,
    limits: ParseLimits,
    nodes_used: &'b mut usize,
}

impl<'a, 'b> ExprParser<'a, 'b> {
    fn new(
        name: &'a str,
        tokens: &'a [Token],
        limits: ParseLimits,
        nodes_used: &'b mut usize,
    ) -> Self {
        Self {
            name,
            tokens,
            pos: 0,
            limits,
            nodes_used,
        }
    }

    fn syntax(&self, msg: impl std::fmt::Display) -> TemplateError {
        TemplateError::syntax(format!("{}: {msg}", self.name))
    }

    fn limit(&self, msg: impl std::fmt::Display) -> TemplateError {
        TemplateError::limit(format!("{}: {msg}", self.name))
    }

    fn take_node(&mut self) -> Result<(), TemplateError> {
        if *self.nodes_used >= self.limits.max_ast_nodes {
            return Err(self.limit(format!(
                "template exceeds MAX_AST_NODES ({})",
                self.limits.max_ast_nodes
            )));
        }
        *self.nodes_used += 1;
        Ok(())
    }

    fn check_depth(&self, depth: usize) -> Result<(), TemplateError> {
        if depth > self.limits.max_expr_depth {
            return Err(self.limit(format!(
                "expression depth exceeds MAX_EXPR_DEPTH ({})",
                self.limits.max_expr_depth
            )));
        }
        Ok(())
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn peek_is(&self, expected: &Token) -> bool {
        self.peek() == Some(expected)
    }

    fn eat(&mut self, expected: &Token) -> bool {
        if self.peek_is(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, expected: &Token, what: &str) -> Result<(), TemplateError> {
        if self.eat(expected) {
            Ok(())
        } else {
            Err(self.syntax(format!("expected {what}")))
        }
    }

    fn expect_ident(&mut self, what: &str) -> Result<String, TemplateError> {
        match self.peek() {
            Some(Token::Ident(s)) => {
                let s = s.clone();
                self.pos += 1;
                Ok(s)
            }
            _ => Err(self.syntax(format!("expected {what}"))),
        }
    }

    fn expect_end(&self) -> Result<(), TemplateError> {
        if self.pos < self.tokens.len() {
            return Err(self.syntax(format!("unexpected token `{:?}`", self.tokens[self.pos])));
        }
        Ok(())
    }

    /// Parses `k=expr` pairs, comma-separated when inside `(...)` (`in_parens`)
    /// or space/comma-separated in `{% t "key" a=x b=y %}`.
    fn parse_named_args(&mut self, in_parens: bool) -> Result<Vec<(String, Expr)>, TemplateError> {
        let mut pairs = Vec::new();
        while self.pos < self.tokens.len() {
            if in_parens && self.peek_is(&Token::RParen) {
                break;
            }
            if !in_parens {
                let _ = self.eat(&Token::Comma);
                if self.pos >= self.tokens.len() {
                    break;
                }
            }
            let k = self.expect_ident("argument name")?;
            self.expect(&Token::Eq, "`=` after argument name")?;
            let v = self.parse_expr(0)?;
            pairs.push((k, v));
            if in_parens && !self.eat(&Token::Comma) {
                break;
            }
        }
        Ok(pairs)
    }

    fn parse_call_args(&mut self) -> Result<Vec<CallArg>, TemplateError> {
        let mut args = Vec::new();
        while !self.peek_is(&Token::RParen) {
            if let Some(Token::Ident(k)) = self.peek()
                && self.tokens.get(self.pos + 1) == Some(&Token::Eq)
            {
                let k = k.clone();
                self.pos += 2;
                args.push(CallArg::Named(k, self.parse_expr(0)?));
            } else {
                args.push(CallArg::Positional(self.parse_expr(0)?));
            }
            if !self.eat(&Token::Comma) {
                break;
            }
        }
        self.expect(&Token::RParen, "`)` after call arguments")?;
        Ok(args)
    }

    fn parse_expr(&mut self, depth: usize) -> Result<Expr, TemplateError> {
        self.check_depth(depth)?;
        self.parse_binop(1, depth)
    }

    /// Precedence-climbing binary expression parser (one stack frame per
    /// precedence level; explicit chain cap bounds long flat chains).
    fn parse_binop(&mut self, min_prec: u8, depth: usize) -> Result<Expr, TemplateError> {
        let mut left = self.parse_unary(depth)?;
        let mut chain = 0usize;
        loop {
            if min_prec <= 4 && self.peek_is(&Token::Tilde) {
                return Err(self.syntax(
                    "`~` string concatenation is not supported — emit adjacent expressions (`{{ a }}{{ b }}`) or format in Rust/Fluent (ADR 0053)",
                ));
            }
            if min_prec <= 3 && matches!(self.peek(), Some(Token::Ident(kw)) if kw == "is") {
                self.pos += 1;
                let negated = matches!(self.peek(), Some(Token::Ident(kw)) if kw == "not");
                if negated {
                    self.pos += 1;
                }
                let test = self.expect_ident("test name after `is`")?;
                if test != "defined" {
                    return Err(self.syntax(format!(
                        "unsupported test `is {test}` (only `is defined` / `is not defined` are supported)"
                    )));
                }
                self.take_node()?;
                left = Expr::IsDefined {
                    expr: Box::new(left),
                    negated,
                };
                continue;
            }
            let Some((op, prec)) = self.peek().and_then(binop_prec) else {
                break;
            };
            if prec < min_prec {
                break;
            }
            chain += 1;
            self.check_depth(depth + chain)?;
            self.pos += 1;
            self.take_node()?;
            // Comparisons are non-associative; all others left-associative.
            let right = self.parse_binop(prec + 1, depth + 1)?;
            left = Expr::BinOp {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self, depth: usize) -> Result<Expr, TemplateError> {
        if matches!(self.peek(), Some(Token::Ident(kw)) if kw == "not") {
            self.check_depth(depth + 1)?;
            self.pos += 1;
            self.take_node()?;
            // `not` binds looser than comparisons (`not a == b` parses as `not (a == b)`).
            let inner = self.parse_binop(3, depth + 1)?;
            return Ok(Expr::Not(Box::new(inner)));
        }
        if self.eat(&Token::Minus) {
            self.check_depth(depth + 1)?;
            self.take_node()?;
            let inner = self.parse_unary(depth + 1)?;
            return Ok(Expr::Neg(Box::new(inner)));
        }
        self.parse_postfix(depth)
    }

    fn parse_postfix(&mut self, depth: usize) -> Result<Expr, TemplateError> {
        let mut expr = self.parse_primary(depth)?;
        let mut chain = 0usize;
        loop {
            if self.eat(&Token::Dot) {
                chain += 1;
                self.check_depth(depth + chain)?;
                let field = self.expect_ident("field name after `.`")?;
                self.take_node()?;
                expr = Expr::Field(Box::new(expr), field);
            } else if self.eat(&Token::LBracket) {
                chain += 1;
                self.check_depth(depth + chain)?;
                let idx = self.parse_expr(depth + 1)?;
                self.expect(&Token::RBracket, "`]` after index")?;
                self.take_node()?;
                expr = Expr::Index(Box::new(expr), Box::new(idx));
            } else if self.peek_is(&Token::Pipe) {
                match self.tokens.get(self.pos + 1) {
                    Some(Token::Ident(f)) if f == "length" => {
                        chain += 1;
                        self.check_depth(depth + chain)?;
                        self.pos += 2;
                        self.take_node()?;
                        expr = Expr::Len(Box::new(expr));
                    }
                    Some(Token::Ident(f)) if f == "default" => {
                        chain += 1;
                        self.check_depth(depth + chain)?;
                        self.pos += 2;
                        self.expect(&Token::LParen, "`(` after `| default`")?;
                        let fallback = self.parse_expr(depth + 1)?;
                        self.expect(&Token::RParen, "`)` after `| default(...)`")?;
                        self.take_node()?;
                        expr = Expr::Default {
                            expr: Box::new(expr),
                            fallback: Box::new(fallback),
                        };
                    }
                    _ => break,
                }
            } else {
                break;
            }
        }
        Ok(expr)
    }

    fn parse_primary(&mut self, depth: usize) -> Result<Expr, TemplateError> {
        self.take_node()?;
        match self.peek().cloned() {
            Some(Token::Str(s)) => {
                self.pos += 1;
                Ok(Expr::Literal(Literal::Str(s)))
            }
            Some(Token::Int(n)) => {
                self.pos += 1;
                Ok(Expr::Literal(Literal::Int(n)))
            }
            Some(Token::Float(f)) => {
                self.pos += 1;
                Ok(Expr::Literal(Literal::Float(f)))
            }
            Some(Token::Ident(id)) => {
                self.pos += 1;
                match id.as_str() {
                    "true" => Ok(Expr::Literal(Literal::Bool(true))),
                    "false" => Ok(Expr::Literal(Literal::Bool(false))),
                    "none" | "null" => Ok(Expr::Literal(Literal::Null)),
                    "len" if self.eat(&Token::LParen) => {
                        let inner = self.parse_expr(depth + 1)?;
                        self.expect(&Token::RParen, "`)` after len()")?;
                        Ok(Expr::Len(Box::new(inner)))
                    }
                    _ => Ok(Expr::Ident(id)),
                }
            }
            Some(Token::LParen) => {
                self.pos += 1;
                let expr = self.parse_expr(depth + 1)?;
                self.expect(&Token::RParen, "`)`")?;
                Ok(expr)
            }
            Some(Token::LBracket | Token::LBrace) => Err(self.syntax(
                "list/map literals in expressions are not supported — use `json(k=v)` for JSON payloads or pass collections via `TemplateContext` (ADR 0053)",
            )),
            other => Err(self.syntax(format!(
                "unexpected token `{other:?}` where an expression was expected"
            ))),
        }
    }
}
