//! Small, bounded, streaming template engine with first-class Fluent support
//! (ADR 0053).
//!
//! Designed for untrusted UI templates (ADR 0044):
//! - Read-only [`TemplateValue`] trees supplied by Rust: templates cannot
//!   construct collections, repeat strings/lists with `*`, concatenate strings
//!   with `~`, or mutate variables in loops, eliminating DAG-amplification
//!   attacks (`bug_0253`, `bug_0258`, `bug_0265`) by construction.
//! - Compile-time caps on source size, nesting depth, and AST node count keep
//!   parsing safe on 2 MB worker threads.
//! - Render-time evaluation streams directly into a byte-capped buffer under
//!   explicit step, depth, and output-byte budgets ([`RenderLimits`]).
//! - First-class Fluent (`{{ t("key", a=x) }}` and `{% t "key" a=x %}fallback{% endt %}`)
//!   passes typed [`TemplateValue`] arguments directly into Fluent without a
//!   JSON round-trip.

pub mod eval;
pub mod lexer;
pub mod parser;
pub mod value;

use std::collections::HashMap;
use std::fmt;

pub use eval::{FluentArg, FluentLookup, RenderLimits, render_set};
pub use parser::{CompiledTemplate, ParseLimits};
pub use value::{TemplateValue, to_template_value};

/// Compile-time and render-time template error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateError {
    pub kind: TemplateErrorKind,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemplateErrorKind {
    Syntax,
    LimitExceeded,
    Undefined,
    InvalidOperation,
    MissingTemplate,
}

impl TemplateError {
    pub fn syntax(msg: impl Into<String>) -> Self {
        Self {
            kind: TemplateErrorKind::Syntax,
            message: msg.into(),
        }
    }

    pub fn limit(msg: impl Into<String>) -> Self {
        Self {
            kind: TemplateErrorKind::LimitExceeded,
            message: msg.into(),
        }
    }

    pub fn undefined(msg: impl Into<String>) -> Self {
        Self {
            kind: TemplateErrorKind::Undefined,
            message: msg.into(),
        }
    }

    pub fn invalid(msg: impl Into<String>) -> Self {
        Self {
            kind: TemplateErrorKind::InvalidOperation,
            message: msg.into(),
        }
    }

    pub fn missing(msg: impl Into<String>) -> Self {
        Self {
            kind: TemplateErrorKind::MissingTemplate,
            message: msg.into(),
        }
    }
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TemplateError {}

/// A compiled set of templates (an entry template plus its resolved
/// `include`, `extends`, and `import` dependencies).
#[derive(Clone, Debug, Default)]
pub struct TemplateSet {
    pub(crate) templates: HashMap<String, CompiledTemplate>,
}

impl TemplateSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses and adds `source` under `name`, enforcing compile-time bounds.
    pub fn add(&mut self, name: impl Into<String>, source: &str) -> Result<(), TemplateError> {
        let name = name.into();
        let compiled = parser::parse(&name, source, ParseLimits::default())?;
        self.templates.insert(name, compiled);
        Ok(())
    }

    /// Whether any template in this set contains a first-class Fluent call
    /// (`{{ t(...) }}` or `{% t ... %}`).
    pub fn uses_fluent(&self) -> bool {
        fn has_fluent(nodes: &[parser::Node]) -> bool {
            for node in nodes {
                match node {
                    parser::Node::Fluent { .. } => return true,
                    parser::Node::If {
                        branches,
                        else_body,
                    } => {
                        if branches.iter().any(|(_, body)| has_fluent(body))
                            || has_fluent(else_body)
                        {
                            return true;
                        }
                    }
                    parser::Node::For {
                        body, else_body, ..
                    } => {
                        if has_fluent(body) || has_fluent(else_body) {
                            return true;
                        }
                    }
                    parser::Node::Block { body, .. } | parser::Node::Call { body, .. } => {
                        if has_fluent(body) {
                            return true;
                        }
                    }
                    _ => {}
                }
            }
            false
        }
        self.templates.values().any(|tpl| {
            has_fluent(&tpl.body) || tpl.macros.values().any(|m| has_fluent(&m.body))
        })
    }

    /// Renders entry template `name` with `context`, optional Fluent resolver,
    /// and `limits`.
    pub fn render(
        &self,
        name: &str,
        context: &std::collections::BTreeMap<String, TemplateValue>,
        fluent: Option<&dyn FluentLookup>,
        limits: RenderLimits,
        autoescape_html: bool,
    ) -> Result<String, TemplateError> {
        eval::render_set(self, name, context, fluent, limits, autoescape_html)
    }
}

#[cfg(test)]
#[path = "../../testing/unit/tpl/mod.rs"]
mod tests;
