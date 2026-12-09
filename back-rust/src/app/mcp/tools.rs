//! Explicit registry of native read-only tools for a visible MCP principal.
//! Each domain retains its policy and operation. Discovery never issues a grant.

use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};

use crate::{
    app::{
        agent::contracts::InferenceError,
        contact::mcp as contact,
        file_share::documentation_navigation::{self, Error as NavigationError},
        services::{
            delegated_connections,
            native_capabilities::{SERVICE_CONNECTION_LIST, SERVICE_GET, SERVICE_LIST},
            service_catalogue, service_detail,
            team_directory::{Binding, DirectoryRead, authorize_read},
        },
    },
    core::{http::ApiError, params::crypto::Encryption},
};

use super::{
    documentation::{self, EmbeddedSearch, Operation, PendingSearch, ReadOutcome, Sources},
    principal::Principal,
};

const ARGUMENT_WARNING: &str = "galaris.tool-arguments/v1";
const NOT_AVAILABLE: &str = "Tool not available for this agent";

#[derive(Clone, Copy)]
enum Tool {
    Directory(DirectoryRead),
    Contact(contact::Tool),
    ServiceList,
    ServiceGet,
    ServiceConnectionList,
    Documentation(Operation),
    NavigateDocumentation(documentation_navigation::Tool),
}

enum Authorized {
    Directory(DirectoryRead, Binding),
    Contact(contact::Permit),
    ServiceList(service_catalogue::Permit),
    ServiceGet(service_detail::Permit),
    ServiceConnectionList(delegated_connections::Permit),
    Documentation,
    NavigateDocumentation(documentation_navigation::Permit),
}

impl Tool {
    const ALL: [Self; 12] = [
        Self::Directory(DirectoryRead::List),
        Self::Directory(DirectoryRead::Agents),
        Self::Contact(contact::Tool::List),
        Self::Contact(contact::Tool::Get),
        Self::ServiceList,
        Self::ServiceGet,
        Self::ServiceConnectionList,
        Self::Documentation(Operation::Catalogue),
        Self::Documentation(Operation::Search),
        Self::Documentation(Operation::ReadSource),
        Self::NavigateDocumentation(documentation_navigation::Tool::Info),
        Self::NavigateDocumentation(documentation_navigation::Tool::List),
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Directory(read) => read.name(),
            Self::Contact(tool) => tool.declaration().name,
            Self::ServiceList => SERVICE_LIST.name,
            Self::ServiceGet => SERVICE_GET.name,
            Self::ServiceConnectionList => SERVICE_CONNECTION_LIST.name,
            Self::Documentation(tool) => tool.name(),
            Self::NavigateDocumentation(tool) => tool.declaration().name,
        }
    }

    fn definition(self) -> Value {
        let (title, description) = match self {
            Self::Directory(read) => (
                match read {
                    DirectoryRead::List => "Team List",
                    DirectoryRead::Members => "Team Members",
                    DirectoryRead::Agents => "Agent List",
                },
                read.description(),
            ),
            Self::ServiceList => ("List Services", SERVICE_LIST.description),
            Self::ServiceGet => ("Read Service", SERVICE_GET.description),
            Self::ServiceConnectionList => (
                "List Service Connections",
                SERVICE_CONNECTION_LIST.description,
            ),
            Self::Contact(tool) => (
                match tool {
                    contact::Tool::List => "Contact List",
                    contact::Tool::Get => "Contact Get",
                },
                tool.declaration().description,
            ),
            Self::Documentation(tool) => (tool.title(), tool.description()),
            Self::NavigateDocumentation(tool) => (
                match tool {
                    documentation_navigation::Tool::Info => "File Info",
                    documentation_navigation::Tool::List => "File List",
                },
                tool.declaration().description,
            ),
        };
        let output = if matches!(self, Self::Contact(_)) {
            json!({"type": "object", "additionalProperties": true})
        } else {
            json!({
                "type": "object", "properties": {"result": {"type": "string"}},
                "required": ["result"], "x-fastmcp-wrap-result": true
            })
        };
        json!({
            "name": self.name(), "title": title, "description": description,
            "inputSchema": self.schema(),
            "outputSchema": output,
            "annotations": {"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
        })
    }

    fn schema(self) -> Value {
        match self {
            Self::Directory(read) => read.schema(),
            Self::Contact(tool) => contact::schema(tool),
            Self::ServiceList => service_catalogue::schema(),
            Self::ServiceGet => service_detail::schema(),
            Self::ServiceConnectionList => delegated_connections::schema(),
            Self::Documentation(tool) => tool.schema(),
            Self::NavigateDocumentation(tool) => documentation_navigation::schema(tool),
        }
    }

    async fn authorize(
        self,
        tx: &mut Transaction<'_, Postgres>,
        principal: &Principal,
    ) -> Result<Option<Authorized>, ApiError> {
        if !principal.internal_driver {
            return Ok(None);
        }
        let result = match self {
            Self::Directory(read) => authorize_read(tx, principal.agent_id, read)
                .await
                .map(|binding| Authorized::Directory(read, binding)),
            Self::Contact(tool) => contact::authorize(tx, principal.agent_id, tool)
                .await
                .map(Authorized::Contact),
            Self::ServiceList => service_catalogue::authorize(tx, principal.agent_id)
                .await
                .map(Authorized::ServiceList),
            Self::ServiceGet => service_detail::authorize(tx, principal.agent_id)
                .await
                .map(Authorized::ServiceGet),
            Self::ServiceConnectionList => delegated_connections::authorize(tx, principal.agent_id)
                .await
                .map(Authorized::ServiceConnectionList),
            Self::Documentation(tool) => {
                return match tool.admit(tx, principal.agent_id).await {
                    Ok(_) => Ok(Some(Authorized::Documentation)),
                    Err(documentation::Error::Denied) => Ok(None),
                    Err(_) => Err(ApiError::internal()),
                };
            }
            Self::NavigateDocumentation(tool) => {
                documentation_navigation::authorize(tx, principal.agent_id, tool)
                    .await
                    .map(Authorized::NavigateDocumentation)
            }
        };
        match result {
            Ok(binding) => Ok(Some(binding)),
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => Ok(None),
            Err(_) => Err(ApiError::internal()),
        }
    }
}

