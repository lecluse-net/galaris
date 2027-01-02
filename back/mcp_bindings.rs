//! Connect each consumer to the native MCP operations it requests.

#[cfg(test)]
crate::app::project::mcp_port::connect!(
    crate::app::project::mcp_port,
    crate::app::mcp
);

#[cfg(test)]
crate::app::messenger::mcp_port::connect!(
    crate::app::messenger::mcp_port,
    crate::app::mcp
);

crate::app::multimedia::mcp_port::connect!(
    crate::app::multimedia::mcp_port,
    crate::app::mcp
);

#[cfg(test)]
crate::app::calendar::mcp_port::native::connect!(
    crate::app::calendar::mcp_port::native,
    crate::app::mcp::native
);

#[cfg(test)]
crate::app::skill::mcp_port::native::connect!(
    crate::app::skill::mcp_port::native,
    crate::app::mcp::native
);
#[cfg(test)]
crate::app::skill::mcp_port::native::service_skill::connect!(
    crate::app::skill::mcp_port::native::service_skill,
    crate::app::mcp::native::service_skill
);

#[cfg(test)]
crate::app::chat::mcp_port::connect!(
    crate::app::chat::mcp_port,
    crate::app::mcp
);
#[cfg(test)]
crate::app::chat::mcp_port::system::connect!(
    crate::app::chat::mcp_port::system,
    crate::app::mcp::system
);
#[cfg(test)]
crate::app::chat::mcp_port::native::connect!(
    crate::app::chat::mcp_port::native,
    crate::app::mcp::native
);
#[cfg(test)]
crate::app::chat::mcp_port::native::desktop::connect!(
    crate::app::chat::mcp_port::native::desktop,
    crate::app::mcp::native::desktop
);

crate::app::conversation::mcp_port::arguments::connect!(
    crate::app::conversation::mcp_port::arguments,
    crate::app::mcp::arguments
);
#[cfg(test)]
crate::app::conversation::mcp_port::system::connect!(
    crate::app::conversation::mcp_port::system,
    crate::app::mcp::system
);
crate::app::conversation::mcp_port::native::connect!(
    crate::app::conversation::mcp_port::native,
    crate::app::mcp::native
);
crate::app::conversation::mcp_port::native::trace::connect!(
    crate::app::conversation::mcp_port::native::trace,
    crate::app::mcp::native::trace
);
crate::app::conversation::mcp_port::native::console::connect!(
    crate::app::conversation::mcp_port::native::console,
    crate::app::mcp::native::console
);
crate::app::conversation::mcp_port::native::console::work::connect!(
    crate::app::conversation::mcp_port::native::console::work,
    crate::app::mcp::native::console::work
);
crate::app::conversation::mcp_port::native::probe::connect!(
    crate::app::conversation::mcp_port::native::probe,
    crate::app::mcp::native::probe
);
#[cfg(target_os = "linux")]
crate::app::conversation::mcp_port::native::media::connect!(
    crate::app::conversation::mcp_port::native::media,
    crate::app::mcp::native::media
);
crate::app::conversation::mcp_port::native::search::connect!(
    crate::app::conversation::mcp_port::native::search,
    crate::app::mcp::native::search
);
#[cfg(test)]
crate::app::conversation::mcp_port::native::conversation_approval::connect!(
    crate::app::conversation::mcp_port::native::conversation_approval,
    crate::app::mcp::native::conversation_approval
);

#[cfg(test)]
impl crate::app::conversation::mcp_port::DocumentationScope
    for crate::app::conversation::mcp_port::native::Endpoint
{
    async fn with_documentation<F: Future>(
        snapshot: crate::app::documentation::Snapshots,
        future: F,
    ) -> F::Output {
        crate::app::mcp::native::with_documentation(snapshot, future).await
    }
}
