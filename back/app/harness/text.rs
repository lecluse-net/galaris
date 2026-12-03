use std::io::{self, ErrorKind, Read, Write};

const MAX_TEXT_BYTES: u64 = 1024 * 1024;

pub fn confirm(input: &mut impl Read, output: &mut impl Write) -> io::Result<()> {
    writeln!(output, "infer")?;
    output.flush()?;

    let mut text = String::new();
    input.take(MAX_TEXT_BYTES + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_TEXT_BYTES || text.trim().is_empty() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "invalid text result",
        ));
    }
    writeln!(output, "complete")?;
    output.write_all(text.as_bytes())
}
