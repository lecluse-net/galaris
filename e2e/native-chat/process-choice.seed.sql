-- A published native Process for the disposable private Chat. The live Rust
-- launch route, not this seed, creates the run, prompt and answer receipt.
BEGIN;

SELECT id AS human_id FROM users WHERE email = 'native-chat-browser@example.com' AND is_active \gset
SELECT id AS service_id FROM services WHERE code = 'galaris' \gset
SELECT id AS role_id FROM roles WHERE code = 'native-chat-browser-fixture' \gset
SELECT id AS launch_privilege_id FROM privileges WHERE code = 'PROCESS_LAUNCH' \gset
SELECT id AS read_privilege_id FROM privileges WHERE code = 'PROCESS_READ' \gset
INSERT INTO role_privileges (role_id, privilege_id)
VALUES (:'role_id', :'launch_privilege_id'), (:'role_id', :'read_privilege_id');

UPDATE agents SET user_id = :'human_id' WHERE code = 'native-chat-browser-observer'
RETURNING id AS agent_id \gset

INSERT INTO share_configs (id, resource_kind) VALUES (gen_random_uuid(), 'process')
RETURNING id AS share_id \gset

SELECT replace($bpmn$
<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL"
                  xmlns:galaris="https://galaris.ai/bpmn/v1" targetNamespace="https://galaris.ai/bpmn/v1">
  <bpmn:process id="Process_synthetic_browser_binary_process" isExecutable="true">
    <bpmn:extensionElements>
      <galaris:workflow>{"schema_version":"galaris.bpmn/v2","actors":[{"id":"reviewer","name":"Synthetic reviewer","kind":"human","agent_id":null,"user_id":7654321}],"execution_agent_id":null,"variables":[]}</galaris:workflow>
    </bpmn:extensionElements>
    <bpmn:startEvent id="entry" name="">
      <bpmn:extensionElements><galaris:variables>{"inputs":[],"outputs":[]}</galaris:variables><galaris:config>{}</galaris:config></bpmn:extensionElements>
    </bpmn:startEvent>
    <bpmn:exclusiveGateway id="confirmation" name="Synthetic inspection">
      <bpmn:extensionElements><galaris:variables>{"inputs":[],"outputs":[]}</galaris:variables><galaris:config>{"mode":"human","actor":"reviewer","prompt":"Does the synthetic specimen pass inspection?"}</galaris:config></bpmn:extensionElements>
    </bpmn:exclusiveGateway>
    <bpmn:endEvent id="accept" name="">
      <bpmn:extensionElements><galaris:variables>{"inputs":[],"outputs":[]}</galaris:variables><galaris:config>{}</galaris:config></bpmn:extensionElements>
    </bpmn:endEvent>
    <bpmn:endEvent id="decline" name="">
      <bpmn:extensionElements><galaris:variables>{"inputs":[],"outputs":[]}</galaris:variables><galaris:config>{}</galaris:config></bpmn:extensionElements>
    </bpmn:endEvent>
    <bpmn:sequenceFlow id="inspect" sourceRef="entry" targetRef="confirmation"/>
    <bpmn:sequenceFlow id="positive" sourceRef="confirmation" targetRef="accept"><bpmn:conditionExpression>decision</bpmn:conditionExpression></bpmn:sequenceFlow>
    <bpmn:sequenceFlow id="negative" sourceRef="confirmation" targetRef="decline"/>
  </bpmn:process>
</bpmn:definitions>
$bpmn$, '7654321', :'human_id') AS bpmn_xml \gset

INSERT INTO process_definitions
    (agent_id, service_id, engine_process_id, label, code, bpmn_xml, share_id, share_kind)
VALUES (:'agent_id', :'service_id', 'synthetic_browser_binary_process', 'Synthetic inspection',
        'synthetic_browser_binary_process', :'bpmn_xml', :'share_id', 'process')
RETURNING id AS process_id \gset

INSERT INTO process_definition_revisions (id, process_id, revision, bpmn_xml, author_agent_id)
VALUES (gen_random_uuid(), :'process_id', 1, :'bpmn_xml', :'agent_id');
COMMIT;
