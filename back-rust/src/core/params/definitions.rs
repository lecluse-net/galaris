use super::ALLOW_USER_REGISTRATION;

pub enum Kind {
    Text,
    Secret,
    Boolean,
    Choice(&'static [&'static str]),
    Port,
}

pub struct Parameter {
    pub name: &'static str,
    pub default: &'static str,
    pub kind: Kind,
}

pub const PARAMETERS: &[Parameter] = &[
    Parameter {
        name: ALLOW_USER_REGISTRATION,
        default: "false",
        kind: Kind::Boolean,
    },
    Parameter {
        name: "PLATFORM_SMTP_HOST",
        default: "",
        kind: Kind::Text,
    },
    Parameter {
        name: "PLATFORM_SMTP_PORT",
        default: "587",
        kind: Kind::Port,
    },
    Parameter {
        name: "PLATFORM_SMTP_SECURITY",
        default: "starttls",
        kind: Kind::Choice(&["none", "starttls", "tls"]),
    },
    Parameter {
        name: "PLATFORM_SMTP_AUTHENTICATION",
        default: "auto",
        kind: Kind::Choice(&["auto", "none", "password", "cram-md5", "gssapi", "ntlm"]),
    },
    Parameter {
        name: "PLATFORM_SMTP_USERNAME",
        default: "",
        kind: Kind::Text,
    },
    Parameter {
        name: "PLATFORM_SMTP_PASSWORD",
        default: "",
        kind: Kind::Secret,
    },
];

impl Parameter {
    pub fn secret(&self) -> bool {
        matches!(self.kind, Kind::Secret)
    }

    pub fn normalize(&self, value: Option<String>) -> Result<String, &'static str> {
        let value = value.unwrap_or_else(|| self.default.to_owned());
        match self.kind {
            Kind::Secret | Kind::Text => Ok(value),
            Kind::Choice(choices) if choices.contains(&value.as_str()) => Ok(value),
            Kind::Choice(_) => Err("Unsupported parameter choice"),
            Kind::Boolean => match value.to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "on" | "t" | "y" => Ok("true".to_owned()),
                "false" | "0" | "no" | "off" | "f" | "n" => Ok("false".to_owned()),
                _ => Err("Expected a boolean parameter value"),
            },
            Kind::Port => value
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|port| *port > 0)
                .map(|port| port.to_string())
                .ok_or("Expected a port between 1 and 65535"),
        }
    }
}
