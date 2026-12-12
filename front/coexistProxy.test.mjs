import assert from 'node:assert/strict'
import test from 'node:test'
import { coexistProxy } from './coexistProxy.ts'

test('direct LLM requests and managed contexts reach their respective owners', () => {
    let route
    coexistProxy().configureServer({ middlewares: { use(callback) { route = callback } } })
    function target(url, headers = {}) {
        const request = { method: 'POST', url, headers }
        let next = 0
        route(request, {}, () => { next++ })
        assert.equal(next, 1)
        return request.url
    }
    for (const scope of ['llm', 'profile']) {
        for (const suffix of ['openai/chat/completions', 'openai/responses', 'openai/responses/compact', 'anthropic/v1/messages']) {
            const path = `/api/${scope}/${suffix}?stream=1`
            assert.equal(target(path), '/__galaris_rust' + path)
            for (const field of ['x-galaris-run-context', 'x-galaris-deep-context']) {
                assert.equal(target(path, { [field]: 'synthetic-context' }), path)
            }
        }
    }
    const count = '/api/llm/anthropic/v1/messages/count_tokens'
    assert.equal(target(count, { 'x-galaris-run-context': 'synthetic-context' }), '/__galaris_rust' + count)
    const inference = '/api/llm/openai/inferences'
    for (const suffix of ['?prepared=true', '/00000000-0000-4000-8000-000000000001/commands']) {
        assert.equal(target(inference + suffix), '/__galaris_rust' + inference + suffix)
    }
    assert.equal(target(inference + '/invalid/commands'), inference + '/invalid/commands')
})

