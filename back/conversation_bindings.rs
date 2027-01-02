//! The caller retains the transaction and its locks throughout each request.
use crate::app::conversation;

fn inference_scope(scope: conversation::execution::CallScope) -> crate::app::inference::round_requests::CallScope {
    crate::app::inference::round_requests::CallScope {
        directory: scope.directory,
        agent_id: scope.agent_id,
        memory_requester: scope.memory_requester,
        conversation_round_id: scope.conversation_round_id,
        deep_session_id: scope.deep_session_id,
        deep_submission_id: scope.deep_submission_id,
        lease_until: scope.lease_until,
    }
}

pub(super) fn bind() {
    crate::app::orchestration::round_requests::WORKERS.set((
        conversation::work_command::worker::WORKER,
        conversation::execution::NATIVE_TEXT_WORKER,
    )).expect("conversation worker identities already bound");
    crate::app::file_share::round_requests::EXTRACT.set(conversation::resources::Observation::file)
        .expect("round receipt extraction already bound");
    crate::app::dream::round_requests::WORK_ROUNDS.subscribe(|(db, ids)| {
        Box::pin(conversation::work_rounds(db, ids))
    }).expect("dream.work_rounds already bound");
    crate::app::dream::round_requests::MESSAGE_ROUNDS.subscribe(|(db, message)| {
        Box::pin(conversation::message_rounds(db, message))
    }).expect("dream.message_rounds already bound");
    crate::app::dream::round_requests::VOICE_ROUNDS.subscribe(|(db, session)| {
        Box::pin(conversation::voice_rounds(db, session))
    }).expect("dream.voice_rounds already bound");
    crate::app::dream::round_requests::ROUND_SOURCES.subscribe(|(db, ids)| {
        Box::pin(conversation::round_sources(db, ids))
    }).expect("dream.round_sources already bound");
    crate::app::dream::round_requests::APPLY_LIVE_TOPIC.subscribe(|(db, message, agent, requester, topic)| {
        Box::pin(conversation::apply_live_topic(db, message, agent, requester, topic))
    }).expect("dream.apply_live_topic already bound");
    crate::app::contact::round_requests::ROUND_REQUESTER.subscribe(|(db, source, agent)| {
        Box::pin(conversation::round_requester(db, source, agent))
    }).expect("contact.round_requester already bound");
    crate::app::topic::round_requests::MOVE_TOPIC_ITEMS.subscribe(|(db, source, target, agent, ids, voice)| {
        Box::pin(conversation::move_topic_items(db, source, target, agent, ids, voice))
    }).expect("topic.move_topic_items already bound");
    crate::app::topic::round_requests::REASSIGN_RETIRED_TOPIC.subscribe(|(db, source, replacement)| {
        Box::pin(conversation::reassign_retired_topic(db, source, replacement))
    }).expect("topic.reassign_retired_topic already bound");
    crate::app::voice::round_requests::LOCK_VOICE_ROUNDS.subscribe(|(db, session)| {
        Box::pin(conversation::lock_voice_rounds(db, session))
    }).expect("voice.lock_voice_rounds already bound");
    crate::app::voice::round_requests::INTERRUPT_VOICE_ROUNDS.subscribe(|(db, session, administrative)| {
        Box::pin(conversation::interrupt_voice_rounds(db, session, administrative))
    }).expect("voice.interrupt_voice_rounds already bound");
    crate::app::voice::round_requests::DELETE_ROUND_IN.subscribe(|(db, id)| {
        Box::pin(conversation::delete_round_in(db, id))
    }).expect("voice.delete_round_in already bound");
    crate::app::memory::round_requests::MEMORY_SCOPE.subscribe(|(db, agent, id, user, deep)| {
        Box::pin(conversation::memory_scope(db, agent, id, user, deep))
    }).expect("memory.memory_scope already bound");
    crate::app::lab::round_requests::INSPECT_ROUND.subscribe(|(db, owner, members, round)| {
        Box::pin(conversation::inspect_round(db, owner, members, round))
    }).expect("lab.inspect_round already bound");
    crate::app::services::round_requests::CANCEL_PARKED_FOR.subscribe(|(db, encryption, actor, agent_id, session_id, submission_id, request_id, scope, read)| {
        Box::pin(conversation::approval_wait::cancel_parked_for(db, encryption, actor, agent_id, session_id, submission_id, request_id, scope, read))
    }).expect("services.cancel_parked_for already bound");
    crate::app::services::round_requests::CANCELLATION_MATCHES_FOR.subscribe(|(db, encryption, agent, session, submission, request, scope, read)| {
        Box::pin(conversation::approval_wait::cancellation_matches_for(db, encryption, agent, session, submission, request, scope, read))
    }).expect("services.cancellation_matches_for already bound");
    crate::app::services::round_requests::HISTORY_MATCHES_FOR.subscribe(|(db, encryption, agent, session, submission, request, scope, decision, read)| {
        Box::pin(conversation::approval_wait::history_matches_for(db, encryption, agent, session, submission, request, scope, decision, read))
    }).expect("services.history_matches_for already bound");
    crate::app::services::round_requests::ANSWER_PARKED_FOR.subscribe(|(db, encryption, actor, agent_id, session_id, submission_id, request_id, scope, approved, remember, read)| {
        Box::pin(conversation::approval_wait::answer_parked_for(db, encryption, actor, agent_id, session_id, submission_id, request_id, scope, approved, remember, read))
    }).expect("services.answer_parked_for already bound");
    crate::app::services::round_requests::PARKED_PROPOSAL_FOR.subscribe(|(db, encryption, agent_id, session_id, submission_id, request_id, scope, expected_requester, read)| {
        Box::pin(conversation::approval_wait::parked_proposal_for(db, encryption, agent_id, session_id, submission_id, request_id, scope, expected_requester, read))
    }).expect("services.parked_proposal_for already bound");
    crate::app::services::round_requests::RELEASE.subscribe(|(db, agent, request, key, encryption)| {
        Box::pin(conversation::approval_wait::service_deleted::release(db, agent, request, key, encryption))
    }).expect("services.release already bound");
    crate::app::services::round_requests::MANAGED_DEEP_SNAPSHOT.subscribe(|(tx, key, agent, context, run, grant, token)| {
        Box::pin(conversation::execution::managed_deep_snapshot(tx, key, agent, context, run, grant, token))
    }).expect("services.managed_deep_snapshot already bound");
    crate::app::services::round_requests::SNAPSHOT.subscribe(|(db, agent, context, run, target, revision)| {
        Box::pin(conversation::inference::runtime_snapshot::snapshot(db, agent, context, run, target, revision))
    }).expect("services.snapshot already bound");
    crate::app::services::round_requests::RECOVER.subscribe(|(tx, key, session, submission, request)| {
        Box::pin(conversation::deep_tools::native::recover(tx, key, session, submission, request))
    }).expect("services.recover already bound");
    crate::app::services::round_requests::AUTHORIZE_INSPECTION.subscribe(|(tx, owner, members, round, voice, content)| {
        Box::pin(conversation::resources::Observation::authorize_inspection(tx, owner, members, round, voice, content))
    }).expect("services.authorize_inspection already bound");
    crate::app::file_share::round_requests::INSPECT_ROUND.subscribe(|(db, owner, members, round)| {
        Box::pin(conversation::inspect_round(db, owner, members, round))
    }).expect("file_share.inspect_round already bound");
    crate::app::file_share::round_requests::BROWSE_ROUNDS.subscribe(|(tx, scope, audio, id, query, offset, limit)| {
        Box::pin(conversation::browse_rounds(tx, scope, audio, id, query, offset, limit))
    }).expect("file_share.browse_rounds already bound");
    crate::app::file_share::round_requests::FETCH.subscribe(|(tx, agent, medium, id)| {
        Box::pin(conversation::resources::fetch(tx, agent, medium, id))
    }).expect("file_share.fetch already bound");
    crate::app::file_share::round_requests::MATCHING.subscribe(|(tx, agent, medium, query, offset, limit)| {
        Box::pin(conversation::resources::matching(tx, agent, medium, query, offset, limit))
    }).expect("file_share.matching already bound");
    crate::app::file_share::round_requests::AUTHORIZE_OBSERVATION.subscribe(|(tx, agent, medium, ids)| {
        Box::pin(conversation::resources::authorize_observation(tx, agent, medium, ids))
    }).expect("file_share.authorize_observation already bound");
    crate::app::file_share::round_requests::AUTHORIZE_FILE.subscribe(|(scope, tx, agent)| {
        Box::pin(conversation::resources::Observation::authorize_file(scope, tx, agent))
    }).expect("file_share.authorize_file already bound");
    crate::app::orchestration::round_requests::DRAIN.subscribe(|(pool, store, encryption, cursor)| {
        Box::pin(conversation::work_command::queue::drain(pool, store, encryption, cursor))
    }).expect("orchestration.drain already bound");
    crate::app::orchestration::round_requests::RECOVER_TERMINAL.subscribe(|(pool, store, encryption)| {
        Box::pin(conversation::execution::recover_terminal(pool, store, encryption))
    }).expect("orchestration.recover_terminal already bound");
    crate::app::orchestration::round_requests::REMAINING.subscribe(|(tx, context)| {
        Box::pin(conversation::execution::directory::remaining(tx, context))
    }).expect("orchestration.remaining already bound");
    crate::app::orchestration::round_requests::RECORD.subscribe(|(tx, context, reads, sensitive, added, key)| {
        Box::pin(conversation::execution::directory::record(tx, context, reads, sensitive, added, key))
    }).expect("orchestration.record already bound");
    crate::app::orchestration::round_requests::LOCK_DIRECTORY_ROOM.subscribe(|(tx, origin)| {
        Box::pin(conversation::inference::lock_directory_room(tx, origin))
    }).expect("orchestration.lock_directory_room already bound");
    crate::app::orchestration::round_requests::AUTHORIZE_BOUND_CALL.subscribe(|(transaction, inference_id, request, authority, encryption, new_request)| {
        Box::pin(async move {
            let scope = conversation::execution::authorize_bound_call(
                transaction, inference_id, request, authority, encryption, new_request,
            ).await?;
            Ok(crate::app::orchestration::round_requests::CallScope {
                directory: scope.directory, memory_requester: scope.memory_requester,
                agent_id: scope.agent_id, lease_until: scope.lease_until,
            })
        })
    }).expect("orchestration.authorize_bound_call already bound");
    crate::app::inference::round_requests::SUPERVISED_TOOLS.subscribe(|(db, round, attempt, agent, key)| {
        Box::pin(conversation::execution::directory::supervised_tools(db, round, attempt, agent, key))
    }).expect("inference.supervised_tools already bound");
    crate::app::inference::round_requests::INPUT_BUDGET.subscribe(|pool| {
        Box::pin(conversation::image_input::input_budget(pool))
    }).expect("inference.input_budget already bound");
    crate::app::inference::round_requests::PROPOSE.subscribe(|(pool, key, turn, submission, messages, declarations)| {
        Box::pin(conversation::deep_tools::accounting::propose(pool, key, turn, submission, messages, declarations))
    }).expect("inference.propose already bound");
    crate::app::inference::round_requests::RENEW_CALL.subscribe(|(pool, inference_id, request, authority, encryption)| {
        Box::pin(conversation::execution::renew_call(pool, inference_id, request, authority, encryption))
    }).expect("inference.renew_call already bound");
    crate::app::inference::round_requests::LOCK_DIRECTORY_ROOM.subscribe(|(tx, origin)| {
        Box::pin(conversation::inference::lock_directory_room(tx, origin))
    }).expect("inference.lock_directory_room already bound");
    crate::app::inference::round_requests::PROJECT_TERMINAL.subscribe(|(pool, store, inference_id, encryption)| {
        Box::pin(async move {
            conversation::execution::project_terminal(pool, store, inference_id, encryption).await.map(|_| ())
        })
    }).expect("inference.project_terminal already bound");
    crate::app::inference::round_requests::AUTHORIZE_CALL.subscribe(|(transaction, inference_id, request, authority, encryption)| {
        Box::pin(async move {
            let scope = conversation::execution::authorize_call(
                transaction, inference_id, request, authority, encryption,
            ).await?;
            Ok(inference_scope(scope))
        })
    }).expect("inference.authorize_call already bound");
    crate::app::inference::round_requests::AUTHORIZE_PROFILE_FOLLOW_UP.subscribe(|(transaction, inference_id, request, authority, encryption)| {
        Box::pin(async move {
            let scope = conversation::execution::authorize_profile_follow_up(
                transaction, inference_id, request, authority, encryption,
            ).await?;
            Ok(inference_scope(scope))
        })
    }).expect("inference.authorize_profile_follow_up already bound");
    crate::app::inference::round_requests::AUTHORIZE_PREPARATION.subscribe(|(db, inference_id, physical, frozen, authority)| {
        Box::pin(async move {
            let scope = conversation::work_command::worker::authorize_call_in(
                db, inference_id, physical, frozen, authority,
            ).await?;
            Ok(crate::app::inference::round_requests::Preparation {
                agent_id: scope.agent_id, round_id: scope.round_id,
                lease_until: scope.lease_until, output_validator: scope.output_validator,
            })
        })
    }).expect("inference.authorize_preparation already bound");
    crate::app::mcp::round_requests::CHECK_LEASE.subscribe(|(transaction, lease_until, terminal_at)| {
        Box::pin(conversation::inference::check_lease(transaction, lease_until, terminal_at))
    }).expect("mcp.check_lease already bound");
    crate::app::mcp::round_requests::ROUND_FRENCH.subscribe(|(db, round_id)| {
        Box::pin(conversation::inference::round_french(db, round_id))
    }).expect("mcp.round_french already bound");
    crate::app::mcp::round_requests::DIRECT_ROOM_MEMBERS.subscribe(|(tx, room, agent, requester)| {
        Box::pin(conversation::inference::direct_room_members(tx, room, agent, requester))
    }).expect("mcp.direct_room_members already bound");
    crate::app::mcp::round_requests::LOCK_CURRENT_INPUT.subscribe(|(tx, room, round, requester)| {
        Box::pin(conversation::inference::lock_current_input(tx, room, round, requester))
    }).expect("mcp.lock_current_input already bound");
    crate::app::mcp::round_requests::LOCK_REPOSITORY_ORIGIN.subscribe(|(tx, work, agent, user)| {
        Box::pin(conversation::inference::lock_repository_origin(tx, work, agent, user))
    }).expect("mcp.lock_repository_origin already bound");
}
