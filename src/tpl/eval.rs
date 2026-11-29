//! Streaming, zero-amplification template evaluator (ADR 0053).
//!
//! Writes directly into a byte-capped buffer under unified step, depth, and
//! output-byte limits. Loop variables and context lookups borrow directly from
//! `&TemplateValue` with zero per-iteration heap allocations.

use std::collections::{BTreeMap, HashMap};

use super::parser::{BinOp, CallArg, EmitMode, Expr, ForIter, MacroDef, Node};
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

    #[inline]
    fn push_str(&mut self, s: &str) -> Result<(), TemplateError> {
        if self.buf.len().saturating_add(s.len()) > self.max_bytes {
            return Err(TemplateError::limit(format!(
                "the rendered HTML is larger than max_output_bytes ({} bytes)",
                self.max_bytes
            )));
        }
        self.buf.push_str(s);
        Ok(())
    }

    #[inline]
    fn push_char(&mut self, c: char) -> Result<(), TemplateError> {
        if self.buf.len().saturating_add(c.len_utf8()) > self.max_bytes {
            return Err(TemplateError::limit(format!(
                "the rendered HTML is larger than max_output_bytes ({} bytes)",
                self.max_bytes
            )));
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
        // SAFETY: `buf[i..]` contains only ASCII digits and optional '-'.
        let s = std::str::from_utf8(&buf[i..]).expect("ascii");
        self.push_str(s)
    }

    /// Streams finite `f` with `Display` under `max_bytes` (zero heap allocation).
    fn push_f64(&mut self, f: f64) -> Result<(), TemplateError> {
        use std::fmt::Write as _;
        let mut over = false;
        struct LimWriter<'a> {
            out: &'a mut BoundedOut,
            over: &'a mut bool,
        }
        impl std::fmt::Write for LimWriter<'_> {
            fn write_str(&mut self, s: &str) -> std::fmt::Result {
                if self.out.push_str(s).is_err() {
                    *self.over = true;
                    return Err(std::fmt::Error);
                }
                Ok(())
            }
        }
        let mut w = LimWriter {
            out: self,
            over: &mut over,
        };
        let _ = write!(w, "{f}");
        if over {
            return Err(TemplateError::limit(format!(
                "the rendered HTML is larger than max_output_bytes ({} bytes)",
                self.max_bytes
            )));
        }
        Ok(())
    }

    /// Streams `text` with HTML escaping matching MiniJinja / `htmlize`:
    /// `&`, `<`, `>`, `"`, `'`, `/`.
    fn push_html_escaped(&mut self, text: &str) -> Result<(), TemplateError> {
        let bytes = text.as_bytes();
        let mut last = 0usize;
        for (i, &b) in bytes.iter().enumerate() {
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

/// A borrowed or scalar evaluation result—never an owned collection.
#[derive(Clone, Copy, Debug)]
enum ValRef<'a> {
    Ref(&'a TemplateValue),
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(&'a str),
    Undefined,
}

impl<'a> ValRef<'a> {
    fn is_true(self) -> bool {
        match self {
            Self::Ref(v) => v.is_true(),
            Self::Null | Self::Undefined => false,
            Self::Bool(b) => b,
            Self::Int(n) => n != 0,
            Self::Float(f) => f != 0.0 && !f.is_nan(),
            Self::Str(s) => !s.is_empty(),
        }
    }

    fn is_defined(self) -> bool {
        !matches!(self, Self::Undefined)
    }

    fn is_null_or_undef(self) -> bool {
        matches!(self, Self::Undefined | Self::Null | Self::Ref(TemplateValue::Null))
    }

    fn as_str(self) -> Option<&'a str> {
        match self {
            Self::Ref(TemplateValue::Str(s)) => Some(s.as_str()),
            Self::Str(s) => Some(s),
            _ => None,
        }
    }

    fn as_i64(self) -> Option<i64> {
        match self {
            Self::Ref(TemplateValue::Int(n)) => Some(*n),
            Self::Int(n) => Some(n),
            _ => None,
        }
    }

    fn as_fluent_arg(self) -> Option<FluentArg<'a>> {
        match self {
            Self::Ref(TemplateValue::Str(s)) => Some(FluentArg::Str(s.as_str())),
            Self::Str(s) => Some(FluentArg::Str(s)),
            Self::Ref(TemplateValue::Int(n)) => Some(FluentArg::Int(*n)),
            Self::Int(n) => Some(FluentArg::Int(n)),
            Self::Ref(TemplateValue::Float(f)) => Some(FluentArg::Float(*f)),
            Self::Float(f) => Some(FluentArg::Float(f)),
            Self::Ref(TemplateValue::Bool(b)) => Some(FluentArg::Bool(*b)),
            Self::Bool(b) => Some(FluentArg::Bool(b)),
            _ => None,
        }
    }

    fn equals(self, other: ValRef<'_>) -> bool {
        match (self.normalize(), other.normalize()) {
            (Norm::Null, Norm::Null) => true,
            (Norm::Bool(a), Norm::Bool(b)) => a == b,
            (Norm::Int(a), Norm::Int(b)) => a == b,
            (Norm::Float(a), Norm::Float(b)) => a == b,
            (Norm::Int(a), Norm::Float(b)) => (a as f64) == b,
            (Norm::Float(a), Norm::Int(b)) => a == (b as f64),
            (Norm::Str(a), Norm::Str(b)) => a == b,
            (Norm::Ref(a), Norm::Ref(b)) => a == b,
            _ => false,
        }
    }

    fn partial_cmp(self, other: ValRef<'_>) -> Option<std::cmp::Ordering> {
        match (self.normalize(), other.normalize()) {
            (Norm::Int(a), Norm::Int(b)) => Some(a.cmp(&b)),
            (Norm::Float(a), Norm::Float(b)) => a.partial_cmp(&b),
            (Norm::Int(a), Norm::Float(b)) => (a as f64).partial_cmp(&b),
            (Norm::Float(a), Norm::Int(b)) => a.partial_cmp(&(b as f64)),
            (Norm::Str(a), Norm::Str(b)) => Some(a.cmp(b)),
            _ => None,
        }
    }

    fn normalize(self) -> Norm<'a> {
        match self {
            Self::Null | Self::Ref(TemplateValue::Null) => Norm::Null,
            Self::Bool(b) => Norm::Bool(b),
            Self::Ref(TemplateValue::Bool(b)) => Norm::Bool(*b),
            Self::Int(n) => Norm::Int(n),
            Self::Ref(TemplateValue::Int(n)) => Norm::Int(*n),
            Self::Float(f) => Norm::Float(f),
            Self::Ref(TemplateValue::Float(f)) => Norm::Float(*f),
            Self::Str(s) => Norm::Str(s),
            Self::Ref(TemplateValue::Str(s)) => Norm::Str(s.as_str()),
            Self::Ref(v) => Norm::Ref(v),
            Self::Undefined => Norm::Undefined,
        }
    }
}