pub(super) async fn list(
    tx: &mut Transaction<'_, Postgres>,
    principal: &Principal,
    version_signing_available: bool,
) -> Result<Vec<Value>, ApiError> {
    let mut tools = Vec::new();
    for tool in Tool::ALL {
        if (!matches!(tool, Tool::ServiceGet) || version_signing_available)
            && tool.authorize(tx, principal).await?.is_some()
        {
            tools.push(tool.definition());
        }
    }
    Ok(tools)
}

pub(super) enum Dispatch {
    Complete(Value),
    Search {
        plan: Box<PendingSearch>,
        warning: Option<Value>,
    },
}

pub(super) async fn dispatch(
    sources: &Sources,
    tx: &mut Transaction<'_, Postgres>,
    principal: &Principal,
    params: &Value,
    encryption: Option<&Encryption>,
) -> Result<Dispatch, ApiError> {
    let Some(tool) = Tool::ALL
        .into_iter()
        .find(|tool| params["name"] == tool.name())
    else {
        return Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE)));
    };
    if let Tool::Documentation(operation) = tool {
        if !principal.internal_driver {
            return Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE)));
        }
        let schema = operation.schema();
        let permit = match operation.admit(tx, principal.agent_id).await {
            Ok(permit) => permit,
            Err(error) => return documentation_error(error, &schema).map(Dispatch::Complete),
        };
        let Some(mut arguments) = call_arguments(params) else {
            return Ok(Dispatch::Complete(invalid_arguments(&schema)));
        };
        let warning = remove_extra_arguments(&mut arguments, &schema, operation.name());
        return match permit.read(sources, arguments).await {
            Ok(ReadOutcome::Complete(payload)) => Ok(Dispatch::Complete(wrap_result(
                Value::String(payload),
                false,
                warning,
            ))),
            Ok(ReadOutcome::Search(plan)) => Ok(Dispatch::Search { plan, warning }),
            Err(error) => documentation_error(error, &schema).map(Dispatch::Complete),
        };
    }
    call_ordinary(tool, sources, tx, principal, params, encryption)
        .await
        .map(Dispatch::Complete)
}

