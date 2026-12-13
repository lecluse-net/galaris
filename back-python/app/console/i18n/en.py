default = {
    "console": {
        "errors": {
            "editor_shutdown": "A managed editor on this Console did not stop after its lease was revoked. The previous version was not replaced. Check the editor processes on the Console and retry the update.",
            "connection_missing": "No active SSH console connection is configured for this agent.",
            "required_parameter": "Required SSH parameter is missing: ${parameter}.",
            "invalid_parameter": "Invalid SSH parameter ${parameter}: ${value}.",
            "enhanced_required": "This operation requires galaris-exec on the remote machine.",
            "manager_unavailable": "The embedded SSH executor manager is unavailable.",
            "credential_schema_unavailable": "The Galaris database is missing the table that stores galaris-exec installation keys. Run ${command} on the Galaris server, then retry.",
            "credential_database_error": "Galaris could not read or store the galaris-exec installation key. Ask your administrator to check the Galaris database, then retry.",
        },
        "isolation": {
            "failed": "The ${mode} isolation check failed. ${cause}",
            "read": "read-only",
            "edit": "editing",
            "user_namespace": "The kernel refused to create a user namespace for this SSH account. Check the user-namespace policy and the AppArmor audit log on the Console host.",
            "user_mapping": "The kernel refused to map the SSH account’s UID or GID in the editor namespace. Check the AppArmor audit log and account restrictions on the Console host.",
            "process_namespaces": "The kernel refused to create the editor’s mount or process namespaces. Check the SSH account’s sandbox restrictions on the Console host.",
            "sandbox_mount": "The kernel could not set up or verify the editor’s isolated mounts. Check the mount restrictions on the Console host.",
            "landlock_unavailable": "The kernel could not create the Landlock isolation required for editing. Check that Landlock is enabled and provides ABI 6 or later on the Console host.",
            "landlock_disabled": "Landlock is disabled on the Console host and the older executable requires it. Update the Galaris backend that supplies galaris-exec, then retry the installation.",
            "landlock_apply": "The kernel refused to apply the editor’s Landlock restrictions. Check the security policy on the Console host.",
            "unconfirmed": "The check returned no exit status. Check SSH connectivity and retry.",
            "unrecognized": "The helper did not confirm that isolation is ready. Ask your administrator to check the private diagnostic in /data/update-diagnostics on the Galaris server.",
        },
    }
}
