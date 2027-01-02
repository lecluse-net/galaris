use std::io;
const SYSTEM_CODES: &[&str] = &[
    "galaris",
    "galaris-lab",
    "galaris-knowledge",
    "galaris-plugin-development",
];

#[derive(Debug)]
pub enum Error {
    Missing,
    Conflict(&'static str),
    Invalid(&'static str),
    Io(io::Error),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        match error.raw_os_error() {
            Some(libc::ENOENT | libc::ENOTDIR) => Self::Missing,
            Some(libc::ELOOP | libc::EXDEV) => {
                Self::Invalid("Les liens symboliques sont interdits")
            }
            _ => Self::Io(error),
        }
    }
}

pub fn system(code: &str) -> bool {
    SYSTEM_CODES.contains(&code)
}

pub fn valid_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 100
        && code.split('-').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|value| value.is_ascii_lowercase() || value.is_ascii_digit())
        })
}

pub fn relative_name(path: &str) -> Result<String, Error> {
    if path.starts_with('/') {
        return Err(Error::Invalid("Absolute skill path"));
    }
    let name = path
        .split('/')
        .filter(|part| !matches!(*part, "" | "."))
        .collect::<Vec<_>>()
        .join("/");
    check_relative(&name)?;
    Ok(name)
}

pub fn check_relative(path: &str) -> Result<(), Error> {
    if path.contains(['\\', '\0'])
        || path
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
    {
        return Err(Error::Invalid(
            "Le chemin doit rester dans le répertoire de la compétence",
        ));
    }
    Ok(())
}