async fn call_ordinary(
    tool: Tool,
    sources: &Sources,
    tx: &mut Transaction<'_, Postgres>,
    principal: &Principal,
    params: &Value,
    encryption: Option<&Encryption>,
) -> Result<Value, ApiError> {
    let Some(binding) = tool.authorize(tx, principal).await? else {
        return Ok(tool_error(NOT_AVAILABLE));
    };
    let schema = tool.schema();
    let Some(mut arguments) = call_arguments(params) else {
        return Ok(invalid_arguments(&schema));
    };
    let warning = remove_extra_arguments(&mut arguments, &schema, tool.name());
    let (payload, is_error) = match binding {
        Authorized::Directory(read, binding) => {
            if !read.valid_arguments(&Value::Object(arguments.clone())) {
                return Ok(invalid_arguments(&schema));
            }
            let outcome = binding
                .read(tx, read, arguments)
                .await
                .map_err(|_| ApiError::internal())?;
            (
                Value::String(outcome.content().to_owned()),
                !outcome.succeeded(),
            )
        }
        Authorized::Contact(permit) => match permit.read(tx, arguments).await {
            Ok(object) => (object, false),
            Err(contact::ReadError::InvalidArguments) => return Ok(invalid_arguments(&schema)),
            Err(contact::ReadError::OutsideScope) => {
                return Ok(tool_error("Resource not found in the administration scope"));
            }
            Err(contact::ReadError::NotFound) => return Ok(tool_error("Contact not found.")),
            Err(contact::ReadError::Operation) => return Err(ApiError::internal()),
        },
        Authorized::ServiceList(permit) => match permit.read(tx, arguments).await {
            Ok(page) => (Value::String(page), false),
            Err(service_catalogue::ReadError::InvalidArguments) => {
                return Ok(invalid_arguments(&schema));
            }
            Err(service_catalogue::ReadError::Storage) => return Err(ApiError::internal()),
        },
        Authorized::ServiceGet(permit) => {
            let Some(encryption) = encryption else {
                return Ok(tool_error(NOT_AVAILABLE));
            };
            match permit.read(tx, arguments, encryption).await {
                Ok(detail) => (Value::String(detail), false),
                Err(service_detail::ReadError::InvalidArguments) => {
                    return Ok(invalid_arguments(&schema));
                }
                Err(service_detail::ReadError::NotFound) => {
                    return Ok(tool_error("Service not found."));
                }
                Err(service_detail::ReadError::Storage) => return Err(ApiError::internal()),
            }
        }
        Authorized::ServiceConnectionList(permit) => match permit.read(tx, arguments).await {
            Ok(page) => (Value::String(page), false),
            Err(delegated_connections::ReadError::InvalidArguments) => {
                return Ok(invalid_arguments(&schema));
            }
            Err(delegated_connections::ReadError::OutsideScope) => {
                return Ok(tool_error("Agent not found in the management scope."));
            }
            Err(delegated_connections::ReadError::NotFound) => {
                return Ok(tool_error("Service not found."));
            }
            Err(delegated_connections::ReadError::Storage) => return Err(ApiError::internal()),
        },
        Authorized::Documentation => unreachable!("Documentation uses the typed dispatch"),
        Authorized::NavigateDocumentation(permit) => {
            let result = match permit.prepare(arguments) {
                Ok(request) => {
                    let corpus = if request.needs_corpus() {
                        let Ok(corpus) = sources.corpus().await else {
                            return Ok(tool_error("The packaged documentation is unavailable"));
                        };
                        Some(corpus)
                    } else {
                        None
                    };
                    request.execute(corpus)
                }
                Err(error) => Err(error),
            };
            match result {
                Ok(page) => (Value::String(page), false),
                Err(NavigationError::InvalidArguments) => return Ok(invalid_arguments(&schema)),
                Err(NavigationError::CollectionRequired) => {
                    return Ok(tool_error(
                        "file_list requires a documentation collection URI.",
                    ));
                }
                Err(NavigationError::Denied) => {
                    return Ok(tool_error(
                        "An active Galaris connection with documentation_catalog enabled is required.",
                    ));
                }
                Err(NavigationError::NotFound) => {
                    return Ok(tool_error(
                        "Documentation source or collection not found in the current corpus.",
                    ));
                }
                Err(NavigationError::InvalidCursor) => {
                    return Ok(tool_error(
                        "Documentation changed or cursor is invalid; list the collection again.",
                    ));
                }
                Err(NavigationError::Operation) => return Err(ApiError::internal()),
            }
        }
    };
    Ok(wrap_result(payload, is_error, warning))
}

