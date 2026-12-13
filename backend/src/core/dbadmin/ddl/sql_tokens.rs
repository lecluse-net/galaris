pub(super) fn identifier(token: &str) -> Option<String> {
    if let Some(quoted) = token.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        return (!quoted.is_empty()).then(|| quoted.replace("\"\"", "\""));
    }
    let first = *token.as_bytes().first()?;
    (word_start(first) && token.bytes().all(word_part)).then(|| token.to_ascii_lowercase())
}

fn word_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte >= 128
}

fn word_part(byte: u8) -> bool {
    word_start(byte) || byte.is_ascii_digit() || byte == b'$'
}

// PostgreSQL removes comments outside expressions when deparsing trigger DDL.
// Keep literals, identifiers and nested expressions intact when comparing it.
pub(super) fn same_top_level(left: &str, right: &str) -> bool {
    match (top_level(left), top_level(right)) {
        (Some(left), Some(right)) => left
            .into_iter()
            .map(|(_, token)| token)
            .eq(right.into_iter().map(|(_, token)| token)),
        _ => false,
    }
}

// Keep groups and quoted SQL intact, exposing only token boundaries at
// the outer level. PostgreSQL still parses the types and expressions.
pub(super) fn top_level(sql: &str) -> Option<Vec<(usize, &str)>> {
    let bytes = sql.as_bytes();
    let mut tokens = Vec::new();
    let mut stack = Vec::new();
    let mut group_start = 0;
    let mut cursor = 0;
    while let Some(&next) = bytes.get(cursor) {
        let start = cursor;
        cursor += 1;
        match next {
            b'-' if bytes.get(cursor) == Some(&b'-') => {
                cursor += bytes[cursor..]
                    .iter()
                    .position(|byte| matches!(byte, b'\n' | b'\r'))
                    .unwrap_or(bytes.len() - cursor);
                continue;
            }
            b'/' if bytes.get(cursor) == Some(&b'*') => {
                cursor += 1;
                let mut depth = 1;
                while depth > 0 {
                    match bytes.get(cursor..cursor + 2)? {
                        b"/*" => {
                            depth += 1;
                            cursor += 2;
                        }
                        b"*/" => {
                            depth -= 1;
                            cursor += 2;
                        }
                        _ => cursor += 1,
                    }
                }
                continue;
            }
            b'(' | b'[' => {
                if stack.is_empty() {
                    group_start = start;
                }
                stack.push(if next == b'(' { b')' } else { b']' });
                continue;
            }
            b')' | b']' => {
                if stack.pop()? != next {
                    return None;
                }
                if stack.is_empty() {
                    tokens.push((group_start, &sql[group_start..cursor]));
                }
                continue;
            }
            b'\"' | b'\'' => {
                let escape = next == b'\''
                    && matches!(start.checked_sub(1).map(|i| bytes[i]), Some(b'e' | b'E'))
                    && start.checked_sub(2).is_none_or(|i| !word_part(bytes[i]));
                loop {
                    match *bytes.get(cursor)? {
                        b'\\' if escape => cursor += 2,
                        byte if byte == next => {
                            cursor += 1;
                            if bytes.get(cursor) != Some(&next) {
                                break;
                            }
                            cursor += 1;
                        }
                        _ => cursor += 1,
                    }
                }
            }
            b'$' => {
                if bytes.get(cursor).is_some_and(|&byte| word_start(byte)) {
                    while bytes
                        .get(cursor)
                        .is_some_and(|&byte| word_part(byte) && byte != b'$')
                    {
                        cursor += 1;
                    }
                }
                if bytes.get(cursor) == Some(&b'$') {
                    cursor += 1;
                    let delimiter = &sql[start..cursor];
                    cursor += sql[cursor..].find(delimiter)? + delimiter.len();
                }
            }
            b';' if stack.is_empty() => return None,
            byte if byte.is_ascii_whitespace() => continue,
            byte if word_start(byte) => {
                while bytes.get(cursor).is_some_and(|&byte| word_part(byte)) {
                    cursor += 1;
                }
            }
            _ => {}
        }
        if stack.is_empty() {
            tokens.push((start, &sql[start..cursor]));
        }
    }
    stack.is_empty().then_some(tokens)
}
