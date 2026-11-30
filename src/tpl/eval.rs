//! Streaming, zero-amplification template evaluator (ADR 0053).
//!
//! Writes directly into a byte-capped buffer under explicit step, depth, and
//! output-byte limits. Loop variables and context lookups borrow directly from
//! `&TemplateValue` with zero per-iteration heap allocations.

use std::collections::{BTreeMap, HashMap};

use super::parser::{BinOp, CallArg, EmitMode, Expr, ForIter, Literal, MacroDef, Node};
use super::{TemplateError, TemplateSet, TemplateValue};

/// Explicit render-time resource limits (ADR 0053).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderLimits {
    /// Maximum AST evaluation steps / loop ticks per render.
    pub max_steps: u64,
    /// Maximum rendered HTML bytes per render.
    pub max_output_bytes: usize,
    /// Maximum include / macro / call nesting depth.
    pub max_depth: usize,
}

impl Default for RenderLimits {
    fn default() -> Self {
        Self {
            max_steps: 250_000,
            max_output_bytes: 16 << 20, // 16 MiB
            max_depth: 32,
        }
    }
}

/// Typed argument passed directly from `TemplateValue` into Fluent (zero JSON
/// round-trip).
#[derive(Clone, Copy, Debug)]
pub enum FluentArg<'a> {
    Str(&'a str),
    Int(i64),
    Float(f64),
    Bool(bool),
}