fn call_arguments(params: &Value) -> Option<Map<String, Value>> {
    match params.get("arguments") {
        Some(Value::Object(arguments)) => Some(arguments.clone()),
        None => Some(Map::new()),
        _ => None,
    }
}

pub(super) async fn finish_documentation_search(
    search: EmbeddedSearch,
    tx: &mut Transaction<'_, Postgres>,
    principal: &Principal,
    warning: Option<Value>,
) -> Result<Value, ApiError> {
    if !principal.internal_driver {
        return Ok(tool_error(NOT_AVAILABLE));
    }
    match search.finish(tx, principal.agent_id).await {
        Ok(payload) => Ok(wrap_result(Value::String(payload), false, warning)),
        Err(error) => documentation_error(error, &Operation::Search.schema()),
    }
}

fn documentation_error(error: documentation::Error, schema: &Value) -> Result<Value, ApiError> {
    use documentation::Error;
    Ok(match error {
        Error::Denied => tool_error(NOT_AVAILABLE),
        Error::InvalidArguments => invalid_arguments(schema),
        Error::Unavailable => tool_error("The packaged documentation is unavailable"),
        Error::Collection => {
            tool_error("Choose a documentation source URI from file_list or documentation_search.")
        }
        Error::NotFound => tool_error("Documentation source not found in the current corpus."),
        Error::Operation => return Err(ApiError::internal()),
    })
}

fn wrap_result(payload: Value, is_error: bool, warning: Option<Value>) -> Value {
    let mut result = if let Value::String(text) = payload {
        json!({
            "content": [{"type": "text", "text": text}],
            "structuredContent": {"result": text}, "isError": is_error,
            "_meta": {"fastmcp": {"wrap_result": true}}
        })
    } else {
        json!({
            "content": [{"type": "text", "text": payload.to_string()}],
            "structuredContent": payload, "isError": is_error
        })
    };
    if let Some(warning) = warning {
        if let Some(content) = result["content"].as_array_mut() {
            content.push(json!({"type": "text", "text": warning.to_string()}));
        }
        result["_meta"][ARGUMENT_WARNING] = warning;
    }
    result
}

fn remove_extra_arguments(
    arguments: &mut Map<String, Value>,
    schema: &Value,
    tool: &str,
) -> Option<Value> {
    if schema["additionalProperties"] != false
        || [
            "$ref",
            "allOf",
            "anyOf",
            "oneOf",
            "if",
            "then",
            "else",
            "patternProperties",
        ]
        .iter()
        .any(|key| schema.get(key).is_some())
    {
        return None;
    }
    let properties = schema["properties"].as_object()?;
    let mut ignored = Vec::new();
    arguments.retain(|key, _| {
        if properties.contains_key(key) {
            true
        } else {
            ignored.push(key.to_owned());
            false
        }
    });
    if ignored.is_empty() {
        return None;
    }
    ignored.sort_unstable();
    let (available, required) = parameter_advice(schema);
    Some(json!({
        "schema": ARGUMENT_WARNING, "status": "warning", "tool_name": tool,
        "ignored_parameters": ignored, "available_parameters": available, "required_parameters": required,
        "instruction": "Unknown parameters were ignored. Use the available parameters for future calls."
    }))
}

fn parameter_advice(schema: &Value) -> (Vec<&String>, Vec<Value>) {
    let mut available = schema["properties"]
        .as_object()
        .into_iter()
        .flat_map(|properties| properties.keys())
        .collect::<Vec<_>>();
    available.sort_unstable();
    (
        available,
        schema["required"].as_array().cloned().unwrap_or_default(),
    )
}

fn tool_error(message: &'static str) -> Value {
    json!({"content": [{"type": "text", "text": message}], "isError": true})
}

fn invalid_arguments(schema: &Value) -> Value {
    let (available, required) = parameter_advice(schema);
    let advice = json!({
        "message": "Invalid tool arguments.",
        "available_parameters": available,
        "required_parameters": required
    });
    json!({"content": [{"type": "text", "text": advice.to_string()}], "isError": true})
}
