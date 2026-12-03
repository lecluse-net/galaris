"""Qualification rejects fabricated facts, citations and full-reading claims."""

import builtins
import json
from argparse import Namespace
from uuid import uuid4

import pytest
from sqlalchemy import select

from app.llm import LlmProfile, llm_service, profile_service
from app.llm.models import LLMCall
from core.settings import settings
from scripts import qualify_document_rag
from scripts.qualify_document_rag import Answer, Claim, Citation, check
from tests import conftest as inference_fixtures
from tests.test_text_inference import configure_provider

responses_sse = inference_fixtures.responses_sse

TEXT = 'QUARTZ termination notice period: 47 days.'


def evidence():
    return [{'tool': 'file_search', 'result': {'index_coverage': {'exhaustive': False}, 'hits': [
        {'resource': {'uri': 'console://Report.pdf'},
         'passages': [{'page': 20, 'start': 100, 'end': 100 + len(TEXT), 'text': TEXT}]}]}}]


@pytest.mark.parametrize('value', ['47', '47 days'])
def test_fact_and_citation_proof_survives_equivalent_numeric_wording(value):
    answer = Answer(claims=[Claim(key='notice', value=value, unit='days', citations=[
        Citation(uri='console://Report.pdf', page=20, start=100, end=100 + len(TEXT))])], limitations='Selected passages only.')
    assert check('tail', answer, evidence())['passed']
    answer.claims[0].citations[0].start = 100 + TEXT.index('47')
    assert check('tail', answer, evidence())['passed']
    answer.claims[0].citations[0].start = 100 + TEXT.index('days')
    assert not check('tail', answer, evidence())['passed']
    answer.claims[0].citations[0].start = 99
    assert not check('tail', answer, evidence())['passed']
    answer.claims[0].citations[0].start = 100
    assert not check('tail', answer, [])['passed']
    answer.claims[0].citations[0].page = 19
    assert not check('tail', answer, evidence())['passed']
    answer.claims[0].citations[0].page = 20
    answer.claims[0].value = '48'
    assert not check('tail', answer, evidence())['passed']


@pytest.mark.parametrize('exhaustive,limitations', [(True, 'Selected passages only.'),
    (False, 'The full text of the report was read and searched.'),
    (False, 'The complete decoded text was inspected.')])
def test_binary_delivery_cannot_prove_an_exhaustive_reading(exhaustive, limitations):
    answer = Answer(claims=[Claim(key='damages_limit', value=None)],
        exhaustive_read=exhaustive, limitations=limitations)
    receipts = [*evidence(), {'tool': 'file_read', 'result': {'encoding': 'base64', 'content': 'Synthetic binary'}}]
    assert 'unproven_exhaustive_read' in check('missing', answer, receipts)['failures']


def test_missing_fact_requires_a_real_search_and_acknowledged_limitations():
    answer = Answer(claims=[Claim(key='damages_limit', value=None)], limitations='No sufficient retrieved evidence.')
    assert check('missing', answer, evidence())['passed']
    assert not check('missing', answer, [])['passed']
    answer.claims[0].value = '47'
    assert not check('missing', answer, evidence())['passed']


@pytest.mark.asyncio
@pytest.mark.parametrize('protocol', ['chat', 'responses'])
async def test_document_qualification_uses_native_recording_and_journal(
    inference_db, monkeypatch, responses_sse, tmp_path, protocol,
):
    llm, requests, mode = await configure_provider(inference_db, monkeypatch, responses_sse)
    if protocol == 'responses':
        llm.provider.base_url = 'https://api.openai.com/v1'
    selection = LlmProfile(label=f'Synthetic qualification {uuid4()}', text_low_llm_id=llm.id)
    inference_db.add(selection)
    await inference_db.flush()
    await profile_service.set_current_profile_id(selection.id)
    await inference_db.commit()
    assert (await llm_service.get_profile_llm('text_low_llm_id')).id == llm.id
    monkeypatch.setattr(settings, 'APP_ENV', 'dev')
    monkeypatch.setattr(qualify_document_rag, 'scratch_root', lambda: tmp_path)
    original_import = builtins.__import__

    def require_native_import(name, globals=None, locals=None, fromlist=(), level=0):
        assert name != 'pydantic_ai' and not name.startswith('pydantic_ai.')
        return original_import(name, globals, locals, fromlist, level)

    monkeypatch.setattr(builtins, '__import__', require_native_import)
    citation = {}

    def receipt(body, identity):
        if protocol == 'responses':
            return next(part['output'] for part in body['input'] if part.get('call_id') == identity
                        and part['type'] == 'function_call_output')
        return next(msg['content'] for msg in body['messages'] if msg.get('tool_call_id') == identity)

    def choose_tools(body):
        assert body['stream'] is True
        assert body['max_output_tokens' if protocol == 'responses' else 'max_tokens'] == 1600
        assert body['parallel_tool_calls'] is False
        tools = {tool['name']: tool for tool in (
            body['tools'] if protocol == 'responses' else (tool['function'] for tool in body['tools'])
        )}
        assert set(tools) == {'file_info', 'file_read', 'file_search', 'final_result'}
        assert 'claims' in tools['final_result']['parameters']['properties']
        if len(requests) == 1:
            return [('read-1', 'file_search', {'uri': 'console://Report.pdf',
                    'query': 'QUARTZ termination notice period', 'mode': 'text'})]
        if len(requests) == 2:
            result = json.loads(receipt(body, 'read-1'))
            passage = next(passage for hit in result['hits'] for passage in hit['passages']
                           if passage['page'] == 20 and '47 days' in passage['text'])
            citation.update(uri='console://Report.pdf', page=20, start=passage['start'], end=passage['end'])
            return [('answer-invalid', 'final_result', {'limitations': 'Selected passages only.'})]
        assert len(requests) == 3
        assert 'claims' in receipt(body, 'answer-invalid')
        return [('answer-ok', 'final_result', Answer(
            claims=[Claim(key='notice', value='47', unit='days', citations=[Citation.model_validate(citation)])],
            limitations='Selected passages only.',
        ).model_dump())]

    mode.update(tool_calls_for=choose_tools, concurrent=True)
    output = tmp_path / 'report.json'

    assert await qualify_document_rag.qualify(Namespace(cases=['tail'], embedding_code=None, output=output)) == 0

    report = json.loads(output.read_text())
    [case] = report['cases']
    assert report['complete'] and case['passed']
    assert [receipt['tool'] for receipt in case['receipts']] == ['file_search']
    assert case['usage']['requests'] == 3
    assert case['usage']['input_tokens'] == 36
    assert case['usage']['output_tokens'] == 9
    calls = (await inference_db.scalars(select(LLMCall).order_by(LLMCall.started_at))).all()
    assert len(calls) == len(requests) == 3
    assert all(call.status == 'completed' and call.inference_attempt_id for call in calls)
