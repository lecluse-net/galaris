//! Parse the historical deterministic expression syntax, never evaluate it.
//!
//! Ruff supplies the tokenizer and AST. The admission policy follows
//! `app/process/expressions.py`, including CPython's AST accounting and
//! lexical limits. The transferred definition retains its original source.

use ruff_python_ast::{CmpOp, Expr, Mod, Number, Operator, PythonVersion, UnaryOp};
use ruff_python_ast::token::TokenKind;
use ruff_python_parser::{Mode, ParseOptions, parse};
use unicode_normalization::UnicodeNormalization;

const MAX_CHARACTERS: usize = 10_000;
const MAX_NODES: usize = 512;
const MAX_DELIMITER_DEPTH: usize = 200;

fn unfinished_indentation(source: &str) -> bool {
    // At EOF CPython emits an indent for an unfinished whitespace-only line.
    // Ruff treats it as trivia. A form feed resets the indentation column.
    source.rsplit_once(['\r', '\n']).is_some_and(|(_, final_line)| {
        final_line.bytes().all(|byte| matches!(byte, b' ' | b'\t' | b'\x0c'))
            && !final_line.rsplit('\x0c').next().unwrap_or("").is_empty()
    })
}

fn public_name(name: &str) -> bool {
    name.nfkc().next() != Some('_')
}

fn valid_decimal_integer(literal: &str) -> bool {
    // CPython's default limit applies to decimal digits but not power-of-two
    // bases. Underscores do not count as digits.
    ["0x", "0X", "0o", "0O", "0b", "0B"].iter().any(|prefix| literal.starts_with(*prefix))
        || literal.bytes().filter(u8::is_ascii_digit).count() <= 4300
}

pub(super) fn admits(expression: &str) -> bool {
    if expression.chars().count() > MAX_CHARACTERS
        || expression.contains('\0')
        || expression.starts_with('\u{feff}')
        || unfinished_indentation(expression)
    {
        return false;
    }
    let Ok(parsed) = parse(expression, ParseOptions::from(Mode::Expression).with_target_version(PythonVersion::PY314))
        else { return false };
    if !parsed.has_no_syntax_errors() {
        return false;
    }
    // Parentheses are not AST nodes, but CPython's tokenizer has a separate
    // nesting limit. Count tokens so punctuation inside a literal is ignored.
    let mut depth = 0usize;
    for token in parsed.tokens().iter() {
        match token.kind() {
            TokenKind::Lpar | TokenKind::Lsqb | TokenKind::Lbrace => {
                depth += 1;
                if depth > MAX_DELIMITER_DEPTH { return false; }
            }
            TokenKind::Rpar | TokenKind::Rsqb | TokenKind::Rbrace => depth = depth.saturating_sub(1),
            _ => (),
        }
    }
    let Mod::Expression(root) = parsed.syntax() else { return false };
    let mut pending = vec![root.body.as_ref()];
    let mut nodes = 1; // ast.Expression
    while let Some(expr) = pending.pop() {
        nodes += 1;
        match expr {
            Expr::Name(name) if public_name(name.id.as_str()) => {
                nodes += 1; // ast.Load
            }
            Expr::Attribute(access) if public_name(access.attr.as_str()) => {
                nodes += 1; // ast.Load
                pending.push(&access.value);
            }
            Expr::Subscript(access) => {
                nodes += 1; // ast.Load
                pending.push(&access.value);
                pending.push(&access.slice);
            }
            Expr::List(list) => {
                nodes += 1; // ast.Load
                pending.extend(list.elts.iter());
            }
            Expr::Tuple(tuple) => {
                nodes += 1; // ast.Load
                pending.extend(tuple.elts.iter());
            }
            Expr::Dict(dict) => {
                for item in &dict.items {
                    let Some(key) = &item.key else { return false };
                    pending.push(key);
                    pending.push(&item.value);
                }
            }
            Expr::BoolOp(boolean) => {
                nodes += 1; // ast.And or ast.Or
                pending.extend(boolean.values.iter());
            }
            Expr::UnaryOp(unary) if matches!(unary.op, UnaryOp::Not | UnaryOp::USub) => {
                nodes += 1;
                pending.push(&unary.operand);
            }
            Expr::BinOp(binary) if matches!(binary.op, Operator::Add | Operator::Sub
                | Operator::Mult | Operator::Div | Operator::Mod) => {
                nodes += 1;
                pending.push(&binary.left);
                pending.push(&binary.right);
            }
            Expr::Compare(compare) if compare.ops.iter().all(|op| matches!(op, CmpOp::Eq
                | CmpOp::NotEq | CmpOp::Lt | CmpOp::LtE | CmpOp::Gt | CmpOp::GtE | CmpOp::In | CmpOp::NotIn)) => {
                nodes += compare.ops.len();
                pending.extend(compare.operands.iter());
            }
            Expr::NumberLiteral(number) => {
                if matches!(number.value, Number::Int(_))
                    && !valid_decimal_integer(&expression[usize::from(number.range.start())..usize::from(number.range.end())])
                {
                    return false;
                }
            }
            Expr::StringLiteral(_) | Expr::BytesLiteral(_) | Expr::BooleanLiteral(_)
            | Expr::NoneLiteral(_) | Expr::EllipsisLiteral(_) => (),
            _ => return false,
        }
        // Pending expressions each require at least one more AST node.
        if nodes + pending.len() > MAX_NODES {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expression_limits_match_the_historical_admission() {
        for expression in [
            r#"{"é": 1_000.0}["\u00e9"]"#,
            "入力[0] not in (.5, 0x10, -2)",
            "result[\n  0\n]\n",
        ] {
            assert!(admits(expression), "{expression}");
        }
        for expression in ["result\n  ", "result._internal", "f'{result}'", "(item := 1)"] {
            assert!(!admits(expression), "{expression:?}");
        }
        for depth in [199, 200, 201] {
            assert_eq!(admits(&format!("{}0{}", "(".repeat(depth), ")".repeat(depth))), depth <= 200);
        }
        // Expression, List, Load and one Constant per element.
        for count in [509, 510] {
            assert_eq!(admits(&format!("[{}]", "0,".repeat(count))), count == 509);
        }
    }

    #[test]
    fn structured_literals_preserve_legacy_paths_without_admitting_executable_expressions() {
        for expression in [
            "{'synthetic': input.values}['synthetic']",
            "({'values': (1, 2,),})['values'][0]",
            "[] == () or input.values in {'ready': 1}",
        ] {
            assert!(admits(expression), "{expression}");
        }
        for expression in [
            "{**input.values}",
            "{item: item for item in input.values}",
            "{1, 2}",
            "{'value': input.values}[1:2]",
            "{'value': input.values}['value']()",
            "({'value': 1}).__class__",
            "(1,,)",
            "{'value':}",
        ] {
            assert!(!admits(expression), "{expression}");
        }
    }
}