test('coexistence keeps runtime actions and unsupported queries with their owner', () => {
    let dispatch
    coexistProxy().configureServer({ middlewares: { use(callback) { dispatch = callback } } })
    const id = '00000000-0000-4000-8000-000000000001'
    for (const [method, path, rust] of [
        ['GET', '/processes/internal/definitions/example/history?page=1&page_size=50', true],
        ['DELETE', '/processes/internal/definitions/example/history/1', true],
        ['POST', '/processes/internal/definitions/example/restore', false],
        ['GET', '/processes/internal/runs?code=example', true],
        ['GET', '/processes/internal/runs/' + id, false],
        ['GET', '/processes/runs/' + id, true],
        ['POST', '/processes/definitions/sync?service_code=n8n', true],
        ['GET', '/datasets/' + id + '/revisions/2', true],
        ['POST', '/datasets', true],
        ['PATCH', '/datasets/' + id, true],
        ['PUT', '/datasets/' + id + '/content', true],
        ['DELETE', '/datasets/' + id, false],
        ['POST', '/datasets/' + id + '/attachments', false],
        ['GET', '/chat/rooms/participants?agent_id=2', true],
        ['PUT', '/chat/identities/3', true],
        ['POST', '/datasets/' + id + '/revisions/2/restore', true],
        ['POST', '/chat/rooms/' + id + '/mute', true],
        ['POST', '/chat/rooms/' + id + '/mute?agent_id=2', true],
        ['POST', '/chat/rooms/' + id + '/read', true],
        ['POST', '/chat/rooms/' + id + '/read?agent_id=2', true],
        ['GET', '/memory/link-reconciliation', true],
        ['POST', '/memory/link-reconciliation', true],
        ['POST', '/chat/rooms', true],
        ['GET', '/chat/rooms?include_external=true&page_size=500', true],
        ['GET', '/chat/rooms/' + id + '?agent_id=2', true],
        ['PATCH', '/chat/rooms/' + id, true],
        ['PATCH', '/chat/rooms/' + id + '/archive', true],
        ['PATCH', '/chat/rooms/' + id + '/topic', true],
        ['POST', '/chat/rooms/' + id + '/messages', false],
        ['GET', '/chat/rooms/' + id + '/deep', false],
        ['GET', '/chat/rooms/' + id + '/activity', false],
        ['GET', '/chat/rooms/' + id + '/activity/' + id, true],
        ['GET', '/chat/rooms/' + id + '/interactions/' + id, true],
        ['POST', '/chat/rooms/' + id + '/interactions/' + id + '/answer', false],
        ['PATCH', '/chat/rooms/' + id + '/messages/' + id + '/topic', true],
        ['GET', '/evaluation/dispatcher/candidates', true],
        ['GET', '/evaluation/planner/candidates', true],
        ['GET', '/evaluation/unknown/candidates', false],
        ['POST', '/evaluation/planner/cases/' + id + '/restore-source', true],
        ['POST', '/evaluation/planner/runs/' + id + '/resume', true],
        ['POST', '/evaluation/voice_executor/runs/' + id + '/rejudge', true],
        ['POST', '/evaluation/unknown/runs/' + id + '/resume', false],
        ['POST', '/evaluation/dispatcher/runs/' + id + '/analyze', false],
        ['POST', '/evaluation/topic_classification/datasets/' + id + '/preview', true],
        ['POST', '/evaluation/unknown/datasets/' + id + '/preview', false],
        ['POST', '/evaluation/dispatcher/datasets/' + id + '/runs', true],
        ['POST', '/evaluation/memory_extraction/datasets/' + id + '/runs', true],
        ['POST', '/evaluation/unknown/datasets/' + id + '/runs', false],
        ['PATCH', '/evaluation/dispatcher/cases/' + id, true],
        ['PATCH', '/evaluation/work_analysis/cases/' + id, true],
        ['POST', '/evaluation/planner/datasets/' + id + '/cases/from-work', true],
        ['POST', '/evaluation/topic_classification/datasets/' + id + '/cases/from-source', true],
        ['POST', '/evaluation/memory_extraction/datasets/' + id + '/cases/from-source', false],
        ['POST', '/evaluation/topic-classification/datasets/' + id + '/cases/from-message-range', true],
        ['GET', '/evaluation/process-campaigns/datasets/' + id, true],
        ['GET', '/evaluation/process-campaigns/tests', false],
        ['POST', '/evaluation/process-campaigns/' + id + '/cancel', true],
        ['GET', '/processes/internal/runs/' + id + '/metrics', true],
        ['PATCH', '/processes/internal/runs/' + id + '/files/' + id, true],
        ['GET', '/processes/runs/' + id + '/files/' + id, false],
        ['GET', '/processes/internal/runs/' + id + '/activities/t?body_path=a&body_path=b', true],
        ['POST', '/chat/rooms/' + id + '/repositories', true],
        ['POST', '/chat/push/subscriptions', false],
        ['DELETE', '/chat/push/subscriptions', true],
        ['PUT', '/datasets/' + id + '/sharing', true],
        ['PATCH', '/documents/' + id + '/owner', true],
        ['DELETE', '/documents/' + id + '/collaborators/1', true],
        ['PUT', '/chat/rooms/' + id + '/draft', true],
        ['DELETE', '/chat/rooms/' + id + '/draft/files/' + id, true],
        ['GET', '/chat/rooms/' + id + '/speech/status', true],
        ['GET', '/chat/rooms/' + id + '/calls/status', true],
        ['GET', '/chat/rooms/' + id + '/calls/active', false],
        ['POST', '/memory/links', true],
        ['GET', '/documents/' + id + '/internal-attachments?resource_agent_id=2', true],
        ['PUT', '/documents/' + id + '/internal-attachments', true],
        ['PATCH', '/chat/rooms/' + id + '/files/' + id, true],
        ['GET', '/chat/rooms/' + id + '/files/' + id, false],
        ['POST', '/chat/rooms/' + id + '/attachments', false],
        ['GET', '/documents/' + id + '/attachments/' + id + '?agent_id=2', true],
        ['GET', '/documents/' + id + '/attachments/' + id + '?preview=true', false],
        ['POST', '/memory/graph/state/read', true],
        ['POST', '/memory/graph/expand', false],
        ['POST', '/memory/findings/' + id + '/dismiss', true],
        ['POST', '/memory/findings/' + id + '/apply', false],
        ['POST', '/chat/rooms/' + id + '/draft/files/' + id, true],
        ['GET', '/work/recent?limit=50&agent_id=2', true],
        ['GET', '/work/recent?agent_id=2&q=example', true],
        ['GET', '/calendars?agent_id=2', true],
        ['GET', '/calendars?connection_id=2', true],
        ['POST', '/calendars/execution-states', true],
        ['GET', '/services/4/global-params', true],
        ['PUT', '/services/4/global-params', true],
        ['PUT', '/services/4', true],
        ['GET', '/connections/2/params/email', true],
        ['PUT', '/connections/2/params/email', false],
        ['GET', '/skills/categories', true],
        ['GET', '/skills/2/download', true],
        ['POST', '/skills/import', true],
        ['POST', '/code/gateway/' + id + '/launch', true],
        ['GET', '/code/gateway/' + id + '/editor/index.html', true],
        ['GET', '/file-share/browser/info?agent_id=2&uri=console%3A%2F%2Fdocs', true],
        ['GET', '/file-share/browser/info?agent_id=2&uri=nextcloud%3A%2F%2Fdocs', true],
        ['POST', '/messenger/configuration/test?provider=internal', true],
        ['POST', '/messenger/configuration/test?provider=matrix', true],
        ['POST', '/file-share/indexing/' + id + '/cancel', true],
        ['GET', '/goals/tree', true],
        ['GET', '/code/rooms/' + id, true],
        ['GET', '/mail/outbound/agents', true],
        ['GET', '/console/executor/status', true],
        ['GET', '/messenger/channels', true],
        ['GET', '/voice/conversations/turns/' + id + '/deletion', true],
        ['DELETE', '/voice/conversations/turns/' + id, true],
        ['GET', '/conversations/messages?q=test', true],
        ['GET', '/dream/receipts', true],
        ['POST', '/dream/memory/' + id + '/actions/findings', true],
        ['POST', '/dream/memory/' + id + '/actions/structure', true],
        ['DELETE', '/services/7?cascade=true', true],
        ['DELETE', '/services/7?cascade=false', true],
        ['GET', '/plugins/catalog/' + 'a'.repeat(64), true],
        ['GET', '/file-share/browser/media/' + id, true],
        ['HEAD', '/file-share/browser/media/' + id.replace('-4000-', '-5000-'), true],
        ['GET', '/whatsapp/webhook/7?hub.challenge=abc', true],
        ['POST', '/whatsapp/webhook/7', true],
        ['GET', '/multimedia/runs/' + id + '/deliveries', true],
        ['GET', '/browser/status', true],
        ['POST', '/browser/network/authorize', true],
    ]) {
        const url = '/api' + path
        const request = { method, url, headers: {} }
        dispatch(request, {}, () => {})
        assert.equal(request.url, rust ? '/__galaris_rust' + url : url, method + ' ' + url)
    }
})
