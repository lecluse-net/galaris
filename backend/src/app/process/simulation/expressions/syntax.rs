//! Parse the complete condition before evaluating any branch. Only data
//! lookups, scalar operators and container literals have syntax here.
use super::Error;
use serde_json::Value;

pub(super) enum Expr {
    Constant(Value),
    Name(String),
    Access(Box<Self>, Box<Self>, bool),
    Array(Vec<Self>),
    Object(Vec<(Self, Self)>),
    Unary(String, Box<Self>),
    Binary(Box<Self>, String, Box<Self>),
    Compare(Box<Self>, Vec<(String, Self)>),
    Logic(String, Vec<Self>),
}

const INVALID: &str = "Invalid expression";
const COMPLEX: &str = "Expression exceeds the parser complexity limit";
const UNSUPPORTED: &str = "Unsupported expression syntax";

pub(super) fn parse(text: &str) -> Result<Expr, Error> {
    if text.chars().count() > 10_000 {
        return Err("Expression exceeds the parser size limit");
    }
    let mut parser = Parser {
        text: text.trim_end(),
        nodes: 1,
    };
    let expr = parser.expression(0, 0)?;
    if !parser.text.is_empty() {
        return Err(UNSUPPORTED);
    }
    Ok(expr)
}

struct Parser<'a> {
    text: &'a str,
    nodes: usize,
}

impl<'a> Parser<'a> {
    fn count(&mut self, n: usize) -> Result<(), Error> {
        self.nodes += n;
        if self.nodes > 512 {
            return Err(COMPLEX);
        }
        Ok(())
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

    fn expression(&mut self, min: u8, depth: usize) -> Result<Expr, Error> {
        if depth >= 48 {
            return Err(COMPLEX);
        }
        let mut left = if min <= 3 && self.eat("not") {
            self.count(2)?;
            Expr::Unary("not".into(), Box::new(self.expression(3, depth + 1)?))
        } else if self.eat("-") {
            self.count(2)?;
            Expr::Unary("-".into(), Box::new(self.expression(7, depth + 1)?))
        } else {
            self.primary(depth + 1)?
        };
        // Comparisons chain, while and/or preserve their last evaluated operand.
        for precedence in (min.max(1)..=6).rev() {
            if precedence <= 2 {
                let op = if precedence == 2 { "and" } else { "or" };
                if self.eat(op) {
                    self.count(2)?;
                    let mut terms = vec![left];
                    loop {
                        terms.push(self.expression(precedence + 1, depth + 1)?);
                        if !self.eat(op) {
                            break;
                        }
                    }
                    left = Expr::Logic(op.into(), terms);
                }
            } else if precedence == 4 {
                let mut tests = Vec::new();
                while let Some(op) = ["==", "!=", "<=", ">=", "<", ">", "in", "not"]
                    .into_iter()
                    .find(|op| self.eat(op))
                {
                    self.count(if tests.is_empty() { 2 } else { 1 })?;
                    let op = if op == "not" {
                        self.expect("in")?;
                        "not in"
                    } else {
                        op
                    };
                    tests.push((op.to_string(), self.expression(5, depth + 1)?));
                }
                if !tests.is_empty() {
                    left = Expr::Compare(Box::new(left), tests);
                }
            } else if precedence >= 5 {
                let operators: &[&str] = if precedence == 5 {
                    &["+", "-"]
                } else {
                    &["*", "/", "%"]
                };
                while let Some(op) = operators.iter().find(|op| self.eat(op)) {
                    self.count(2)?;
                    left = Expr::Binary(
                        Box::new(left),
                        op.to_string(),
                        Box::new(self.expression(precedence + 1, depth + 1)?),
                    );
                }
            }
        }
        Ok(left)
    }

    fn primary(&mut self, depth: usize) -> Result<Expr, Error> {
        let mut left = if self.eat("{") {
            self.count(1)?;
            let mut items = Vec::new();
            while !self.eat("}") {
                let key = self.expression(0, depth)?;
                self.expect(":")?;
                items.push((key, self.expression(0, depth)?));
                if !self.eat(",") {
                    self.expect("}")?;
                    break;
                }
            }
            Expr::Object(items)
        } else if self.starts("(") || self.starts("[") {
            let end = if self.eat("(") {
                ")"
            } else {
                self.expect("[")?;
                "]"
            };
            let mut items = Vec::new();
            let mut tuple = false;
            while !self.eat(end) {
                items.push(self.expression(0, depth)?);
                if !self.eat(",") {
                    self.expect(end)?;
                    break;
                }
                tuple = true;
            }
            if end == ")" && !tuple && items.len() == 1 {
                items.remove(0)
            } else {
                self.count(2)?;
                Expr::Array(items)
            }
        } else if self.text.starts_with(['\'', '"']) {
            self.count(1)?;
            Expr::Constant(Value::String(self.string()?))
        } else if self
            .text
            .starts_with(|c: char| c.is_ascii_digit() || c == '.')
        {
            self.count(1)?;
            Expr::Constant(self.number()?)
        } else {
            let name = self.name()?;
            self.count(1)?;
            match name {
                "True" => Expr::Constant(Value::Bool(true)),
                "False" => Expr::Constant(Value::Bool(false)),
                "None" => Expr::Constant(Value::Null),
                _ => {
                    self.count(1)?;
                    Expr::Name(name.into())
                }
            }
        };
        while self.starts(".") || self.starts("[") {
            self.count(2)?;
            let attr = self.eat(".");
            let key = if attr {
                let name = self.name()?;
                if matches!(name, "None" | "True" | "False") {
                    return Err(INVALID);
                }
                Expr::Constant(Value::String(name.into()))
            } else {
                self.expect("[")?;
                let key = self.expression(0, depth)?;
                self.expect("]")?;
                key
            };
            left = Expr::Access(Box::new(left), Box::new(key), attr);
        }
        Ok(left)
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
            if n > 4300 {
                return Err(INVALID);
            }
            serde_json::from_str(raw).map_err(|_| INVALID)
        } else {
            let number = raw.parse::<f64>().map_err(|_| INVALID)?;
            serde_json::Number::from_f64(number)
                .map(Value::Number)
                .ok_or(INVALID)
        }
    }
}
