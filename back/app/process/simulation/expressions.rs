//! Side-effect-free IF conditions over the simulation's filtered workspace.
use serde_json::{Value, json};
use std::{borrow::Cow, cell::Cell};
use syntax::Expr;

mod ops;
mod selected;
pub(in crate::app::process) use selected::Condition;
mod syntax;
#[cfg(test)]
mod tests;

type Error = &'static str;
const FAILED: Error = "Expression cannot be evaluated for these inputs";
const UNSUPPORTED: Error = "Unsupported expression syntax";

pub(super) fn valid(condition: &str) -> bool {
    syntax::parse(condition).is_ok()
}

pub(super) fn evaluate(
    condition: &str,
    data: &Value,
    initial: &Value,
    results: &Value,
    decision: &Value,
) -> Result<(bool, Value), String> {
    let expression = syntax::parse(condition)?;
    let workspace = Workspace {
        data,
        initial,
        results,
        decision,
        index: None,
        remaining: Cell::new(WORKSPACE_BYTES),
    };
    let mut values = json!({});
    expression.evidence(&workspace, &mut values, 0)?;
    let matched = ops::truth(expression.visit(&workspace)?.as_ref());
    Ok((matched, values))
}

const WORKSPACE_BYTES: usize = 8 * 1024 * 1024;
struct Workspace<'a> {
    data: &'a Value,
    initial: &'a Value,
    results: &'a Value,
    decision: &'a Value,
    index: Option<&'a Value>,
    remaining: Cell<usize>,
}
pub(super) fn charge(remaining: &Cell<usize>, value: &Value) -> Result<(), Error> {
    // Python container literals retain references. Bound the total size of
    // Rust copies so a list of repeated workspace names cannot multiply a
    // single large activity result into hundreds of allocations.
    let cost = std::mem::size_of::<Value>()
        + match value {
            Value::String(s) => s.len(),
            Value::Number(n) => n.as_str().len(),
            Value::Object(obj) => {
                for child in obj.values() {
                    charge(remaining, child)?
                }
                obj.keys().map(String::len).sum()
            }
            Value::Array(items) => {
                for child in items {
                    charge(remaining, child)?
                }
                0
            }
            _ => 0,
        };
    remaining.set(remaining.get().checked_sub(cost).ok_or(FAILED)?);
    Ok(())
}

impl Workspace<'_> {
    fn charge(&self, value: &Value) -> Result<(), Error> {
        charge(&self.remaining, value)
    }

    fn materialize(&self, value: Cow<'_, Value>) -> Result<Value, Error> {
        if let Cow::Borrowed(v) = &value {
            self.charge(v)?
        }
        Ok(value.into_owned())
    }

    fn lookup(&self, name: &str) -> &Value {
        match name {
            "data" => self.data,
            "input" => self.initial,
            "results" => self.results,
            "decision" => self.decision,
            "index" => self.index.unwrap_or(&Value::Null),
            "true" => &Value::Bool(true),
            "false" => &Value::Bool(false),
            _ => &Value::Null,
        }
    }
}

fn quoted(key: &str) -> String {
    let quote = if key.contains('\'') && !key.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut result = quote.to_string();
    for c in key.chars() {
        match c {
            '\n' => result.push_str("\\n"),
            '\t' => result.push_str("\\t"),
            '\r' => result.push_str("\\r"),
            _ if c == quote || c == '\\' => {
                result.push('\\');
                result.push(c);
            }
            _ if c.is_control() => result.push_str(&format!("\\x{:02x}", c as u32)),
            _ => result.push(c),
        }
    }
    result.push(quote);
    result
}

impl Expr {
    // Explain references from every syntactic branch, including short-circuited
    // tests. Never include a whole workspace or a dynamic key in this evidence.
    fn evidence(&self, ctx: &Workspace<'_>, out: &mut Value, depth: usize) -> Result<(), Error> {
        if depth > 64 {
            return Err("Expression exceeds the parser complexity limit");
        }
        let mut collect = |item: &Self| item.evidence(ctx, out, depth + 1);
        match self {
            Self::Name(name) if name == "decision" => out["decision"] = ctx.decision.clone(),
            Self::Access(root, key, attr) => {
                collect(root)?;
                collect(key)?;
                if let (Self::Name(name), Self::Constant(Value::String(key))) = (&**root, &**key)
                    && matches!(name.as_str(), "data" | "input" | "results")
                    && let Some(value) = ctx.lookup(name).get(key)
                {
                    let path = if *attr {
                        format!("{name}.{key}")
                    } else {
                        format!("{name}[{}]", quoted(key))
                    };
                    if out.get(&path).is_none() {
                        ctx.charge(value)?;
                        out[path] = value.clone();
                    }
                }
            }
            Self::Unary(_, expr) => collect(expr)?,
            Self::Logic(_, items) | Self::Array(items) => {
                for item in items {
                    collect(item)?
                }
            }
            Self::Compare(left, items) => {
                collect(left)?;
                for (_, item) in items {
                    collect(item)?
                }
            }
            Self::Object(items) => {
                for (key, item) in items {
                    collect(key)?;
                    collect(item)?
                }
            }
            Self::Binary(left, _, right) => {
                collect(left)?;
                collect(right)?
            }
            _ => {}
        }
        Ok(())
    }

    fn visit<'a>(&'a self, ctx: &'a Workspace<'_>) -> Result<Cow<'a, Value>, Error> {
        use Cow::{Borrowed, Owned};
        match self {
            Self::Name(name) => Ok(Borrowed(ctx.lookup(name))),
            Self::Constant(v) => Ok(Borrowed(v)),
            Self::Access(root, key, _) => {
                let value = root.visit(ctx)?;
                let key = key.visit(ctx)?;
                match value {
                    Borrowed(v) => ops::index(v, &key),
                    Owned(v) => Ok(Owned(ops::index(&v, &key)?.into_owned())),
                }
            }
            Self::Array(items) => {
                let mut values = Vec::new();
                for item in items {
                    values.push(ctx.materialize(item.visit(ctx)?)?);
                }
                Ok(Owned(Value::Array(values)))
            }
            Self::Object(items) => {
                let mut obj = json!({});
                for (key, item) in items {
                    let key = key.visit(ctx)?;
                    ctx.charge(&key)?;
                    obj[key.as_str().ok_or(UNSUPPORTED)?] = ctx.materialize(item.visit(ctx)?)?;
                }
                Ok(Owned(obj))
            }
            Self::Unary(op, item) => {
                let value = item.visit(ctx)?;
                match op.as_str() {
                    "not" => Ok(Owned(Value::Bool(!ops::truth(&value)))),
                    "-" if value.is_number() => Ok(Owned(ops::arithmetic(&json!(0), "-", &value)?)),
                    _ => Err(UNSUPPORTED),
                }
            }
            Self::Logic(op, items) => {
                let mut result = Borrowed(&Value::Null);
                for item in items {
                    result = item.visit(ctx)?;
                    if ops::truth(&result) == (op == "or") {
                        break;
                    }
                }
                Ok(result)
            }
            Self::Binary(a, op, b) => Ok(Owned(ops::arithmetic(
                a.visit(ctx)?.as_ref(),
                op,
                b.visit(ctx)?.as_ref(),
            )?)),
            Self::Compare(left, items) => {
                let mut prev = left.visit(ctx)?;
                for (op, item) in items {
                    let current = item.visit(ctx)?;
                    if !ops::compare(&prev, op, &current)? {
                        return Ok(Owned(Value::Bool(false)));
                    }
                    prev = current;
                }
                Ok(Owned(Value::Bool(true)))
            }
        }
    }
}
