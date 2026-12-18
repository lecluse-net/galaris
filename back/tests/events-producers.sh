#!/usr/bin/env bash
# Run in the disposable Rust test container. Each case must execute exactly
# once. Count only facts from successful transactions of that case.
set -euo pipefail
source /build/rust-suites.sh
export GALARIS_TEST_EVENT_PRODUCERS=1
export GALARIS_THUMBNAIL_ROOT="${GALARIS_FILE_ROOT:?}/thumbnails"
# DbAdmin must bind the empty store before a scenario writes any thumbnails.
inventory=$(rust_tests --ignored --list)
declare -a producer_cases=()
declare -A expected_counts=()
check() {
    local name="postgres_$1" selector
    shift
    if [ "$#" -eq 0 ]; then
        printf 'Missing event counts for %s\n' "$name" >&2
        exit 1
    fi
    selector=$(awk -v name="$name" '$2 == "test" && $1 ~ ("::" name ":$") { sub(/:$/, "", $1); print $1 }' <<< "$inventory")
    if [[ -z "$selector" || "$selector" == *$'\n'* ]]; then
        printf 'Expected exactly one ignored event producer for %s\n' "$name" >&2
        exit 1
    fi
    producer_cases+=("$selector")
    expected_counts[$selector]="$*"
}

