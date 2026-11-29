//! Bounded recursive-descent parser for ADR 0053's minimal template subset.
//!
//! Enforces hard compile-time caps on source size, token count, expression
//! nesting, block nesting, and total AST nodes so parsing can never overflow a
//! 2 MB worker thread stack (`bug_0182`, U57).

use std::collections::HashMap;

use super::lexer::{self, Chunk, Token};
use super::TemplateError;
use super::TemplateValue;

/// Compile-time bounds enforced on every template.
#[derive(Clone, Copy, Debug)]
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

/// A compiled template AST.
#[derive(Clone, Debug)]
pub struct CompiledTemplate {
    pub extends: Option<String>,
    pub blocks: HashMap<String, Vec<Node>>,
    pub macros: HashMap<String, MacroDef>,
    pub body: Vec<Node>,
}

/// A macro parameter with an optional literal default.
#[derive(Clone, Debug)]
pub struct MacroParam {
    pub name: String,
    pub default: Option<Literal>,
}

/// A compiled `{% macro %}` definition.
#[derive(Clone, Debug)]
pub struct MacroDef {
    pub params: Vec<MacroParam>,
    pub body: Vec<Node>,
}

/// A template statement / output node.
#[derive(Clone, Debug)]
pub enum Node {
    Text(String),
    Emit {
        expr: Expr,
        mode: EmitMode,
    },
    /// `{{ json(k=expr, ...) }}`: streams a JSON object directly without
    /// constructing an intermediate map `TemplateValue`.
    EmitJsonObject(Vec<(String, Expr)>),
    /// `{{ ns.macro(args) }}` or `{{ macro(args) }}`
    EmitMacroCall {
        namespace: Option<String>,
        name: String,
        args: Vec<CallArg>,
    },
    /// `{{ caller() }}` inside a macro invoked via `{% call %}`.
    EmitCaller,
    /// `{{ t(key, k=expr, ...) }}` or `{% t key k=expr %}fallback{% endt %}`.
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
    Range {
        start: Option<Expr>,
        end: Expr,
    },
    /// A static literal list in a `for` header (e.g. `["items", "gear"]` or
    /// `[["sidebar", "calc-setting-sidebar"], ...]`), parsed once at load.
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

/// An expression that evaluates only to a borrowed context reference or a
/// scalar—never constructing owned collections or amplified strings.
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
    /// `expr | default(fallback)` — returns `expr` if defined and non-null,
    /// else `fallback` (zero amplification: selects one of two values).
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
    if parser.pos < parser.chunks.len() {
        return Err(TemplateError::syntax(format!(
            "{name}: unexpected closing tag"
        )));
    }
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
    fn take_node(&mut self) -> Result<(), TemplateError> {
        if self.nodes_used >= self.limits.max_ast_nodes {
            return Err(TemplateError::limit(format!(
                "{}: template exceeds MAX_AST_NODES ({})",
                self.name, self.limits.max_ast_nodes
            )));
        }
        self.nodes_used += 1;
        Ok(())
    }

