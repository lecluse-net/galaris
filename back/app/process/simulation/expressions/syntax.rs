//! Parse the complete condition before evaluating any branch. Only data
//! lookups, scalar operators and container literals have syntax here.
use super::Error;
use serde_json::Value;

// Indices keep parsing, binding, evaluation and destruction independent of
// the native thread stack. Every operand precedes its consumer in the arena.
pub(super) type Id = usize;
pub(super) struct Program {
    pub nodes: Vec<Expr>,
    pub root: Id,
}

pub(super) enum Expr {
    Constant(Value),
    Name(String),
    Input(String),
    Access(Id, Id, bool),
    Array(Vec<Id>),
    Object(Vec<(Id, Id)>),
    Unary(&'static str, Id),
    Binary(Id, &'static str, Id),
    Compare(Id, Vec<(&'static str, Id)>),
}

const INVALID: &str = "Invalid expression";
const UNSUPPORTED: &str = "Unsupported expression syntax";

pub(super) fn parse(text: &str) -> Result<Program, Error> {
    let mut parser = Parser {
        text: text.trim_end(),
        nodes: Vec::new(),
    };
    let root = parser.expression()?;
    if !parser.text.is_empty() {
        return Err(UNSUPPORTED);
    }
    Ok(Program {
        nodes: parser.nodes,
        root,
    })
}

struct Parser<'a> {
    text: &'a str,
    nodes: Vec<Expr>,
}

impl<'a> Parser<'a> {
    fn emit(&mut self, expr: Expr) -> Id {
        let id = self.nodes.len();
        self.nodes.push(expr);
        id
    }

    fn take(&mut self, n: usize) -> &'a str {
        let (part, rest) = self.text.split_at(n);
        self.text = rest.trim_start_matches([' ', '\t', '\n', '\r']);
        part
    }

    fn starts(&self, token: &str) -> bool {
        self.text.strip_prefix(token).is_some_and(|rest| {
            !token.starts_with(char::is_alphabetic)
                || !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')
        })
    }

    fn eat(&mut self, token: &str) -> bool {
        if !self.starts(token) {
            return false;
        }
        self.take(token.len());
        true
    }

    fn expect(&mut self, token: &str) -> Result<(), Error> {
        if self.eat(token) {
            Ok(())
        } else {
            Err(INVALID)
        }
    }

    fn name(&mut self) -> Result<&'a str, Error> {
        if !self.text.starts_with(char::is_alphabetic) {
            return Err(UNSUPPORTED);
        }
        let n = self
            .text
            .find(|c: char| !c.is_alphanumeric() && c != '_')
            .unwrap_or(self.text.len());
        let name = self.take(n);
        if matches!(
            name,
            "and"
                | "or"
                | "not"
                | "in"
                | "is"
                | "lambda"
                | "if"
                | "else"
                | "for"
                | "while"
                | "import"
                | "class"
                | "def"
                | "del"
                | "as"
                | "assert"
                | "async"
                | "await"
                | "break"
                | "continue"
                | "except"
                | "finally"
                | "from"
                | "global"
                | "nonlocal"
                | "pass"
                | "raise"
                | "return"
                | "try"
                | "with"
                | "yield"
        ) {
            return Err(UNSUPPORTED);
        }
        Ok(name)
    }

    fn operator(&mut self, min: u8) -> Result<Option<(&'static str, u8)>, Error> {
        for (op, rank) in [
            ("or", 1),
            ("and", 2),
            ("==", 4),
            ("!=", 4),
            ("<=", 4),
            (">=", 4),
            ("<", 4),
            (">", 4),
            ("in", 4),
            ("not", 4),
            ("+", 5),
            ("-", 5),
            ("*", 6),
            ("/", 6),
            ("%", 6),
        ] {
            if rank >= min && self.eat(op) {
                if op == "not" {
                    self.expect("in")?;
                    return Ok(Some(("not in", rank)));
                }
                return Ok(Some((op, rank)));
            }
        }
        Ok(None)
    }

    fn expression(&mut self) -> Result<Id, Error> {
        enum Parse {
            Begin(u8),
            Tail(u8),
            Unary(&'static str),
            Index(Id),
            Postfix,
            Binary(Id, &'static str),
            Compare(Id, Vec<(&'static str, Id)>, &'static str),
            List(&'static str, Vec<Id>),
            Key(Vec<(Id, Id)>),
            Value(Vec<(Id, Id)>, Id),
        }
        let mut pending = vec![Parse::Begin(0)];
        let mut result = None;
        while let Some(task) = pending.pop() {
            if let Parse::Begin(min) = task {
                pending.push(Parse::Tail(min));
                if min <= 3 && self.eat("not") {
                    pending.push(Parse::Unary("not"));
                    pending.push(Parse::Begin(3));
                    continue;
                }
                if self.eat("-") {
                    pending.push(Parse::Unary("-"));
                    pending.push(Parse::Begin(7));
                    continue;
                }
                pending.push(Parse::Postfix);
                let expr = if self.eat("{") {
                    if !self.eat("}") {
                        pending.push(Parse::Key(vec![]));
                        pending.push(Parse::Begin(0));
                        continue;
                    }
                    Expr::Object(vec![])
                } else if self.starts("(") || self.starts("[") {
                    let end = if self.eat("(") {
                        ")"
                    } else {
                        self.expect("[")?;
                        "]"
                    };
                    if !self.eat(end) {
                        pending.push(Parse::List(end, vec![]));
                        pending.push(Parse::Begin(0));
                        continue;
                    }
                    Expr::Array(vec![])
                } else if self.text.starts_with(['\'', '"']) {
                    Expr::Constant(Value::String(self.string()?))
                } else if self
                    .text
                    .starts_with(|c: char| c.is_ascii_digit() || c == '.')
                {
                    Expr::Constant(self.number()?)
                } else {
                    match self.name()? {
                        "True" => Expr::Constant(Value::Bool(true)),
                        "False" => Expr::Constant(Value::Bool(false)),
                        "None" => Expr::Constant(Value::Null),
                        name => Expr::Name(name.into()),
                    }
                };
                result = Some(self.emit(expr));
                continue;
            }

            let value = result.take().ok_or(INVALID)?;
            let expr = match task {
                Parse::Begin(_) => unreachable!(),
                Parse::Tail(min) => {
                    if let Some((op, rank)) = self.operator(min)? {
                        pending.push(Parse::Tail(min));
                        pending.push(if rank == 4 {
                            Parse::Compare(value, vec![], op)
                        } else {
                            Parse::Binary(value, op)
                        });
                        pending.push(Parse::Begin(rank + 1));
                    } else {
                        result = Some(value);
                    }
                    continue;
                }
                Parse::Unary(op) => Expr::Unary(op, value),
                Parse::Binary(left, op) => Expr::Binary(left, op, value),
                Parse::Compare(left, mut tests, op) => {
                    tests.push((op, value));
                    if let Some((next, 4)) = self.operator(4)? {
                        pending.push(Parse::Compare(left, tests, next));
                        pending.push(Parse::Begin(5));
                        continue;
                    }
                    Expr::Compare(left, tests)
                }
                Parse::Postfix => {
                    if self.eat(".") {
                        let name = self.name()?;
                        if matches!(name, "None" | "True" | "False") {
                            return Err(INVALID);
                        }
                        let key = self.emit(Expr::Constant(Value::String(name.into())));
                        pending.push(Parse::Postfix);
                        Expr::Access(value, key, true)
                    } else if self.eat("[") {
                        pending.push(Parse::Postfix);
                        pending.push(Parse::Index(value));
                        pending.push(Parse::Begin(0));
                        continue;
                    } else {
                        result = Some(value);
                        continue;
                    }
                }
                Parse::Index(root) => {
                    self.expect("]")?;
                    Expr::Access(root, value, false)
                }
                Parse::List(end, mut items) => {
                    if end == ")" && items.is_empty() && self.eat(")") {
                        result = Some(value);
                        continue;
                    }
                    items.push(value);
                    if !self.eat(end) {
                        self.expect(",")?;
                        if !self.eat(end) {
                            pending.push(Parse::List(end, items));
                            pending.push(Parse::Begin(0));
                            continue;
                        }
                    }
                    Expr::Array(items)
                }
                Parse::Key(items) => {
                    self.expect(":")?;
                    pending.push(Parse::Value(items, value));
                    pending.push(Parse::Begin(0));
                    continue;
                }
                Parse::Value(mut items, key) => {
                    items.push((key, value));
                    if !self.eat("}") {
                        self.expect(",")?;
                        if !self.eat("}") {
                            pending.push(Parse::Key(items));
                            pending.push(Parse::Begin(0));
                            continue;
                        }
                    }
                    Expr::Object(items)
                }
            };
            result = Some(self.emit(expr));
        }
        result.ok_or(INVALID)
    }

    fn string(&mut self) -> Result<String, Error> {
        let mut chars = self.text.chars();
        let quote = chars.next().ok_or(INVALID)?;
        let mut value = String::new();
        while let Some(ch) = chars.next() {
            if ch == quote {
                self.take(self.text.len() - chars.as_str().len());
                return Ok(value);
            }
            match ch {
                '\n' | '\r' => return Err(INVALID),
                '\\' => value.push(match chars.next().ok_or(INVALID)? {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    'b' => '\x08',
                    'f' => '\x0c',
                    'a' => '\x07',
                    'v' => '\x0b',
                    ch @ ('\'' | '"' | '\\') => ch,
                    code @ ('x' | 'u' | 'U') => {
                        let mut n = 0;
                        for _ in 0..match code {
                            'x' => 2,
                            'u' => 4,
                            _ => 8,
                        } {
                            n = n * 16
                                + chars.next().and_then(|d| d.to_digit(16)).ok_or(INVALID)?;
                        }
                        char::from_u32(n).ok_or(INVALID)?
                    }
                    _ => return Err(UNSUPPORTED),
                }),
                ch => value.push(ch),
            }
        }
        Err(INVALID)
    }

    fn number(&mut self) -> Result<Value, Error> {
        let bytes = self.text.as_bytes();
        let mut n = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        let integer = n;
        if bytes.get(n) == Some(&b'.') {
            n += 1;
            n += bytes[n..].iter().take_while(|b| b.is_ascii_digit()).count();
        }
        if matches!(bytes.get(n), Some(b'e' | b'E')) {
            n += 1;
            if matches!(bytes.get(n), Some(b'+' | b'-')) {
                n += 1;
            }
            n += bytes[n..].iter().take_while(|b| b.is_ascii_digit()).count();
        }
        let raw = self.take(n);
        if integer == n {
            serde_json::from_str(raw).map_err(|_| INVALID)
        } else {
            let number = raw.parse::<f64>().map_err(|_| INVALID)?;
            serde_json::Number::from_f64(number)
                .map(Value::Number)
                .ok_or(INVALID)
        }
    }
}