verify_producer() {
    local mode=$1 selector=$2 name=${2##*::} result counts expected failed=0
    local -a expectations
    read -r -a expectations <<< "${expected_counts[$selector]}"
    if ! result=$(checked_tests 1 "$mode" --exact "$selector" --show-output --test-threads=1 2>&1); then
        printf 'Failed scenario %s\n' "$name" >&2
        printf '%s\n' "$result" | tail -40 >&2
        return 1
    fi
    counts=$(printf '%s\n' "$result" | awk '/^confirmed-event / {n[$2]++} END {for (k in n) print k "=" n[k]}' | sort)
    printf 'Producer %s %s\n' "$name" "$(printf '%s' "$counts" | tr '\n' ' ')"
    for expected in "${expectations[@]}"; do
        if ! printf '%s\n' "$counts" | grep -Fxq "$expected"; then
            printf 'Mismatch in %s, expected %s\n' "$name" "$expected" >&2
            failed=1
        fi
    done
    return "$failed"
}

check services_calendar_starts_linked_process_once_and_checks_live_authority \
    calendar.action.submitted=2 calendar.action.failed=1
check team_management_preserves_membership_authorization_projection_and_audits team.archived=1 \
    team.created=2 team.updated=3
check params_http_preserves_legacy_secrets_and_enforces_domain_grants settings.reset=1 settings.updated=3
check agent_archive_http_releases_code_and_revokes_derived_access_atomically agent.archived=1
check agent_avatar_http_checks_live_scope_and_preserves_revisions agent.avatar_changed=1 \
    agent.avatar_removed=1
check public_portrait_generation_admits_journals_and_guards_publication agent.avatar_generated=1
# Internal agent, external harness and one winner of the concurrent creation.
check agent_creation_http_is_scoped_and_atomic agent.created=3 agent.driver_changed=1 harness.assigned=1
check agent_edit_http_keeps_omissions_and_rolls_back_manager_and_memberships agent.instructions_changed=1 \
    agent.manager_changed=2 agent.profile_changed=1
check calendar_sync_preserves_pending_revisions_and_rejects_stale_leases calendar.sync.conflict_detected=2 \
    calendar.sync.started=3 calendar.created=1 calendar.sync.succeeded=1 calendar.sync.failed=1 \
    calendar.sync.conflict_resolved=1
check services_calendar_coexist_reads calendar.action.relaunched=1 calendar.action.failed=1 \
    calendar.action.submitted=1 calendar.action.cancelled=1 calendar.action.skipped=1
check chat_deep_controls_replay_and_stop_with_current_room_authority chat.deep.stop_requested=5
check chat_deep_fork_copies_only_its_cutoff_and_continues_from_canonical_text chat.deep.forked=2
check chat_draft_coexistence_keeps_python_snapshots_private_and_serializes_saves chat.draft.cleared=1 \
    chat.draft.file_removed=1
check chat_published_image_transmits_only_after_a_current_authorized_claim chat.draft.saved=6 \
    chat.draft.file_added=5
# Both labels change. The native viewer already hides the last message,
# so only the linked account changes that preference, once despite replay.
check chat_room_preferences_are_personal_durable_and_fence_push chat.room.updated=1 \
    chat.room.renamed=2 chat.room.archived=2 chat.room.unarchived=1 chat.room.muted=3 chat.room.unmuted=2
check web_editor_discovers_mailboxes_for_exact_managed_account_only mail.outbound.submitting=1
check chat_mail_approval_reviews_once_and_preserves_uncertain_delivery mail.outbound.approved=1 \
    mail.outbound.rejected=1
check coexist_plugin_mutations_keep_samples_and_signed_selection_separate plugin.activated=1 \
    plugin.deactivated=1 plugin.installed=1 plugin.removed=1
check contact_forget_http_preserves_shares_counts_only_purged_bytes_and_fails_closed contact.forgotten=2
check contact_http_preserves_private_scope_coordinates_and_identity_snapshot contact.created=2 \
    contact.updated=4
check document_delete_revokes_only_inherited_access_and_retires_owned_resources document.deleted=4
check document_import_keeps_original_revision_and_enforces_scope document.imported=4
check document_import_image_reauthorizes_before_publishing_original_bytes \
    document.attachment_added=1 document.image_imported=1
check document_library_http_pages_metadata_and_rechecks_live_grants \
    document.reference_added=1 document.reference_removed=1 document.data_linked=2 \
    document.data_unlinked=3 document.process_linked=2 document.process_unlinked=2 \
    document.app_permission_granted=2 document.app_permission_revoked=1
check document_native_data_restore_preserves_state_and_seals_a_forward_revision document.content_revised=2 \
    document.keywords_changed=2 document.metadata_changed=2 document.renamed=2 \
    document.revision_restored=2 document.updated=2
check document_owner_folder_and_batch_keep_live_rights document.owner_changed=1
check document_thumbnail_rechecks_revision_and_access_before_publication document.thumbnail_ready=1
check goal_native_decision_provider_failure_continues_without_text_fallback \
    goal.cycle.execution_finished=1 goal.cycle.judgement_failed=1 goal.cycle.judging=1
check goal_recurrence_projects_and_recovers_exact_durable_passage goal.occurrence_due=2 \
    goal.occurrence_skipped=1
check harness_discovery_keeps_saved_credentials_on_their_endpoint harness.created=1 harness.updated=1
check harness_switch_retires_authority_and_removal_preserves_busy_assignments agent.driver_changed=2 \
    harness.assigned=3 harness.unassigned=1 harness.retired=1
check lab_restore_source_checks_identity_and_reconfirms_changed_datasets lab.dataset_restored=5
check process_run_delete_preserves_ancestry_and_retires_only_owned_aliases process.run.deleted=2
check process_sharing_preserves_live_access_and_rejects_stale_replacement process.definition.created=3 \
    process.definition.updated=3 process.definition.revised=3 process.definition.revision_restored=1 \
    process.definition.archived=1 process.definition.restored=1 process.definition.owner_changed=2
check provider_model_admin_preserves_credentials_and_profile_references llm.provider.created=1 \
    llm.provider.profile_created=1 llm.provider.profile_removed=1 llm.provider.profile_updated=1 \
    llm.provider.removed=4 llm.provider.updated=8
check services_and_connections_http_preserves_settings_and_authority service.created=2 service.deleted=1 \
    service.imported=2 service.updated=2 calendar.occurrence.exception_created=1 \
    calendar.occurrence.rescheduled=1 connection.scope_changed=1 connection.delegation_changed=3 \
    connection.function_policy_changed=3 connection.inheritance_changed=2 connection.auto_answer_changed=2
check skill_ownership_replays_receipts_and_revokes_earlier_owners_and_grants skill.ownership_assigned=1 \
    skill.ownership_released=1 skill.ownership_transferred=1
check skill_private_packages_preserve_scope_filter_and_revision_on_reopen skill.file_updated=1
check voice_browser_serializes_starts_and_observes_live_revocation voice.ended=1 voice.failed=2 \
    voice.started=3
check voice_listener_requires_opt_in_and_deduplicates_an_incoming_room voice.started=1 voice.ended=1
isolated_postgres_cases verify_producer "${producer_cases[@]}"