    fn parse_nodes(&mut self, depth: usize, stop_at: &[&str]) -> Result<Vec<Node>, TemplateError> {
        if depth > self.limits.max_block_depth {
            return Err(TemplateError::limit(format!(
                "{}: template nesting exceeds MAX_BLOCK_DEPTH ({})",
                self.name, self.limits.max_block_depth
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
                    let tokens = tokens.clone();
                    self.pos += 1;
                    let node = self.parse_emit_chunk(&tokens)?;
                    nodes.push(node);
                }
                Chunk::Tag(tokens) => {
                    let Some(Token::Ident(kw)) = tokens.first() else {
                        return Err(TemplateError::syntax(format!(
                            "{}: expected keyword after `{{%`",
                            self.name
                        )));
                    };
                    let kw = kw.as_str();
                    if stop_at.contains(&kw) {
                        return Ok(nodes);
                    }
                    let tokens = tokens.clone();
                    self.pos += 1;
                    if let Some(node) = self.parse_tag(depth, &tokens)? {
                        nodes.push(node);
                    }
                }
            }
        }
        if !stop_at.is_empty() {
            return Err(TemplateError::syntax(format!(
                "{}: unclosed block (expected one of {:?})",
                self.name, stop_at
            )));
        }
        Ok(nodes)
    }

    fn parse_emit_chunk(&mut self, tokens: &[Token]) -> Result<Node, TemplateError> {
        self.take_node()?;
        if tokens.is_empty() {
            return Err(TemplateError::syntax(format!(
                "{}: empty `{{{{ }}}}` expression",
                self.name
            )));
        }
        let mut ep = ExprParser::new(self.name, tokens, self.limits, &mut self.nodes_used);

        // Special top-level forms:
        // 1. `{{ caller() }}`
        if matches!(
            tokens,
            [Token::Ident(id), Token::LParen, Token::RParen] if id == "caller"
        ) {
            return Ok(Node::EmitCaller);
        }

        // 2. `{{ json(k=v, ...) }}`
        if matches!(tokens.first(), Some(Token::Ident(id)) if id == "json")
            && matches!(tokens.get(1), Some(Token::LParen))
        {
            ep.pos = 2;
            let mut pairs = Vec::new();
            if !ep.peek_is(&Token::RParen) {
                loop {
                    let key = ep.expect_ident("json key")?;
                    ep.expect(&Token::Eq, "`=` after json key")?;
                    let val = ep.parse_expr(0)?;
                    pairs.push((key, val));
                    if !ep.eat(&Token::Comma) {
                        break;
                    }
                    if ep.peek_is(&Token::RParen) {
                        break;
                    }
                }
            }
            ep.expect(&Token::RParen, "`)` after json() arguments")?;
            ep.expect_end()?;
            return Ok(Node::EmitJsonObject(pairs));
        }

        // 3. `{{ t("key", a=x, ...) }}`
        if matches!(tokens.first(), Some(Token::Ident(id)) if id == "t")
            && matches!(tokens.get(1), Some(Token::LParen))
        {
            ep.pos = 2;
            let key = ep.parse_expr(0)?;
            let mut args = Vec::new();
            while ep.eat(&Token::Comma) {
                if ep.peek_is(&Token::RParen) {
                    break;
                }
                let k = ep.expect_ident("Fluent argument name")?;
                ep.expect(&Token::Eq, "`=` after Fluent argument name")?;
                let v = ep.parse_expr(0)?;
                args.push((k, v));
            }
            ep.expect(&Token::RParen, "`)` after t() arguments")?;
            ep.expect_end()?;
            return Ok(Node::Fluent {
                key,
                args,
                fallback: None,
            });
        }

        // 4. `{{ macro(...) }}` or `{{ ns.macro(...) }}` (not `len(...)`)
        if let Some((ns, name, call_start)) = detect_macro_call(tokens) {
            ep.pos = call_start;
            let args = ep.parse_call_args()?;
            ep.expect_end()?;
            return Ok(Node::EmitMacroCall {
                namespace: ns,
                name,
                args,
            });
        }

        // 5. General expression with optional terminal output filter (`| raw`, `| safe`, `| json`).
        let expr = ep.parse_expr(0)?;
        let mut mode = EmitMode::HtmlEscaped;
        while ep.eat(&Token::Pipe) {
            let filter = ep.expect_ident("filter name")?;
            match filter.as_str() {
                "raw" | "safe" => mode = EmitMode::Raw,
                "json" => mode = EmitMode::Json,
                "length" => {
                    // Handled inline as expression filter too, but allow chaining before | json.
                    // Already consumed in parse_postfix if written `x | length`; if reached here,
                    // wrap `expr` cleanly.
                    return Err(TemplateError::syntax(format!(
                        "{}: unexpected `| length` after output filter",
                        self.name
                    )));
                }
                other => {
                    return Err(TemplateError::syntax(format!(
                        "{}: unsupported filter `|{other}` — transform data in Rust (`TemplateContext`) or Fluent (ADR 0053)",
                        self.name
                    )));
                }
            }
        }
        ep.expect_end()?;
        Ok(Node::Emit { expr, mode })
    }

    fn parse_tag(&mut self, depth: usize, tokens: &[Token]) -> Result<Option<Node>, TemplateError> {
        let Token::Ident(kw) = &tokens[0] else {
            return Err(TemplateError::syntax(format!(
                "{}: expected tag keyword",
                self.name
            )));
        };
        match kw.as_str() {
            "if" => {
                self.take_node()?;
                let cond = self.parse_single_expr(&tokens[1..])?;
                let first_body = self.parse_nodes(depth + 1, &["elif", "else", "endif"])?;
                let mut branches = vec![(cond, first_body)];
                let mut else_body = Vec::new();
                loop {
                    let Chunk::Tag(next_tokens) = &self.chunks[self.pos] else {
                        unreachable!();
                    };
                    let next_tokens = next_tokens.clone();
                    self.pos += 1;
                    let Token::Ident(next_kw) = &next_tokens[0] else {
                        unreachable!();
                    };
                    match next_kw.as_str() {
                        "elif" => {
                            let cond = self.parse_single_expr(&next_tokens[1..])?;
                            let body = self.parse_nodes(depth + 1, &["elif", "else", "endif"])?;
                            branches.push((cond, body));
                        }
                        "else" => {
                            if next_tokens.len() > 1 {
                                return Err(TemplateError::syntax(format!(
                                    "{}: unexpected tokens after `else`",
                                    self.name
                                )));
                            }
                            else_body = self.parse_nodes(depth + 1, &["endif"])?;
                            self.pos += 1; // consume endif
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
                let (vars, iter) = self.parse_for_header(&tokens[1..])?;
                let body = self.parse_nodes(depth + 1, &["else", "endfor"])?;
                let mut else_body = Vec::new();
                let Chunk::Tag(next_tokens) = &self.chunks[self.pos] else {
                    unreachable!();
                };
                let next_kw = match &next_tokens[0] {
                    Token::Ident(s) => s.clone(),
                    _ => unreachable!(),
                };
                self.pos += 1;
                if next_kw == "else" {
                    else_body = self.parse_nodes(depth + 1, &["endfor"])?;
                    self.pos += 1;
                }
                Ok(Some(Node::For {
                    vars,
                    iter,
                    body,
                    else_body,
                }))
            }
            "break" => {
                if tokens.len() > 1 {
                    return Err(TemplateError::syntax(format!(
                        "{}: unexpected tokens after `break`",
                        self.name
                    )));
                }
                self.take_node()?;
                Ok(Some(Node::Break))
            }
            "continue" => {
                if tokens.len() > 1 {
                    return Err(TemplateError::syntax(format!(
                        "{}: unexpected tokens after `continue`",
                        self.name
                    )));
                }
                self.take_node()?;
                Ok(Some(Node::Continue))
            }
            "include" => {
                self.take_node()?;
                match &tokens[1..] {
                    [Token::Str(path)] => Ok(Some(Node::Include(path.clone()))),
                    _ => Err(TemplateError::syntax(format!(
                        "{}: `include` takes a single string literal path",
                        self.name
                    ))),
                }
            }
            "extends" => {
                if self.extends.is_some() {
                    return Err(TemplateError::syntax(format!(
                        "{}: duplicate `extends` tag",
                        self.name
                    )));
                }
                match &tokens[1..] {
                    [Token::Str(path)] => {
                        self.extends = Some(path.clone());
                        Ok(None)
                    }
                    _ => Err(TemplateError::syntax(format!(
                        "{}: `extends` takes a single string literal path",
                        self.name
                    ))),
                }
            }
            "block" => {
                self.take_node()?;
                let block_name = match &tokens[1..] {
                    [Token::Ident(n)] => n.clone(),
                    _ => {
                        return Err(TemplateError::syntax(format!(
                            "{}: `block` requires a single identifier name",
                            self.name
                        )));
                    }
                };
                let body = self.parse_nodes(depth + 1, &["endblock"])?;
                self.pos += 1; // consume endblock
                self.blocks.insert(block_name.clone(), body.clone());
                Ok(Some(Node::Block {
                    name: block_name,
                    body,
                }))
            }
            "import" => {
                self.take_node()?;
                match &tokens[1..] {
                    [Token::Str(path), Token::Ident(as_kw), Token::Ident(alias)]
                        if as_kw == "as" =>
                    {
                        Ok(Some(Node::Import {
                            path: path.clone(),
                            alias: alias.clone(),
                        }))
                    }
                    _ => Err(TemplateError::syntax(format!(
                        "{}: expected `{{% import \"path\" as alias %}}`",
                        self.name
                    ))),
                }
            }
            "from" => {
                self.take_node()?;
                let [Token::Str(path), Token::Ident(imp_kw), rest @ ..] = &tokens[1..] else {
                    return Err(TemplateError::syntax(format!(
                        "{}: expected `{{% from \"path\" import name ... %}}`",
                        self.name
                    )));
                };
                if imp_kw != "import" || rest.is_empty() {
                    return Err(TemplateError::syntax(format!(
                        "{}: expected `{{% from \"path\" import name ... %}}`",
                        self.name
                    )));
                }
                let mut names = Vec::new();
                let mut i = 0;
                while i < rest.len() {
                    let Token::Ident(orig) = &rest[i] else {
                        return Err(TemplateError::syntax(format!(
                            "{}: expected macro name in `from ... import`",
                            self.name
                        )));
                    };
                    i += 1;
                    let alias = if matches!(rest.get(i), Some(Token::Ident(a)) if a == "as") {
                        i += 1;
                        let Some(Token::Ident(alias)) = rest.get(i) else {
                            return Err(TemplateError::syntax(format!(
                                "{}: expected alias after `as`",
                                self.name
                            )));
                        };
                        i += 1;
                        alias.clone()
                    } else {
                        orig.clone()
                    };
                    names.push((orig.clone(), alias));
                    if matches!(rest.get(i), Some(Token::Comma)) {
                        i += 1;
                    } else if i < rest.len() {
                        return Err(TemplateError::syntax(format!(
                            "{}: expected `,` in `from ... import`",
                            self.name
                        )));
                    }
                }
                Ok(Some(Node::FromImport {
                    path: path.clone(),
                    names,
                }))
            }
            "macro" => {
                self.take_node()?;
                let (macro_name, params) = self.parse_macro_header(&tokens[1..])?;
                let body = self.parse_nodes(depth + 1, &["endmacro"])?;
                self.pos += 1; // consume endmacro
                self.macros.insert(macro_name, MacroDef { params, body });
                Ok(None)
            }
            "call" => {
                self.take_node()?;
                let (namespace, name, args) = self.parse_call_header(&tokens[1..])?;
                let body = self.parse_nodes(depth + 1, &["endcall"])?;
                self.pos += 1; // consume endcall
                Ok(Some(Node::Call {
                    namespace,
                    name,
                    args,
                    body,
                }))
            }
            "t" => {
                self.take_node()?;
                let (key, args) = self.parse_fluent_tag_header(&tokens[1..])?;
                let fallback = self.parse_nodes(depth + 1, &["endt"])?;
                self.pos += 1; // consume endt
                Ok(Some(Node::Fluent {
                    key,
                    args,
                    fallback: Some(fallback),
                }))
            }
            "set" | "set_global" | "with" | "filter" | "autoescape" => {
                Err(TemplateError::syntax(format!(
                    "{}: `{{% {kw} %}}` is not supported — compute values in Rust (`TemplateContext`) or Fluent (ADR 0053)",
                    self.name
                )))
            }
            other => Err(TemplateError::syntax(format!(
                "{}: unknown tag `{{% {other} %}}`",
                self.name
            ))),
        }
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
                return Err(TemplateError::syntax(format!(
                    "{}: expected loop variable name after `for`",
                    self.name
                )));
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
            return Err(TemplateError::syntax(format!(
                "{}: `for` supports at most 2 loop variables",
                self.name
            )));
        }
        if !matches!(tokens.get(i), Some(Token::Ident(in_kw)) if in_kw == "in") {
            return Err(TemplateError::syntax(format!(
                "{}: expected `in` in `for` tag",
                self.name
            )));
        }
        let rest = &tokens[i + 1..];
        if rest.is_empty() {
            return Err(TemplateError::syntax(format!(
                "{}: missing iterable after `in`",
                self.name
            )));
        }

        // `range(end)` or `range(start, end)`
        if matches!(rest.first(), Some(Token::Ident(id)) if id == "range")
            && matches!(rest.get(1), Some(Token::LParen))
        {
            let mut ep = ExprParser::new(self.name, rest, self.limits, &mut self.nodes_used);
            ep.pos = 2;
            let first = ep.parse_expr(0)?;
            let (start, end) = if ep.eat(&Token::Comma) {
                let second = ep.parse_expr(0)?;
                (Some(first), second)
            } else {
                (None, first)
            };
            ep.expect(&Token::RParen, "`)` after range()")?;
            ep.expect_end()?;
            return Ok((vars, ForIter::Range { start, end }));
        }

        // Literal-only static list: `["a", "b"]` or `[["a", "b"], ...]`
        if matches!(rest.first(), Some(Token::LBracket)) {
            let mut idx = 0;
            let items = parse_static_list(self.name, rest, &mut idx, 0)?;
            if idx != rest.len() {
                return Err(TemplateError::syntax(format!(
                    "{}: unexpected tokens after static list in `for`",
                    self.name
                )));
            }
            return Ok((vars, ForIter::StaticList(items)));
        }

        let expr = self.parse_single_expr(rest)?;
        Ok((vars, ForIter::Expr(expr)))
    }

    fn parse_macro_header(&mut self, tokens: &[Token]) -> Result<(String, Vec<MacroParam>), TemplateError> {
        let Some(Token::Ident(name)) = tokens.first() else {
            return Err(TemplateError::syntax(format!(
                "{}: expected macro name",
                self.name
            )));
        };
        if !matches!(tokens.get(1), Some(Token::LParen)) {
            return Err(TemplateError::syntax(format!(
                "{}: expected `(` after macro name `{name}`",
                self.name
            )));
        }
        let mut i = 2;
        let mut params = Vec::new();
        if !matches!(tokens.get(i), Some(Token::RParen)) {
            loop {
                let Some(Token::Ident(param)) = tokens.get(i) else {
                    return Err(TemplateError::syntax(format!(
                        "{}: expected parameter name in macro `{name}`",
                        self.name
                    )));
                };
                i += 1;
                let default = if matches!(tokens.get(i), Some(Token::Eq)) {
                    i += 1;
                    let (lit, next) = parse_literal_token(self.name, tokens, i)?;
                    i = next;
                    Some(lit)
                } else {
                    None
                };
                params.push(MacroParam {
                    name: param.clone(),
                    default,
                });
                if matches!(tokens.get(i), Some(Token::Comma)) {
                    i += 1;
                    if matches!(tokens.get(i), Some(Token::RParen)) {
                        break;
                    }
                } else {
                    break;
                }
            }
        }
        if !matches!(tokens.get(i), Some(Token::RParen)) || i + 1 != tokens.len() {
            return Err(TemplateError::syntax(format!(
                "{}: expected `)` at end of macro `{name}` header",
                self.name
            )));
        }
        Ok((name.clone(), params))
    }

    fn parse_call_header(
        &mut self,
        tokens: &[Token],
    ) -> Result<(Option<String>, String, Vec<CallArg>), TemplateError> {
        let Some((namespace, name, arg_start)) = detect_macro_call(tokens) else {
            return Err(TemplateError::syntax(format!(
                "{}: expected `{{% call [ns.]macro(...) %}}`",
                self.name
            )));
        };
        let mut ep = ExprParser::new(self.name, tokens, self.limits, &mut self.nodes_used);
        ep.pos = arg_start;
        let args = ep.parse_call_args()?;
        ep.expect_end()?;
        Ok((namespace, name, args))
    }

    fn parse_fluent_tag_header(
        &mut self,
        tokens: &[Token],
    ) -> Result<(Expr, Vec<(String, Expr)>), TemplateError> {
        let mut ep = ExprParser::new(self.name, tokens, self.limits, &mut self.nodes_used);
        let key = ep.parse_expr(0)?;
        let mut args = Vec::new();
        while ep.pos < ep.tokens.len() {
            let _ = ep.eat(&Token::Comma);
            if ep.pos >= ep.tokens.len() {
                break;
            }
            let k = ep.expect_ident("Fluent argument name")?;
            ep.expect(&Token::Eq, "`=` after Fluent argument name")?;
            let v = ep.parse_expr(0)?;
            args.push((k, v));
        }
        Ok((key, args))
    }
}

/// Detects `name(...)` or `ns.name(...)` (excluding built-in `len(...)`).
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

/// Parses a literal-only list for `for` headers (`["a", "b"]` or nested up to
/// depth 2, e.g. `[["sidebar", "calc-setting-sidebar"], ...]`).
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
            let inner = parse_static_list(name, tokens, pos, depth + 1)?;
            items.push(TemplateValue::List(inner));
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

    fn take_node(&mut self) -> Result<(), TemplateError> {
        if *self.nodes_used >= self.limits.max_ast_nodes {
            return Err(TemplateError::limit(format!(
                "{}: template exceeds MAX_AST_NODES ({})",
                self.name, self.limits.max_ast_nodes
            )));
        }
        *self.nodes_used += 1;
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
            Err(TemplateError::syntax(format!(
                "{}: expected {what}",
                self.name
            )))
        }
    }

    fn expect_ident(&mut self, what: &str) -> Result<String, TemplateError> {
        match self.peek() {
            Some(Token::Ident(s)) => {
                let s = s.clone();
                self.pos += 1;
                Ok(s)
            }
            _ => Err(TemplateError::syntax(format!(
                "{}: expected {what}",
                self.name
            ))),
        }
    }

    fn expect_end(&self) -> Result<(), TemplateError> {
        if self.pos < self.tokens.len() {
            return Err(TemplateError::syntax(format!(
                "{}: unexpected token `{:?}` in expression",
                self.name, self.tokens[self.pos]
            )));
        }
        Ok(())
    }

    fn parse_call_args(&mut self) -> Result<Vec<CallArg>, TemplateError> {
        let mut args = Vec::new();
        if !self.peek_is(&Token::RParen) {
            loop {
                if let (Some(Token::Ident(k)), Some(Token::Eq)) =
                    (self.tokens.get(self.pos), self.tokens.get(self.pos + 1))
                {
                    let key = k.clone();
                    self.pos += 2;
                    let val = self.parse_expr(0)?;
                    args.push(CallArg::Named(key, val));
                } else {
                    let val = self.parse_expr(0)?;
                    args.push(CallArg::Positional(val));
                }
                if !self.eat(&Token::Comma) {
                    break;
                }
                if self.peek_is(&Token::RParen) {
                    break;
                }
            }
        }
        self.expect(&Token::RParen, "`)` after call arguments")?;
        Ok(args)
    }

    fn parse_expr(&mut self, depth: usize) -> Result<Expr, TemplateError> {
        if depth > self.limits.max_expr_depth {
            return Err(TemplateError::limit(format!(
                "{}: expression nesting exceeds MAX_EXPR_DEPTH ({})",
                self.name, self.limits.max_expr_depth
            )));
        }
        self.parse_or(depth)
    }

    fn parse_or(&mut self, depth: usize) -> Result<Expr, TemplateError> {
        let mut left = self.parse_and(depth)?;
        let mut chain = 0usize;
        while matches!(self.peek(), Some(Token::Ident(kw)) if kw == "or") {
            chain += 1;
            if depth + chain > self.limits.max_expr_depth {
                return Err(TemplateError::limit(format!(
                    "{}: expression chain exceeds MAX_EXPR_DEPTH ({})",
                    self.name, self.limits.max_expr_depth
                )));
            }
            self.pos += 1;
            self.take_node()?;
            let right = self.parse_and(depth + 1)?;
            left = Expr::BinOp {
                op: BinOp::Or,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_and(&mut self, depth: usize) -> Result<Expr, TemplateError> {
        let mut left = self.parse_not(depth)?;
        let mut chain = 0usize;
        while matches!(self.peek(), Some(Token::Ident(kw)) if kw == "and") {
            chain += 1;
            if depth + chain > self.limits.max_expr_depth {
                return Err(TemplateError::limit(format!(
                    "{}: expression chain exceeds MAX_EXPR_DEPTH ({})",
                    self.name, self.limits.max_expr_depth
                )));
            }
            self.pos += 1;
            self.take_node()?;
            let right = self.parse_not(depth + 1)?;
            left = Expr::BinOp {
                op: BinOp::And,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_not(&mut self, depth: usize) -> Result<Expr, TemplateError> {
        if matches!(self.peek(), Some(Token::Ident(kw)) if kw == "not") {
            self.pos += 1;
            self.take_node()?;
            let inner = self.parse_not(depth + 1)?;
            return Ok(Expr::Not(Box::new(inner)));
        }
        self.parse_cmp(depth)
    }

    fn parse_cmp(&mut self, depth: usize) -> Result<Expr, TemplateError> {
        let left = self.parse_add(depth)?;
        if matches!(self.peek(), Some(Token::Ident(kw)) if kw == "is") {
            self.pos += 1;
            let negated = if matches!(self.peek(), Some(Token::Ident(kw)) if kw == "not") {
                self.pos += 1;
                true
            } else {
                false
            };
            let test = self.expect_ident("test name after `is`")?;
            if test != "defined" {
                return Err(TemplateError::syntax(format!(
                    "{}: unsupported test `is {test}` (only `is defined` / `is not defined` are supported)",
                    self.name
                )));
            }
            self.take_node()?;
            return Ok(Expr::IsDefined {
                expr: Box::new(left),
                negated,
            });
        }
        let op = match self.peek() {
            Some(Token::EqEq) => BinOp::Eq,
            Some(Token::NotEq) => BinOp::Ne,
            Some(Token::Lt) => BinOp::Lt,
            Some(Token::Le) => BinOp::Le,
            Some(Token::Gt) => BinOp::Gt,
            Some(Token::Ge) => BinOp::Ge,
            _ => return Ok(left),
        };
        self.pos += 1;
        self.take_node()?;
        let right = self.parse_add(depth + 1)?;
        Ok(Expr::BinOp {
            op,
            left: Box::new(left),
            right: Box::new(right),
        })
    }

    fn parse_add(&mut self, depth: usize) -> Result<Expr, TemplateError> {
        let mut left = self.parse_mul(depth)?;
        let mut chain = 0usize;
        loop {
            let op = match self.peek() {
                Some(Token::Plus) => BinOp::Add,
                Some(Token::Minus) => BinOp::Sub,
                Some(Token::Tilde) => {
                    return Err(TemplateError::syntax(format!(
                        "{}: `~` string concatenation is not supported — interpolate directly in HTML or prepare strings in Rust/Fluent (ADR 0053)",
                        self.name
                    )));
                }
                _ => break,
            };
            chain += 1;
            if depth + chain > self.limits.max_expr_depth {
                return Err(TemplateError::limit(format!(
                    "{}: arithmetic chain exceeds MAX_EXPR_DEPTH ({})",
                    self.name, self.limits.max_expr_depth
                )));
            }
            self.pos += 1;
            self.take_node()?;
            let right = self.parse_mul(depth + 1)?;
            left = Expr::BinOp {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_mul(&mut self, depth: usize) -> Result<Expr, TemplateError> {
        let mut left = self.parse_unary(depth)?;
        let mut chain = 0usize;
        loop {
            let op = match self.peek() {
                Some(Token::Star) => BinOp::Mul,
                Some(Token::Slash) => BinOp::Div,
                Some(Token::Percent) => BinOp::Rem,
                _ => break,
            };
            chain += 1;
            if depth + chain > self.limits.max_expr_depth {
                return Err(TemplateError::limit(format!(
                    "{}: arithmetic chain exceeds MAX_EXPR_DEPTH ({})",
                    self.name, self.limits.max_expr_depth
                )));
            }
            self.pos += 1;
            self.take_node()?;
            let right = self.parse_unary(depth + 1)?;
            left = Expr::BinOp {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self, depth: usize) -> Result<Expr, TemplateError> {
        if self.eat(&Token::Minus) {
            if depth >= self.limits.max_expr_depth {
                return Err(TemplateError::limit(format!(
                    "{}: unary nesting exceeds MAX_EXPR_DEPTH ({})",
                    self.name, self.limits.max_expr_depth
                )));
            }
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
                if depth + chain > self.limits.max_expr_depth {
                    return Err(TemplateError::limit(format!(
                        "{}: attribute chain exceeds MAX_EXPR_DEPTH ({})",
                        self.name, self.limits.max_expr_depth
                    )));
                }
                let field = self.expect_ident("field name after `.`")?;
                self.take_node()?;
                expr = Expr::Field(Box::new(expr), field);
            } else if self.eat(&Token::LBracket) {
                chain += 1;
                if depth + chain > self.limits.max_expr_depth {
                    return Err(TemplateError::limit(format!(
                        "{}: index chain exceeds MAX_EXPR_DEPTH ({})",
                        self.name, self.limits.max_expr_depth
                    )));
                }
                let idx = self.parse_expr(depth + 1)?;
                self.expect(&Token::RBracket, "`]` after index")?;
                self.take_node()?;
                expr = Expr::Index(Box::new(expr), Box::new(idx));
            } else if self.peek_is(&Token::Pipe) {
                // Only handle expression-level filters (`length`, `default`)
                // here; leave output filters (`raw`, `safe`, `json`) for
                // `parse_emit_chunk`.
                match self.tokens.get(self.pos + 1) {
                    Some(Token::Ident(f)) if f == "length" => {
                        chain += 1;
                        if depth + chain > self.limits.max_expr_depth {
                            return Err(TemplateError::limit(format!(
                                "{}: filter chain exceeds MAX_EXPR_DEPTH ({})",
                                self.name, self.limits.max_expr_depth
                            )));
                        }
                        self.pos += 2;
                        self.take_node()?;
                        expr = Expr::Len(Box::new(expr));
                    }
                    Some(Token::Ident(f)) if f == "default" => {
                        chain += 1;
                        if depth + chain > self.limits.max_expr_depth {
                            return Err(TemplateError::limit(format!(
                                "{}: filter chain exceeds MAX_EXPR_DEPTH ({})",
                                self.name, self.limits.max_expr_depth
                            )));
                        }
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
            Some(Token::LBracket | Token::LBrace) => Err(TemplateError::syntax(format!(
                "{}: list/map literals in expressions are not supported — use `json(k=v)` for JSON payloads or pass collections via `TemplateContext` (ADR 0053)",
                self.name
            ))),
            other => Err(TemplateError::syntax(format!(
                "{}: unexpected token `{other:?}` where an expression was expected",
                self.name
            ))),
        }
    }
}