enum Norm<'a> {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(&'a str),
    Ref(&'a TemplateValue),
    Undefined,
}

/// Zero-allocation loop metadata (`loop.index0`, `loop.index`, `loop.first`,
/// `loop.last`, `loop.length`).
#[derive(Clone, Copy, Debug)]
struct LoopState {
    index0: usize,
    len: usize,
}

/// A lexical frame on the evaluator's scope stack.
struct ScopeFrame<'a> {
    bindings: Vec<(&'a str, ValRef<'a>)>,
    loop_state: Option<LoopState>,
    /// Imported namespaces: `alias -> template_name`.
    imports: Vec<(&'a str, &'a str)>,
    /// Directly imported macros: `alias -> (template_name, orig_macro_name)`.
    imported_macros: Vec<(&'a str, (&'a str, &'a str))>,
}

impl<'a> ScopeFrame<'a> {
    fn new() -> Self {
        Self {
            bindings: Vec::new(),
            loop_state: None,
            imports: Vec::new(),
            imported_macros: Vec::new(),
        }
    }
}

/// Active `{% call %}` body closure passed to a macro for `{{ caller() }}`.
struct CallerFrame<'a> {
    template_name: &'a str,
    body: &'a [Node],
    scope_depth: usize,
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

    // Resolve inheritance chain (child → parent → ... → root), collecting
    // block overrides (child wins over parent).
    let mut chain: Vec<(&str, &super::CompiledTemplate)> = vec![(name, entry)];
    let mut current = entry;
    while let Some(parent_name) = current.extends.as_deref() {
        if chain.len() > limits.max_depth {
            return Err(TemplateError::limit(format!(
                "template inheritance depth exceeds max_depth ({})",
                limits.max_depth
            )));
        }
        let parent = set
            .templates
            .get(parent_name)
            .ok_or_else(|| TemplateError::missing(format!("parent template `{parent_name}` not found")))?;
        chain.push((parent_name, parent));
        current = parent;
    }

    let mut block_overrides: HashMap<&str, (&str, &[Node])> = HashMap::new();
    // Walk from root to child so child blocks override parent blocks.
    for &(tpl_name, tpl) in chain.iter().rev() {
        for (bname, bbody) in &tpl.blocks {
            block_overrides.insert(bname.as_str(), (tpl_name, bbody.as_slice()));
        }
    }
    let (root_name, root_tpl) = *chain.last().unwrap();

    let mut ev = Evaluator {
        set,
        context,
        fluent,
        limits,
        steps_left: limits.max_steps,
        depth: 0,
        autoescape_html,
        out: BoundedOut::new(limits.max_output_bytes),
        scopes: vec![ScopeFrame::new()],
        callers: Vec::new(),
        block_overrides,
        loop_flow: LoopFlow::None,
    };

    // Process top-level imports from child templates before rendering root.
    for &(_tpl_name, tpl) in &chain[..chain.len() - 1] {
        for node in &tpl.body {
            match node {
                Node::Import { path, alias } => {
                    ev.scopes[0].imports.push((alias.as_str(), path.as_str()));
                }
                Node::FromImport { path, names } => {
                    for (orig, alias) in names {
                        ev.scopes[0]
                            .imported_macros
                            .push((alias.as_str(), (path.as_str(), orig.as_str())));
                    }
                }
                _ => {}
            }
        }
    }

    ev.eval_nodes(root_name, &root_tpl.body)?;
    Ok(ev.out.buf)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoopFlow {
    None,
    Continue,
    Break,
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
                    EmitMode::Json => self.write_json_val(val),
                }
            }
            Node::EmitJsonObject(pairs) => {
                self.step()?;
                self.write_json_object(pairs)
            }
            Node::EmitMacroCall {
                namespace,
                name,
                args,
            } => self.invoke_macro(tpl_name, namespace.as_deref(), name, args, None),
            Node::EmitCaller => {
                self.step()?;
                let Some(caller) = self.callers.pop() else {
                    return Err(TemplateError::invalid(
                        "`caller()` used outside a `{% call %}` macro",
                    ));
                };
                // Temporarily expose only the caller's outer scopes (preserving
                // macro scopes to restore after `caller()` finishes).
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
                let key_val = self.eval_expr(key)?;
                let Some(key_str) = key_val.as_str() else {
                    return Err(TemplateError::invalid(
                        "Fluent message key must be a string",
                    ));
                };
                let mut fargs: Vec<(&str, FluentArg<'_>)> = Vec::with_capacity(args.len());
                for (k, expr) in args {
                    let v = self.eval_expr(expr)?;
                    if let Some(arg) = v.as_fluent_arg() {
                        fargs.push((k.as_str(), arg));
                    }
                }
                if let Some(formatted) = self.fluent.and_then(|f| f.format(key_str, &fargs)) {
                    // Fluent string args were already HTML-escaped by
                    // `FluentLookup::format`; translator markup passes through.
                    self.out.push_str(&formatted)
                } else if let Some(fb) = fallback {
                    self.eval_nodes(tpl_name, fb)
                } else {
                    // Shorthand `{{ t("key") }}` without locale/key falls back
                    // to the escaped key string.
                    if self.autoescape_html {
                        self.out.push_html_escaped(key_str)
                    } else {
                        self.out.push_str(key_str)
                    }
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
            } => {
                self.step()?;
                match iter {
                    ForIter::Range { start, end } => {
                        let s = match start {
                            Some(e) => self.eval_expr(e)?.as_i64().ok_or_else(|| {
                                TemplateError::invalid("`range()` start must be an integer")
                            })?,
                            None => 0,
                        };
                        let e = self.eval_expr(end)?.as_i64().ok_or_else(|| {
                            TemplateError::invalid("`range()` end must be an integer")
                        })?;
                        if e <= s {
                            return self.eval_nodes(tpl_name, else_body);
                        }
                        let count = (e as i128 - s as i128) as u64;
                        if count > self.steps_left {
                            return Err(TemplateError::limit(format!(
                                "template exceeded max_steps ({})",
                                self.limits.max_steps
                            )));
                        }
                        let len = usize::try_from(count).unwrap_or(usize::MAX);
                        self.scopes.push(ScopeFrame::new());
                        let res = (|| -> Result<(), TemplateError> {
                            for idx in 0..len {
                                self.step()?;
                                let frame = self.scopes.last_mut().unwrap();
                                frame.bindings.clear();
                                frame.bindings.push((vars[0].as_str(), ValRef::Int(s + idx as i64)));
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
                    ForIter::StaticList(items) => {
                        if items.is_empty() {
                            return self.eval_nodes(tpl_name, else_body);
                        }
                        self.eval_for_slice(tpl_name, vars, items, body)
                    }
                    ForIter::Expr(expr) => {
                        let val = self.eval_expr(expr)?;
                        match val {
                            ValRef::Ref(TemplateValue::List(items)) => {
                                if items.is_empty() {
                                    return self.eval_nodes(tpl_name, else_body);
                                }
                                self.eval_for_slice(tpl_name, vars, items, body)
                            }
                            ValRef::Ref(TemplateValue::Map(map)) => {
                                if map.is_empty() {
                                    return self.eval_nodes(tpl_name, else_body);
                                }
                                let len = map.len();
                                self.scopes.push(ScopeFrame::new());
                                let res = (|| -> Result<(), TemplateError> {
                                    for (idx, (k, v)) in map.iter().enumerate() {
                                        self.step()?;
                                        let frame = self.scopes.last_mut().unwrap();
                                        frame.bindings.clear();
                                        if vars.len() == 2 {
                                            frame.bindings.push((vars[0].as_str(), ValRef::Str(k.as_str())));
                                            frame.bindings.push((vars[1].as_str(), ValRef::Ref(v)));
                                        } else {
                                            frame.bindings.push((vars[0].as_str(), ValRef::Str(k.as_str())));
                                        }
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
                            ValRef::Undefined => Err(TemplateError::undefined(format!(
                                "undefined variable `{}` in `for` loop",
                                describe_expr(expr)
                            ))),
                            _ => Err(TemplateError::invalid(
                                "`for` target must be a list or map",
                            )),
                        }
                    }
                }
            }
            Node::Include(path) => {
                self.step()?;
                if self.depth >= self.limits.max_depth {
                    return Err(TemplateError::limit(format!(
                        "include/call depth exceeds max_depth ({})",
                        self.limits.max_depth
                    )));
                }
                let included = self.set.templates.get(path).ok_or_else(|| {
                    TemplateError::missing(format!("included template `{path}` not found"))
                })?;
                self.depth += 1;
                self.scopes.push(ScopeFrame::new());
                let res = self.eval_nodes(path.as_str(), &included.body);
                self.scopes.pop();
                self.depth -= 1;
                res
            }
            Node::Block { name, body } => {
                self.step()?;
                if let Some(&(ov_tpl, ov_body)) = self.block_overrides.get(name.as_str()) {
                    self.eval_nodes(ov_tpl, ov_body)
                } else {
                    self.eval_nodes(tpl_name, body)
                }
            }
            Node::Import { path, alias } => {
                self.step()?;
                if !self.set.templates.contains_key(path) {
                    return Err(TemplateError::missing(format!(
                        "imported template `{path}` not found"
                    )));
                }
                self.scopes
                    .last_mut()
                    .unwrap()
                    .imports
                    .push((alias.as_str(), path.as_str()));
                Ok(())
            }
            Node::FromImport { path, names } => {
                self.step()?;
                let target = self.set.templates.get(path).ok_or_else(|| {
                    TemplateError::missing(format!("imported template `{path}` not found"))
                })?;
                for (orig, alias) in names {
                    if !target.macros.contains_key(orig) {
                        return Err(TemplateError::missing(format!(
                            "macro `{orig}` not found in `{path}`"
                        )));
                    }
                    self.scopes
                        .last_mut()
                        .unwrap()
                        .imported_macros
                        .push((alias.as_str(), (path.as_str(), orig.as_str())));
                }
                Ok(())
            }
            Node::Call {
                namespace,
                name,
                args,
                body,
            } => self.invoke_macro(tpl_name, namespace.as_deref(), name, args, Some(body)),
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

    fn eval_for_slice(
        &mut self,
        tpl_name: &'a str,
        vars: &'a [String],
        items: &'a [TemplateValue],
        body: &'a [Node],
    ) -> Result<(), TemplateError> {
        let len = items.len();
        self.scopes.push(ScopeFrame::new());
        let res = (|| -> Result<(), TemplateError> {
            for (idx, item) in items.iter().enumerate() {
                self.step()?;
                let frame = self.scopes.last_mut().unwrap();
                frame.bindings.clear();
                if vars.len() == 2 {
                    if let TemplateValue::List(pair) = item {
                        frame.bindings.push((
                            vars[0].as_str(),
                            pair.first().map_or(ValRef::Undefined, ValRef::Ref),
                        ));
                        frame.bindings.push((
                            vars[1].as_str(),
                            pair.get(1).map_or(ValRef::Undefined, ValRef::Ref),
                        ));
                    } else {
                        return Err(TemplateError::invalid(
                            "2-variable `for` expects list items",
                        ));
                    }
                } else {
                    frame.bindings.push((vars[0].as_str(), ValRef::Ref(item)));
                }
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

        let (def_tpl_name, def): (&'a str, &'a MacroDef) = if let Some(ns) = namespace {
            let target_tpl = self
                .scopes
                .iter()
                .rev()
                .find_map(|frame| {
                    frame
                        .imports
                        .iter()
                        .rev()
                        .find(|(alias, _)| *alias == ns)
                        .map(|(_, path)| *path)
                })
                .ok_or_else(|| {
                    TemplateError::undefined(format!("unknown template namespace `{ns}`"))
                })?;
            let tpl = self.set.templates.get(target_tpl).ok_or_else(|| {
                TemplateError::missing(format!("imported template `{target_tpl}` not found"))
            })?;
            let def = tpl.macros.get(macro_name).ok_or_else(|| {
                TemplateError::undefined(format!("macro `{ns}.{macro_name}` not found"))
            })?;
            (target_tpl, def)
        } else if let Some(def) = self
            .set
            .templates
            .get(caller_tpl)
            .and_then(|t| t.macros.get(macro_name))
        {
            (caller_tpl, def)
        } else {
            let (target_tpl, orig_name) = self
                .scopes
                .iter()
                .rev()
                .find_map(|frame| {
                    frame
                        .imported_macros
                        .iter()
                        .rev()
                        .find(|(alias, _)| *alias == macro_name)
                        .map(|(_, target)| *target)
                })
                .ok_or_else(|| {
                    TemplateError::undefined(format!("unknown macro `{macro_name}`"))
                })?;
            let tpl = self.set.templates.get(target_tpl).ok_or_else(|| {
                TemplateError::missing(format!("imported template `{target_tpl}` not found"))
            })?;
            let def = tpl.macros.get(orig_name).ok_or_else(|| {
                TemplateError::undefined(format!("macro `{orig_name}` not found"))
            })?;
            (target_tpl, def)
        };

        // Evaluate arguments in the caller's scope before pushing the macro frame.
        let mut positional = Vec::new();
        let mut named: Vec<(&'a str, ValRef<'a>)> = Vec::new();
        for arg in args {
            match arg {
                CallArg::Positional(e) => positional.push(self.eval_expr(e)?),
                CallArg::Named(k, e) => named.push((k.as_str(), self.eval_expr(e)?)),
            }
        }

        let mut frame = ScopeFrame::new();
        for (idx, param) in def.params.iter().enumerate() {
            let val = if let Some((_, v)) = named.iter().rev().find(|(k, _)| *k == param.name) {
                *v
            } else if let Some(v) = positional.get(idx) {
                *v
            } else if let Some(lit) = &param.default {
                literal_to_valref(lit)
            } else {
                ValRef::Undefined
            };
            frame.bindings.push((param.name.as_str(), val));
        }

        let caller_scope_depth = self.scopes.len();
        if let Some(body) = call_body {
            self.callers.push(CallerFrame {
                template_name: caller_tpl,
                body,
                scope_depth: caller_scope_depth,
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
            Expr::Literal(lit) => Ok(literal_to_valref(lit)),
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
                    .map_or(ValRef::Undefined, ValRef::Ref))
            }
            Expr::Field(base, field) => {
                // Fast zero-allocation `loop.*` lookup.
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
                let base_val = self.eval_expr(base)?;
                Ok(match base_val {
                    ValRef::Ref(TemplateValue::Map(map)) => {
                        map.get(field).map_or(ValRef::Undefined, ValRef::Ref)
                    }
                    _ => ValRef::Undefined,
                })
            }
            Expr::Index(base, index) => {
                let base_val = self.eval_expr(base)?;
                let idx_val = self.eval_expr(index)?;
                Ok(match (base_val, idx_val) {
                    (ValRef::Ref(TemplateValue::List(list)), idx) => {
                        if let Some(i) = idx.as_i64() {
                            let resolved = if i < 0 {
                                list.len().checked_sub(i.unsigned_abs() as usize)
                            } else {
                                usize::try_from(i).ok()
                            };
                            resolved
                                .and_then(|u| list.get(u))
                                .map_or(ValRef::Undefined, ValRef::Ref)
                        } else {
                            ValRef::Undefined
                        }
                    }
                    (ValRef::Ref(TemplateValue::Map(map)), key) => key
                        .as_str()
                        .and_then(|k| map.get(k))
                        .map_or(ValRef::Undefined, ValRef::Ref),
                    _ => ValRef::Undefined,
                })
            }
            Expr::Not(inner) => Ok(ValRef::Bool(!self.eval_expr(inner)?.is_true())),
            Expr::Neg(inner) => {
                let v = self.eval_expr(inner)?;
                match v.normalize() {
                    Norm::Int(n) => Ok(ValRef::Int(n.saturating_neg())),
                    Norm::Float(f) => Ok(ValRef::Float(-f)),
                    _ => Err(TemplateError::invalid("unary `-` requires a number")),
                }
            }
            Expr::IsDefined { expr, negated } => {
                let defined = self.eval_expr(expr)?.is_defined();
                Ok(ValRef::Bool(if *negated { !defined } else { defined }))
            }
            Expr::Len(inner) => {
                let v = self.eval_expr(inner)?;
                let len = match v {
                    ValRef::Ref(tv) => tv.len(),
                    ValRef::Str(s) => Some(s.chars().count()),
                    ValRef::Undefined => {
                        return Err(TemplateError::undefined(
                            "`length` called on undefined value",
                        ));
                    }
                    _ => None,
                };
                match len {
                    Some(n) => Ok(ValRef::Int(n as i64)),
                    None => Err(TemplateError::invalid(
                        "`length` requires a list, map, or string",
                    )),
                }
            }
            Expr::Default { expr, fallback } => {
                let v = self.eval_expr(expr)?;
                if v.is_null_or_undef() {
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
                BinOp::Eq => {
                    let l = self.eval_expr(left)?;
                    let r = self.eval_expr(right)?;
                    Ok(ValRef::Bool(l.equals(r)))
                }
                BinOp::Ne => {
                    let l = self.eval_expr(left)?;
                    let r = self.eval_expr(right)?;
                    Ok(ValRef::Bool(!l.equals(r)))
                }
                BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                    let l = self.eval_expr(left)?;
                    let r = self.eval_expr(right)?;
                    let Some(ord) = l.partial_cmp(r) else {
                        return Ok(ValRef::Bool(false));
                    };
                    let matched = match op {
                        BinOp::Lt => ord.is_lt(),
                        BinOp::Le => ord.is_le(),
                        BinOp::Gt => ord.is_gt(),
                        BinOp::Ge => ord.is_ge(),
                        _ => unreachable!(),
                    };
                    Ok(ValRef::Bool(matched))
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
        match val.normalize() {
            Norm::Null | Norm::Undefined => Ok(()),
            Norm::Bool(b) => self.out.push_str(if b { "true" } else { "false" }),
            Norm::Int(n) => self.out.push_i64(n),
            Norm::Float(f) => {
                if f.is_finite() {
                    self.out.push_f64(f)
                } else {
                    Ok(())
                }
            }
            Norm::Str(s) => {
                if escape {
                    self.out.push_html_escaped(s)
                } else {
                    self.out.push_str(s)
                }
            }
            Norm::Ref(tv) => {
                // Stream container debug/JSON form under step + byte limits.
                self.write_json_template_value(tv, escape)
            }
        }
    }

    fn write_json_val(&mut self, val: ValRef<'_>) -> Result<(), TemplateError> {
        let escape = self.autoescape_html;
        match val {
            ValRef::Ref(tv) => self.write_json_template_value(tv, escape),
            ValRef::Null | ValRef::Undefined => self.out.push_str("null"),
            ValRef::Bool(b) => self.out.push_str(if b { "true" } else { "false" }),
            ValRef::Int(n) => self.out.push_i64(n),
            ValRef::Float(f) => {
                if f.is_finite() {
                    self.out.push_f64(f)
                } else {
                    self.out.push_str("null")
                }
            }
            ValRef::Str(s) => self.write_json_string(s, escape),
        }
    }

    fn write_json_object(&mut self, pairs: &'a [(String, Expr)]) -> Result<(), TemplateError> {
        let escape = self.autoescape_html;
        self.out.push_char('{')?;
        for (i, (key, expr)) in pairs.iter().enumerate() {
            if i > 0 {
                self.out.push_char(',')?;
            }
            self.write_json_string(key, escape)?;
            self.out.push_char(':')?;
            let val = self.eval_expr(expr)?;
            self.write_json_val(val)?;
        }
        self.out.push_char('}')
    }

    fn write_json_template_value(
        &mut self,
        tv: &TemplateValue,
        html_escape: bool,
    ) -> Result<(), TemplateError> {
        self.step()?;
        match tv {
            TemplateValue::Null => self.out.push_str("null"),
            TemplateValue::Bool(b) => self.out.push_str(if *b { "true" } else { "false" }),
            TemplateValue::Int(n) => self.out.push_i64(*n),
            TemplateValue::Float(f) => {
                if f.is_finite() {
                    self.out.push_f64(*f)
                } else {
                    self.out.push_str("null")
                }
            }
            TemplateValue::Str(s) => self.write_json_string(s, html_escape),
            TemplateValue::List(list) => {
                self.out.push_char('[')?;
                for (i, item) in list.iter().enumerate() {
                    if i > 0 {
                        self.out.push_char(',')?;
                    }
                    self.write_json_template_value(item, html_escape)?;
                }
                self.out.push_char(']')
            }
            TemplateValue::Map(map) => {
                self.out.push_char('{')?;
                for (i, (k, v)) in map.iter().enumerate() {
                    if i > 0 {
                        self.out.push_char(',')?;
                    }
                    self.write_json_string(k, html_escape)?;
                    self.out.push_char(':')?;
                    self.write_json_template_value(v, html_escape)?;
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
                    self.out.push_str(&format!("\\u{:04x}", c as u32))?;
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

fn literal_to_valref<'a>(lit: &'a super::parser::Literal) -> ValRef<'a> {
    match lit {
        super::parser::Literal::Null => ValRef::Null,
        super::parser::Literal::Bool(b) => ValRef::Bool(*b),
        super::parser::Literal::Int(n) => ValRef::Int(*n),
        super::parser::Literal::Float(f) => ValRef::Float(*f),
        super::parser::Literal::Str(s) => ValRef::Str(s.as_str()),
    }
}

fn eval_numeric(op: BinOp, l: ValRef<'_>, r: ValRef<'_>) -> Result<ValRef<'static>, TemplateError> {
    match (l.normalize(), r.normalize()) {
        (Norm::Int(a), Norm::Int(b)) => match op {
            BinOp::Add => Ok(ValRef::Int(a.saturating_add(b))),
            BinOp::Sub => Ok(ValRef::Int(a.saturating_sub(b))),
            BinOp::Mul => Ok(ValRef::Int(a.saturating_mul(b))),
            BinOp::Div => {
                if b == 0 {
                    Err(TemplateError::invalid("division by zero"))
                } else {
                    Ok(ValRef::Float(a as f64 / b as f64))
                }
            }
            BinOp::Rem => {
                if b == 0 {
                    Err(TemplateError::invalid("remainder by zero"))
                } else {
                    Ok(ValRef::Int(a.checked_rem(b).unwrap_or(0)))
                }
            }
            _ => unreachable!(),
        },
        (a, b) => {
            let (Some(fa), Some(fb)) = (
                match a {
                    Norm::Int(n) => Some(n as f64),
                    Norm::Float(f) => Some(f),
                    _ => None,
                },
                match b {
                    Norm::Int(n) => Some(n as f64),
                    Norm::Float(f) => Some(f),
                    _ => None,
                },
            ) else {
                return Err(TemplateError::invalid(
                    "arithmetic operators (`+`, `-`, `*`, `/`, `%`) accept numbers only (ADR 0053)",
                ));
            };
            let res = match op {
                BinOp::Add => fa + fb,
                BinOp::Sub => fa - fb,
                BinOp::Mul => fa * fb,
                BinOp::Div => {
                    if fb == 0.0 {
                        return Err(TemplateError::invalid("division by zero"));
                    }
                    fa / fb
                }
                BinOp::Rem => {
                    if fb == 0.0 {
                        return Err(TemplateError::invalid("remainder by zero"));
                    }
                    fa % fb
                }
                _ => unreachable!(),
            };
            if !res.is_finite() {
                return Err(TemplateError::invalid("non-finite arithmetic result"));
            }
            Ok(ValRef::Float(res))
        }
    }
}