/// Hook for resolving first-class Fluent calls (`{{ t(...) }}` / `{% t %}`)
/// during template rendering.
pub trait FluentLookup {
    /// Formats message `id` with typed `args`. Returns `None` if no locale is
    /// active or the message is missing (so a `{% t %}` block renders its
    /// fallback). String arguments are HTML-escaped by the implementation while
    /// translator markup passes through unescaped.
    fn format(&self, id: &str, args: &[(&str, FluentArg<'_>)]) -> Option<String>;
}

/// Byte-capped output buffer.
struct BoundedOut {
    buf: String,
    max_bytes: usize,
}

impl BoundedOut {
    fn new(max_bytes: usize) -> Self {
        Self {
            buf: String::new(),
            max_bytes,
        }
    }

    fn over_limit(&self) -> TemplateError {
        TemplateError::limit(format!(
            "the rendered HTML is larger than max_output_bytes ({} bytes)",
            self.max_bytes
        ))
    }

    #[inline]
    fn push_str(&mut self, s: &str) -> Result<(), TemplateError> {
        if self.buf.len().saturating_add(s.len()) > self.max_bytes {
            return Err(self.over_limit());
        }
        self.buf.push_str(s);
        Ok(())
    }

    #[inline]
    fn push_char(&mut self, c: char) -> Result<(), TemplateError> {
        if self.buf.len().saturating_add(c.len_utf8()) > self.max_bytes {
            return Err(self.over_limit());
        }
        self.buf.push(c);
        Ok(())
    }

    /// Streams `n` in base 10 using a stack buffer (zero heap allocations).
    #[inline]
    fn push_i64(&mut self, n: i64) -> Result<(), TemplateError> {
        let mut buf = [0u8; 24];
        let mut i = buf.len();
        let neg = n < 0;
        let mut v = n.unsigned_abs();
        if v == 0 {
            return self.push_char('0');
        }
        while v > 0 {
            i -= 1;
            buf[i] = b'0' + (v % 10) as u8;
            v /= 10;
        }
        if neg {
            i -= 1;
            buf[i] = b'-';
        }
        self.push_str(std::str::from_utf8(&buf[i..]).expect("ascii"))
    }

    /// Streams finite `f` with `Display` under `max_bytes` (zero heap allocation).
    fn push_f64(&mut self, f: f64) -> Result<(), TemplateError> {
        use std::fmt::Write as _;
        struct LimWriter<'a>(&'a mut BoundedOut, bool);
        impl std::fmt::Write for LimWriter<'_> {
            fn write_str(&mut self, s: &str) -> std::fmt::Result {
                if self.0.push_str(s).is_err() {
                    self.1 = true;
                    return Err(std::fmt::Error);
                }
                Ok(())
            }
        }
        let mut w = LimWriter(self, false);
        let _ = write!(w, "{f}");
        if w.1 { Err(self.over_limit()) } else { Ok(()) }
    }

    /// Streams `text` with HTML escaping matching MiniJinja / `htmlize`:
    /// `&`, `<`, `>`, `"`, `'`, `/`.
    fn push_html_escaped(&mut self, text: &str) -> Result<(), TemplateError> {
        let mut last = 0usize;
        for (i, &b) in text.as_bytes().iter().enumerate() {
            let esc = match b {
                b'&' => "&amp;",
                b'<' => "&lt;",
                b'>' => "&gt;",
                b'"' => "&quot;",
                b'\'' => "&#x27;",
                b'/' => "&#x2f;",
                _ => continue,
            };
            if i > last {
                self.push_str(&text[last..i])?;
            }
            self.push_str(esc)?;
            last = i + 1;
        }
        if last < text.len() {
            self.push_str(&text[last..])?;
        }
        Ok(())
    }
}

/// A flat borrowed or scalar evaluation result—never an owned collection.
#[derive(Clone, Copy, Debug)]
enum ValRef<'a> {
    Undefined,
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(&'a str),
    List(&'a [TemplateValue]),
    Map(&'a BTreeMap<String, TemplateValue>),
}

impl<'a> ValRef<'a> {
    #[inline]
    fn from_value(tv: &'a TemplateValue) -> Self {
        match tv {
            TemplateValue::Null => Self::Null,
            TemplateValue::Bool(b) => Self::Bool(*b),
            TemplateValue::Int(n) => Self::Int(*n),
            TemplateValue::Float(f) => Self::Float(*f),
            TemplateValue::Str(s) => Self::Str(s.as_str()),
            TemplateValue::List(l) => Self::List(l.as_slice()),
            TemplateValue::Map(m) => Self::Map(m),
        }
    }

    #[inline]
    fn from_literal(lit: &'a Literal) -> Self {
        match lit {
            Literal::Null => Self::Null,
            Literal::Bool(b) => Self::Bool(*b),
            Literal::Int(n) => Self::Int(*n),
            Literal::Float(f) => Self::Float(*f),
            Literal::Str(s) => Self::Str(s.as_str()),
        }
    }

    fn is_true(self) -> bool {
        match self {
            Self::Undefined | Self::Null => false,
            Self::Bool(b) => b,
            Self::Int(n) => n != 0,
            Self::Float(f) => f != 0.0 && !f.is_nan(),
            Self::Str(s) => !s.is_empty(),
            Self::List(l) => !l.is_empty(),
            Self::Map(m) => !m.is_empty(),
        }
    }

    fn as_f64(self) -> Option<f64> {
        match self {
            Self::Int(n) => Some(n as f64),
            Self::Float(f) => Some(f),
            _ => None,
        }
    }

    fn as_fluent_arg(self) -> Option<FluentArg<'a>> {
        match self {
            Self::Str(s) => Some(FluentArg::Str(s)),
            Self::Int(n) => Some(FluentArg::Int(n)),
            Self::Float(f) => Some(FluentArg::Float(f)),
            Self::Bool(b) => Some(FluentArg::Bool(b)),
            _ => None,
        }
    }

    fn equals(self, other: ValRef<'a>) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => a == b,
            (Self::Int(a), Self::Float(b)) => (a as f64) == b,
            (Self::Float(a), Self::Int(b)) => a == (b as f64),
            (Self::Str(a), Self::Str(b)) => a == b,
            (Self::List(a), Self::List(b)) => a == b,
            (Self::Map(a), Self::Map(b)) => a == b,
            _ => false,
        }
    }

    fn partial_cmp(self, other: ValRef<'a>) -> Option<std::cmp::Ordering> {
        match (self, other) {
            (Self::Int(a), Self::Int(b)) => Some(a.cmp(&b)),
            (Self::Str(a), Self::Str(b)) => Some(a.cmp(b)),
            (a, b) => a.as_f64()?.partial_cmp(&b.as_f64()?),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct LoopState {
    index0: usize,
    len: usize,
}

#[derive(Default)]
struct ScopeFrame<'a> {
    bindings: Vec<(&'a str, ValRef<'a>)>,
    loop_state: Option<LoopState>,
    imports: Vec<(&'a str, &'a str)>,
    imported_macros: Vec<(&'a str, (&'a str, &'a str))>,
}

struct CallerFrame<'a> {
    template_name: &'a str,
    body: &'a [Node],
    scope_depth: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoopFlow {
    None,
    Continue,
    Break,
}

/// Renders entry template `name` from `set` into a `String`.
pub fn render_set(
    set: &TemplateSet,
    name: &str,
    context: &BTreeMap<String, TemplateValue>,
    fluent: Option<&dyn FluentLookup>,
    limits: RenderLimits,
    autoescape_html: bool,
) -> Result<String, TemplateError> {
    let entry = set
        .templates
        .get(name)
        .ok_or_else(|| TemplateError::missing(format!("template `{name}` not found")))?;

    // Resolve inheritance chain (child → parent → ... → root); child blocks win.
    let mut chain = vec![(name, entry)];
    let mut current = entry;
    while let Some(parent_name) = current.extends.as_deref() {
        if chain.len() > limits.max_depth {
            return Err(TemplateError::limit(format!(
                "template inheritance depth exceeds max_depth ({})",
                limits.max_depth
            )));
        }
        let parent = set.templates.get(parent_name).ok_or_else(|| {
            TemplateError::missing(format!("extended template `{parent_name}` not found"))
        })?;
        chain.push((parent_name, parent));
        current = parent;
    }

    let mut block_overrides: HashMap<&str, (&str, &[Node])> = HashMap::new();
    for &(tpl_name, tpl) in &chain {
        for (block_name, body) in &tpl.blocks {
            block_overrides
                .entry(block_name.as_str())
                .or_insert((tpl_name, body.as_slice()));
        }
    }

    let &(root_name, root_tpl) = chain.last().unwrap();
    let mut ev = Evaluator {
        set,
        context,
        fluent,
        limits,
        steps_left: limits.max_steps,
        depth: 0,
        autoescape_html,
        out: BoundedOut::new(limits.max_output_bytes),
        scopes: vec![ScopeFrame::default()],
        callers: Vec::new(),
        block_overrides,
        loop_flow: LoopFlow::None,
    };

    // Register top-level imports from child templates before rendering root.
    for &(_, tpl) in &chain[..chain.len() - 1] {
        for node in &tpl.body {
            match node {
                Node::Import { path, alias } => ev.register_import(path, alias, false)?,
                Node::FromImport { path, names } => ev.register_from_import(path, names, false)?,
                _ => {}
            }
        }
    }

    ev.eval_nodes(root_name, &root_tpl.body)?;
    Ok(ev.out.buf)
}

struct Evaluator<'a> {
    set: &'a TemplateSet,
    context: &'a BTreeMap<String, TemplateValue>,
    fluent: Option<&'a dyn FluentLookup>,
    limits: RenderLimits,
    steps_left: u64,
    depth: usize,
    autoescape_html: bool,
    out: BoundedOut,
    scopes: Vec<ScopeFrame<'a>>,
    callers: Vec<CallerFrame<'a>>,
    block_overrides: HashMap<&'a str, (&'a str, &'a [Node])>,
    loop_flow: LoopFlow,
}

impl<'a> Evaluator<'a> {
    #[inline]
    fn step(&mut self) -> Result<(), TemplateError> {
        if self.steps_left == 0 {
            return Err(TemplateError::limit(format!(
                "template exceeded max_steps ({})",
                self.limits.max_steps
            )));
        }
        self.steps_left -= 1;
        Ok(())
    }

    fn get_template(
        &self,
        path: &str,
        role: &str,
    ) -> Result<&'a super::CompiledTemplate, TemplateError> {
        self.set
            .templates
            .get(path)
            .ok_or_else(|| TemplateError::missing(format!("{role} template `{path}` not found")))
    }

    fn register_import(
        &mut self,
        path: &'a str,
        alias: &'a str,
        validate: bool,
    ) -> Result<(), TemplateError> {
        if validate {
            self.get_template(path, "imported")?;
        }
        self.scopes.last_mut().unwrap().imports.push((alias, path));
        Ok(())
    }

    fn register_from_import(
        &mut self,
        path: &'a str,
        names: &'a [(String, String)],
        validate: bool,
    ) -> Result<(), TemplateError> {
        let target = if validate {
            Some(self.get_template(path, "imported")?)
        } else {
            None
        };
        for (orig, alias) in names {
            if let Some(target) = target
                && !target.macros.contains_key(orig)
            {
                return Err(TemplateError::missing(format!(
                    "macro `{orig}` not found in `{path}`"
                )));
            }
            self.scopes
                .last_mut()
                .unwrap()
                .imported_macros
                .push((alias.as_str(), (path, orig.as_str())));
        }
        Ok(())
    }

    fn eval_nodes(&mut self, tpl_name: &'a str, nodes: &'a [Node]) -> Result<(), TemplateError> {
        for node in nodes {
            if self.loop_flow != LoopFlow::None {
                break;
            }
            self.eval_node(tpl_name, node)?;
        }
        Ok(())
    }

    fn eval_node(&mut self, tpl_name: &'a str, node: &'a Node) -> Result<(), TemplateError> {
        match node {
            Node::Text(text) => self.out.push_str(text),
            Node::Emit { expr, mode } => {
                self.step()?;
                let val = self.eval_expr(expr)?;
                if matches!(val, ValRef::Undefined) {
                    return Err(TemplateError::undefined(format!(
                        "undefined variable `{}`",
                        describe_expr(expr)
                    )));
                }
                match mode {
                    EmitMode::HtmlEscaped => self.write_val(val, self.autoescape_html),
                    EmitMode::Raw => self.write_val(val, false),
                    EmitMode::Json => self.write_json(val, self.autoescape_html),
                }
            }
            Node::EmitJsonObject(pairs) => {
                self.step()?;
                let escape = self.autoescape_html;
                self.out.push_char('{')?;
                for (i, (key, expr)) in pairs.iter().enumerate() {
                    if i > 0 {
                        self.out.push_char(',')?;
                    }
                    self.write_json_string(key, escape)?;
                    self.out.push_char(':')?;
                    let val = self.eval_expr(expr)?;
                    self.write_json(val, escape)?;
                }
                self.out.push_char('}')
            }
            Node::MacroCall {
                namespace,
                name,
                args,
                body,
            } => self.invoke_macro(tpl_name, namespace.as_deref(), name, args, body.as_deref()),
            Node::EmitCaller => {
                self.step()?;
                let Some(caller) = self.callers.pop() else {
                    return Err(TemplateError::invalid(
                        "`caller()` used outside a `{% call %}` macro",
                    ));
                };
                let saved = self.scopes.split_off(caller.scope_depth);
                let res = self.eval_nodes(caller.template_name, caller.body);
                self.scopes.extend(saved);
                self.callers.push(caller);
                res
            }
            Node::Fluent {
                key,
                args,
                fallback,
            } => {
                self.step()?;
                let ValRef::Str(key_str) = self.eval_expr(key)? else {
                    return Err(TemplateError::invalid(
                        "Fluent message key must be a string",
                    ));
                };
                let mut fargs = Vec::with_capacity(args.len());
                for (k, expr) in args {
                    if let Some(arg) = self.eval_expr(expr)?.as_fluent_arg() {
                        fargs.push((k.as_str(), arg));
                    }
                }
                if let Some(formatted) = self.fluent.and_then(|f| f.format(key_str, &fargs)) {
                    self.out.push_str(&formatted)
                } else if let Some(fb) = fallback {
                    self.eval_nodes(tpl_name, fb)
                } else if self.autoescape_html {
                    self.out.push_html_escaped(key_str)
                } else {
                    self.out.push_str(key_str)
                }
            }
            Node::If {
                branches,
                else_body,
            } => {
                self.step()?;
                for (cond, body) in branches {
                    if self.eval_expr(cond)?.is_true() {
                        return self.eval_nodes(tpl_name, body);
                    }
                }
                self.eval_nodes(tpl_name, else_body)
            }
            Node::For {
                vars,
                iter,
                body,
                else_body,
            } => self.eval_for(tpl_name, vars, iter, body, else_body),
            Node::Include(path) => {
                self.step()?;
                if self.depth >= self.limits.max_depth {
                    return Err(TemplateError::limit(format!(
                        "include/call depth exceeds max_depth ({})",
                        self.limits.max_depth
                    )));
                }
                let included = self.get_template(path, "included")?;
                self.depth += 1;
                self.scopes.push(ScopeFrame::default());
                let res = self.eval_nodes(path.as_str(), &included.body);
                self.scopes.pop();
                self.depth -= 1;
                res
            }
            Node::Block(name) => {
                self.step()?;
                if let Some(&(ov_tpl, ov_body)) = self.block_overrides.get(name.as_str()) {
                    self.eval_nodes(ov_tpl, ov_body)
                } else if let Some(body) = self
                    .set
                    .templates
                    .get(tpl_name)
                    .and_then(|t| t.blocks.get(name.as_str()))
                {
                    self.eval_nodes(tpl_name, body)
                } else {
                    Ok(())
                }
            }
            Node::Import { path, alias } => {
                self.step()?;
                self.register_import(path, alias, true)
            }
            Node::FromImport { path, names } => {
                self.step()?;
                self.register_from_import(path, names, true)
            }
            Node::Break => {
                self.step()?;
                self.loop_flow = LoopFlow::Break;
                Ok(())
            }
            Node::Continue => {
                self.step()?;
                self.loop_flow = LoopFlow::Continue;
                Ok(())
            }
        }
    }

    fn eval_for(
        &mut self,
        tpl_name: &'a str,
        vars: &'a [String],
        iter: &'a ForIter,
        body: &'a [Node],
        else_body: &'a [Node],
    ) -> Result<(), TemplateError> {
        self.step()?;
        match iter {
            ForIter::Range { start, end } => {
                let s = match start {
                    Some(e) => match self.eval_expr(e)? {
                        ValRef::Int(n) => n,
                        _ => {
                            return Err(TemplateError::invalid(
                                "`range()` start must be an integer",
                            ));
                        }
                    },
                    None => 0,
                };
                let ValRef::Int(e) = self.eval_expr(end)? else {
                    return Err(TemplateError::invalid("`range()` end must be an integer"));
                };
                let len = if e <= s {
                    0
                } else {
                    let count = (e as i128 - s as i128) as u64;
                    if count > self.steps_left {
                        return Err(TemplateError::limit(format!(
                            "template exceeded max_steps ({})",
                            self.limits.max_steps
                        )));
                    }
                    usize::try_from(count).unwrap_or(usize::MAX)
                };
                self.run_loop(len, tpl_name, body, else_body, |idx, bindings| {
                    bindings.push((vars[0].as_str(), ValRef::Int(s + idx as i64)));
                    Ok(())
                })
            }
            ForIter::StaticList(items) => {
                self.run_for_slice(tpl_name, vars, items, body, else_body)
            }
            ForIter::Expr(expr) => match self.eval_expr(expr)? {
                ValRef::List(items) => self.run_for_slice(tpl_name, vars, items, body, else_body),
                ValRef::Map(map) => {
                    let mut it = map.iter();
                    self.run_loop(map.len(), tpl_name, body, else_body, |_, bindings| {
                        let (k, v) = it.next().unwrap();
                        bindings.push((vars[0].as_str(), ValRef::Str(k.as_str())));
                        if vars.len() == 2 {
                            bindings.push((vars[1].as_str(), ValRef::from_value(v)));
                        }
                        Ok(())
                    })
                }
                ValRef::Undefined => Err(TemplateError::undefined(format!(
                    "undefined variable `{}` in `for` loop",
                    describe_expr(expr)
                ))),
                _ => Err(TemplateError::invalid("`for` target must be a list or map")),
            },
        }
    }

    fn run_for_slice(
        &mut self,
        tpl_name: &'a str,
        vars: &'a [String],
        items: &'a [TemplateValue],
        body: &'a [Node],
        else_body: &'a [Node],
    ) -> Result<(), TemplateError> {
        self.run_loop(items.len(), tpl_name, body, else_body, |idx, bindings| {
            let item = &items[idx];
            if vars.len() == 2 {
                let TemplateValue::List(pair) = item else {
                    return Err(TemplateError::invalid(
                        "2-variable `for` expects list items",
                    ));
                };
                bindings.push((
                    vars[0].as_str(),
                    pair.first().map_or(ValRef::Undefined, ValRef::from_value),
                ));
                bindings.push((
                    vars[1].as_str(),
                    pair.get(1).map_or(ValRef::Undefined, ValRef::from_value),
                ));
            } else {
                bindings.push((vars[0].as_str(), ValRef::from_value(item)));
            }
            Ok(())
        })
    }

    /// Runs `len` iterations in a reused scope frame, handling `step()`,
    /// `LoopState`, and `{% break %}` / `{% continue %}` with zero per-row allocs.
    #[inline]
    fn run_loop(
        &mut self,
        len: usize,
        tpl_name: &'a str,
        body: &'a [Node],
        else_body: &'a [Node],
        mut bind: impl FnMut(usize, &mut Vec<(&'a str, ValRef<'a>)>) -> Result<(), TemplateError>,
    ) -> Result<(), TemplateError> {
        if len == 0 {
            return self.eval_nodes(tpl_name, else_body);
        }
        self.scopes.push(ScopeFrame::default());
        let res = (|| -> Result<(), TemplateError> {
            for idx in 0..len {
                self.step()?;
                let frame = self.scopes.last_mut().unwrap();
                frame.bindings.clear();
                bind(idx, &mut frame.bindings)?;
                frame.loop_state = Some(LoopState { index0: idx, len });
                self.eval_nodes(tpl_name, body)?;
                match self.loop_flow {
                    LoopFlow::None => {}
                    LoopFlow::Continue => self.loop_flow = LoopFlow::None,
                    LoopFlow::Break => {
                        self.loop_flow = LoopFlow::None;
                        break;
                    }
                }
            }
            Ok(())
        })();
        self.scopes.pop();
        res
    }

    fn resolve_macro(
        &self,
        caller_tpl: &'a str,
        namespace: Option<&str>,
        macro_name: &str,
    ) -> Result<(&'a str, &'a MacroDef), TemplateError> {
        if namespace.is_none()
            && let Some(def) = self
                .set
                .templates
                .get(caller_tpl)
                .and_then(|t| t.macros.get(macro_name))
        {
            return Ok((caller_tpl, def));
        }
        let (target, orig) = if let Some(ns) = namespace {
            let target = self
                .scopes
                .iter()
                .rev()
                .find_map(|f| {
                    f.imports
                        .iter()
                        .rev()
                        .find(|(a, _)| *a == ns)
                        .map(|(_, p)| *p)
                })
                .ok_or_else(|| {
                    TemplateError::undefined(format!("unknown template namespace `{ns}`"))
                })?;
            (target, macro_name)
        } else {
            self.scopes
                .iter()
                .rev()
                .find_map(|f| {
                    f.imported_macros
                        .iter()
                        .rev()
                        .find(|(a, _)| *a == macro_name)
                        .map(|(_, pair)| *pair)
                })
                .ok_or_else(|| TemplateError::undefined(format!("unknown macro `{macro_name}`")))?
        };
        let tpl = self.get_template(target, "imported")?;
        let def = tpl.macros.get(orig).ok_or_else(|| match namespace {
            Some(ns) => TemplateError::undefined(format!("macro `{ns}.{orig}` not found")),
            None => TemplateError::undefined(format!("macro `{orig}` not found")),
        })?;
        Ok((target, def))
    }

    fn invoke_macro(
        &mut self,
        caller_tpl: &'a str,
        namespace: Option<&str>,
        macro_name: &str,
        args: &'a [CallArg],
        call_body: Option<&'a [Node]>,
    ) -> Result<(), TemplateError> {
        self.step()?;
        if self.depth >= self.limits.max_depth {
            return Err(TemplateError::limit(format!(
                "macro call depth exceeds max_depth ({})",
                self.limits.max_depth
            )));
        }
        let (def_tpl_name, def) = self.resolve_macro(caller_tpl, namespace, macro_name)?;

        let mut positional = Vec::new();
        let mut named = Vec::new();
        for arg in args {
            match arg {
                CallArg::Positional(e) => positional.push(self.eval_expr(e)?),
                CallArg::Named(k, e) => named.push((k.as_str(), self.eval_expr(e)?)),
            }
        }

        let mut frame = ScopeFrame::default();
        for (idx, param) in def.params.iter().enumerate() {
            let val = named
                .iter()
                .rev()
                .find(|(k, _)| *k == param.name)
                .map(|(_, v)| *v)
                .or_else(|| positional.get(idx).copied())
                .or_else(|| param.default.as_ref().map(ValRef::from_literal))
                .unwrap_or(ValRef::Undefined);
            frame.bindings.push((param.name.as_str(), val));
        }

        if let Some(body) = call_body {
            self.callers.push(CallerFrame {
                template_name: caller_tpl,
                body,
                scope_depth: self.scopes.len(),
            });
        }
        self.depth += 1;
        self.scopes.push(frame);
        let res = self.eval_nodes(def_tpl_name, &def.body);
        self.scopes.pop();
        self.depth -= 1;
        if call_body.is_some() {
            self.callers.pop();
        }
        res
    }

    fn eval_expr(&mut self, expr: &'a Expr) -> Result<ValRef<'a>, TemplateError> {
        self.step()?;
        match expr {
            Expr::Literal(lit) => Ok(ValRef::from_literal(lit)),
            Expr::Ident(name) => {
                if name == "caller" {
                    return Ok(if self.callers.is_empty() {
                        ValRef::Undefined
                    } else {
                        ValRef::Bool(true)
                    });
                }
                for frame in self.scopes.iter().rev() {
                    if let Some((_, val)) = frame.bindings.iter().rev().find(|(k, _)| *k == name) {
                        return Ok(*val);
                    }
                }
                Ok(self
                    .context
                    .get(name)
                    .map_or(ValRef::Undefined, ValRef::from_value))
            }
            Expr::Field(base, field) => {
                if let Expr::Ident(id) = base.as_ref()
                    && id == "loop"
                    && let Some(ls) = self.scopes.iter().rev().find_map(|f| f.loop_state)
                {
                    return Ok(match field.as_str() {
                        "index0" => ValRef::Int(ls.index0 as i64),
                        "index" => ValRef::Int((ls.index0 + 1) as i64),
                        "first" => ValRef::Bool(ls.index0 == 0),
                        "last" => ValRef::Bool(ls.index0 + 1 == ls.len),
                        "length" => ValRef::Int(ls.len as i64),
                        _ => ValRef::Undefined,
                    });
                }
                Ok(match self.eval_expr(base)? {
                    ValRef::Map(map) => {
                        map.get(field).map_or(ValRef::Undefined, ValRef::from_value)
                    }
                    _ => ValRef::Undefined,
                })
            }
            Expr::Index(base, index) => {
                let b = self.eval_expr(base)?;
                let idx = self.eval_expr(index)?;
                Ok(match (b, idx) {
                    (ValRef::List(list), ValRef::Int(i)) => {
                        let resolved = if i < 0 {
                            list.len().checked_sub(i.unsigned_abs() as usize)
                        } else {
                            usize::try_from(i).ok()
                        };
                        resolved
                            .and_then(|u| list.get(u))
                            .map_or(ValRef::Undefined, ValRef::from_value)
                    }
                    (ValRef::Map(map), ValRef::Str(k)) => {
                        map.get(k).map_or(ValRef::Undefined, ValRef::from_value)
                    }
                    _ => ValRef::Undefined,
                })
            }
            Expr::Not(inner) => Ok(ValRef::Bool(!self.eval_expr(inner)?.is_true())),
            Expr::Neg(inner) => match self.eval_expr(inner)? {
                ValRef::Int(n) => Ok(ValRef::Int(n.saturating_neg())),
                ValRef::Float(f) => Ok(ValRef::Float(-f)),
                _ => Err(TemplateError::invalid("unary `-` requires a number")),
            },
            Expr::IsDefined { expr, negated } => {
                let defined = !matches!(self.eval_expr(expr)?, ValRef::Undefined);
                Ok(ValRef::Bool(if *negated { !defined } else { defined }))
            }
            Expr::Len(inner) => {
                let len = match self.eval_expr(inner)? {
                    ValRef::Str(s) => Some(s.chars().count()),
                    ValRef::List(l) => Some(l.len()),
                    ValRef::Map(m) => Some(m.len()),
                    _ => None,
                };
                match len {
                    Some(n) => Ok(ValRef::Int(i64::try_from(n).unwrap_or(i64::MAX))),
                    None => Err(TemplateError::invalid(
                        "`len`/`length` requires a string, list, or map",
                    )),
                }
            }
            Expr::Default { expr, fallback } => {
                let v = self.eval_expr(expr)?;
                if matches!(v, ValRef::Undefined | ValRef::Null) {
                    self.eval_expr(fallback)
                } else {
                    Ok(v)
                }
            }
            Expr::BinOp { op, left, right } => match op {
                BinOp::And => {
                    let l = self.eval_expr(left)?;
                    if !l.is_true() {
                        Ok(l)
                    } else {
                        self.eval_expr(right)
                    }
                }
                BinOp::Or => {
                    let l = self.eval_expr(left)?;
                    if l.is_true() {
                        Ok(l)
                    } else {
                        self.eval_expr(right)
                    }
                }
                BinOp::Eq | BinOp::Ne => {
                    let eq = self.eval_expr(left)?.equals(self.eval_expr(right)?);
                    Ok(ValRef::Bool(if *op == BinOp::Eq { eq } else { !eq }))
                }
                BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                    let l = self.eval_expr(left)?;
                    let r = self.eval_expr(right)?;
                    let Some(ord) = l.partial_cmp(r) else {
                        return Ok(ValRef::Bool(false));
                    };
                    Ok(ValRef::Bool(match op {
                        BinOp::Lt => ord.is_lt(),
                        BinOp::Le => ord.is_le(),
                        BinOp::Gt => ord.is_gt(),
                        BinOp::Ge => ord.is_ge(),
                        _ => unreachable!(),
                    }))
                }
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                    let l = self.eval_expr(left)?;
                    let r = self.eval_expr(right)?;
                    eval_numeric(*op, l, r)
                }
            },
        }
    }

    fn write_val(&mut self, val: ValRef<'_>, escape: bool) -> Result<(), TemplateError> {
        match val {
            ValRef::Null | ValRef::Undefined => Ok(()),
            ValRef::Bool(b) => self.out.push_str(if b { "true" } else { "false" }),
            ValRef::Int(n) => self.out.push_i64(n),
            ValRef::Float(f) if f.is_finite() => self.out.push_f64(f),
            ValRef::Float(_) => Ok(()),
            ValRef::Str(s) if escape => self.out.push_html_escaped(s),
            ValRef::Str(s) => self.out.push_str(s),
            ValRef::List(_) | ValRef::Map(_) => self.write_json(val, escape),
        }
    }

    fn write_json(&mut self, val: ValRef<'_>, html_escape: bool) -> Result<(), TemplateError> {
        self.step()?;
        match val {
            ValRef::Null | ValRef::Undefined => self.out.push_str("null"),
            ValRef::Bool(b) => self.out.push_str(if b { "true" } else { "false" }),
            ValRef::Int(n) => self.out.push_i64(n),
            ValRef::Float(f) if f.is_finite() => self.out.push_f64(f),
            ValRef::Float(_) => self.out.push_str("null"),
            ValRef::Str(s) => self.write_json_string(s, html_escape),
            ValRef::List(list) => {
                self.out.push_char('[')?;
                for (i, item) in list.iter().enumerate() {
                    if i > 0 {
                        self.out.push_char(',')?;
                    }
                    self.write_json(ValRef::from_value(item), html_escape)?;
                }
                self.out.push_char(']')
            }
            ValRef::Map(map) => {
                self.out.push_char('{')?;
                for (i, (k, v)) in map.iter().enumerate() {
                    if i > 0 {
                        self.out.push_char(',')?;
                    }
                    self.write_json_string(k, html_escape)?;
                    self.out.push_char(':')?;
                    self.write_json(ValRef::from_value(v), html_escape)?;
                }
                self.out.push_char('}')
            }
        }
    }

    fn write_json_string(&mut self, s: &str, html_escape: bool) -> Result<(), TemplateError> {
        let quote = if html_escape { "&quot;" } else { "\"" };
        self.out.push_str(quote)?;
        for ch in s.chars() {
            match ch {
                '"' => {
                    self.out.push_char('\\')?;
                    self.out.push_str(quote)?;
                }
                '\\' => self.out.push_str("\\\\")?,
                '\n' => self.out.push_str("\\n")?,
                '\r' => self.out.push_str("\\r")?,
                '\t' => self.out.push_str("\\t")?,
                '\x08' => self.out.push_str("\\b")?,
                '\x0c' => self.out.push_str("\\f")?,
                c if (c as u32) < 0x20 => {
                    const HEX: &[u8; 16] = b"0123456789abcdef";
                    let n = c as usize;
                    let esc = [b'\\', b'u', b'0', b'0', HEX[(n >> 4) & 0xf], HEX[n & 0xf]];
                    self.out
                        .push_str(std::str::from_utf8(&esc).expect("ascii"))?;
                }
                '&' if html_escape => self.out.push_str("&amp;")?,
                '<' if html_escape => self.out.push_str("&lt;")?,
                '>' if html_escape => self.out.push_str("&gt;")?,
                '\'' if html_escape => self.out.push_str("&#x27;")?,
                '/' if html_escape => self.out.push_str("&#x2f;")?,
                c => self.out.push_char(c)?,
            }
        }
        self.out.push_str(quote)
    }
}

fn describe_expr(expr: &Expr) -> String {
    match expr {
        Expr::Ident(name) => name.clone(),
        Expr::Field(base, field) => format!("{}.{field}", describe_expr(base)),
        Expr::Index(base, _) => format!("{}[...]", describe_expr(base)),
        _ => "<expression>".to_owned(),
    }
}

fn eval_numeric(op: BinOp, l: ValRef<'_>, r: ValRef<'_>) -> Result<ValRef<'static>, TemplateError> {
    if let (ValRef::Int(a), ValRef::Int(b)) = (l, r) {
        return match op {
            BinOp::Add => Ok(ValRef::Int(a.saturating_add(b))),
            BinOp::Sub => Ok(ValRef::Int(a.saturating_sub(b))),
            BinOp::Mul => Ok(ValRef::Int(a.saturating_mul(b))),
            BinOp::Div if b == 0 => Err(TemplateError::invalid("division by zero")),
            BinOp::Div => Ok(ValRef::Float(a as f64 / b as f64)),
            BinOp::Rem if b == 0 => Err(TemplateError::invalid("remainder by zero")),
            BinOp::Rem => Ok(ValRef::Int(a.checked_rem(b).unwrap_or(0))),
            _ => unreachable!(),
        };
    }
    let (Some(fa), Some(fb)) = (l.as_f64(), r.as_f64()) else {
        return Err(TemplateError::invalid(
            "arithmetic operators (`+`, `-`, `*`, `/`, `%`) accept numbers only (ADR 0053)",
        ));
    };
    let res = match op {
        BinOp::Add => fa + fb,
        BinOp::Sub => fa - fb,
        BinOp::Mul => fa * fb,
        BinOp::Div if fb == 0.0 => return Err(TemplateError::invalid("division by zero")),
        BinOp::Div => fa / fb,
        BinOp::Rem if fb == 0.0 => return Err(TemplateError::invalid("remainder by zero")),
        BinOp::Rem => fa % fb,
        _ => unreachable!(),
    };
    if !res.is_finite() {
        return Err(TemplateError::invalid("non-finite arithmetic result"));
    }
    Ok(ValRef::Float(res))
}
