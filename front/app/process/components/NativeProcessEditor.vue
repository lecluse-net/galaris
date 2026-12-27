<template>
  <div>
    <PageHeader :icon="navigationIcon('account_tree')" :title="t('nativeProcesses.editor')">
      <template #title-after>
        <q-badge v-if="definition">{{ definition.code }}</q-badge>
        <q-badge v-if="definition?.archived" color="warning">{{ t('nativeProcesses.archived') }}</q-badge>
        <q-badge v-if="definition && !editable" outline>{{ t('nativeProcesses.readOnly') }}</q-badge>
      </template>
      <template #actions>
        <div class="row items-center q-gutter-sm">
          <q-btn color="warning" icon="arrow_back" :label="t('processes.backToList')" to="/process" />
          <q-btn v-if="definition" outline color="primary" icon="download" :label="t('nativeProcesses.downloadBpmn')"
            @click="downloadBpmn(definition.xml, definition.title)" />
          <q-btn v-if="definition && canWrite && !editable" :color="definition.archived ? 'positive' : 'negative'"
            :icon="definition.archived ? 'unarchive' : 'archive'" :label="t(definition.archived ? 'nativeProcesses.reactivate' : 'nativeProcesses.archive')"
            :loading="archiving" :disable="saving" @click="requestArchive" />
          <q-btn v-if="chatAvailable" flat round icon="forum"
            :aria-label="t('chat.documentPanel.title')" :aria-expanded="chatOpen" :color="chatOpen ? 'primary' : undefined" @click="toggleChat">
            <q-tooltip>{{ t('chat.documentPanel.title') }}</q-tooltip>
          </q-btn>
        </div>
      </template>
    </PageHeader>
    <div class="process-editor-workspace" :class="{ 'process-editor-workspace--chat': chatOpen && chatAvailable && !$q.screen.lt.md }">
    <div class="editor-content">
      <q-banner v-if="error && (loading || code && !definition || !hasDiagram)" role="alert">{{ error }}<template v-if="retryAction" #action><q-btn color="primary" :label="t('nativeProcesses.retry')" @click="retryAction()" /></template></q-banner>
      <q-spinner v-if="loading" />
      <template v-else-if="definition || !code">
        <div class="row q-col-gutter-md">
          <div class="col-12 col-md-6">
            <q-input v-model="title" outlined dense hide-bottom-space :readonly="!editable" :label="t('nativeProcesses.titleField')" />
          </div>
          <div class="col-12 col-md-6">
            <OwnerSelect :model-value="ownerSelection" :options="ownerOptions" :current="definition?.owner"
              :disable="!privileges.loaded || ownerOptionsLoading" :loading="ownerOptionsLoading"
              @open="refreshOwners"
              :readonly="!canWrite || saving || Boolean(definition && !definition.can_manage)" @update:model-value="selectOwner">
            </OwnerSelect>
          </div>
          <div class="col-12 process-sharing-field">
            <ResourceSharingPanel v-if="definition && !sharingPending" :lock-version="definition.lock_version" :item-id="String(definition.id)" :editable="canWrite" :reader="readSharing" :writer="writeSharing">
              <template #avatar="{ recipient, size }">
                <AgentAvatar v-if="recipient.kind === 'agent'" :agent-id="recipient.id" :name="recipient.label" :has-avatar="recipient.has_avatar" :size="size" />
                <PersonAvatar v-else :name="recipient.label" :user-id="recipient.kind === 'user' ? recipient.id : null" :avatar-url="recipient.avatar_url" :size="size" />
              </template>
            </ResourceSharingPanel>
            <template v-else>
            <ProcessSharingDraft v-model="sharingDraft" :agent-id="owner === 'agent' ? ownerId ?? null : launcherAgentId" :owner="owner" :owner-id="ownerId" :editable="editable && !saving" />
            </template>
          </div>
        </div>
        <q-banner v-if="sharingPending && !saving" role="status">{{ t('nativeProcesses.sharingPending') }}</q-banner>
        <q-input v-model="description" outlined dense hide-bottom-space :readonly="!editable" :label="t('nativeProcesses.description')" />
        <q-banner v-if="hasDiagram && graph.schema_version === 'galaris.bpmn/v1'">
          {{ t('nativeProcesses.variables.legacy') }}
          <template v-if="editable" #action><q-btn outline color="primary"  :label="t('nativeProcesses.variables.upgrade')" @click="upgradeProfile" /></template>
        </q-banner>
        <q-banner v-for="diagnostic in definition?.diagnostics" :key="diagnostic.node + diagnostic.code">{{ diagnostic.node }} · {{ t(diagnostic.code === 'remote_python_unavailable' ? 'nativeProcesses.remotePythonUnavailable' : diagnostic.code === 'isolated_runner_unavailable' ? 'nativeProcesses.codeUnavailable' : 'nativeProcesses.programUnavailable') }}</q-banner>
        <BpmnCanvas v-if="savedDiagram" :model-value="savedDiagram" readonly auto-fit :show-guide="false" structure-only />
        <q-banner v-else-if="!hasDiagram">{{ t('nativeProcesses.historicalBpmn') }}</q-banner>
        <div v-else class="editor-workspace">
          <div class="editor-diagram">
            <q-breadcrumbs v-if="bodyPath.length" class="q-mb-sm"><q-breadcrumbs-el :label="title || t('nativeProcesses.editor')" @click="setBodyPath([])" />
              <q-breadcrumbs-el v-for="(key, index) in bodyPath" :key="key" :label="key" @click="setBodyPath(bodyPath.slice(0, index + 1))" /></q-breadcrumbs>
            <BpmnCanvas v-model="localGraph" :readonly="!editable" :allow-multiple-starts="!bodyPath.length" :selected="selectedNode" :selected-flow="selectedFlow" @select="selectNode" @flow="selectFlow" @remove="removeNode" @remove-flow="removeFlow">
              <template #toolbar-actions>
                <q-btn v-if="editable && !localGraph.nodes.length" outline color="primary" icon="add"
                  :label="t('nativeProcesses.initializeSubprocess')" @click="initializeEmptyScope" />
                <q-btn v-if="editable" color="primary" icon="save" :label="t('nativeProcesses.save')" :loading="saving" :disable="archiving" @click="save()" />
                <q-btn v-if="editable" outline color="positive" icon="fact_check" :label="t('nativeProcesses.validate')" :loading="validating" @click="validate" />
                <q-btn v-if="editable && graph.schema_version === 'galaris.bpmn/v2'" color="primary" icon="science"
                  :label="t('nativeProcesses.simulation.action')" @click="openSimulation" />
                <q-btn v-if="editable && definition" :outline="!definition.archived" :color="definition.archived ? 'positive' : 'negative'"
                  :icon="definition.archived ? 'unarchive' : 'archive'" :label="t(definition.archived ? 'nativeProcesses.reactivate' : 'nativeProcesses.archive')"
                  :loading="archiving" :disable="saving" @click="requestArchive" />
              </template>
              <template #toolbar-notices>
                <div v-if="error || validationIssues.length || canRunTests && validatedDraft?.source === graph" class="process-validation-issues">
                  <q-banner v-if="error" role="alert">{{ error }}<template v-if="retryAction" #action><q-btn color="primary" :label="t('nativeProcesses.retry')" @click="retryAction()" /></template></q-banner>
                  <q-banner v-for="(issue, index) in validationIssues" :key="index" :role="issue.severity === 'error' ? 'alert' : 'status'"
                    :class="issue.severity === 'error' ? 'text-negative' : ''">
                    {{ issue.code === 'conditional_call_output' ? t('nativeProcesses.validation.conditionalOutput', {
                      title: issue.title, variable: issue.variable, endings: issue.endings?.join(', '),
                    }) : issue.code === 'variable_missing_on_path' ? t('nativeProcesses.validation.variableMissingPath', {
                      title: issue.title, variable: issue.variable, path: issue.path?.join(' → '),
                    }) : issue.message }}
                    <template #action>
                      <q-btn v-if="issue.node" color="primary" :label="t('nativeProcesses.validation.openNode')" @click="openDiagnostic(issue)" />
                      <q-btn v-if="index === 0 && retryAction" color="primary" :label="t('nativeProcesses.retry')" @click="retryAction()" />
                    </template>
                  </q-banner>
                  <q-banner v-if="canRunTests && validatedDraft?.source === graph" role="status">
                    {{ t(testFailures ? 'nativeProcesses.simulation.failedTests' : 'nativeProcesses.simulation.runTestsPrompt', { count: testFailures }) }}
                    <template #action><q-btn color="primary" :label="t('nativeProcesses.simulation.runTests')" @click="regressionOpen = true" /></template>
                  </q-banner>
                </div>
              </template>
            </BpmnCanvas>
            <ProcessSettingsDialog :model-value="settingsOpen && Boolean(selected || flowSelected)"
              :title="flowSelected ? t(flowSelected.loop_return ? 'nativeProcesses.loopReturn.name' : 'nativeProcesses.flowSettings') : selected ? t(nodeKindLabelKey(selected)) : ''"
              :label="t(flowSelected ? 'nativeProcesses.flowSettings' : 'nativeProcesses.activitySettings')"
              :remove-shortcut="editable && Boolean(flowSelected && !flowSelected.compensation_association)"
              @update:model-value="settingsOpen = $event" @remove="flowSelected && removeFlow(flowSelected.id)">
                  <q-input v-if="selected" :model-value="selected.title" outlined :readonly="!editable" :label="t('nativeProcesses.nodeTitle')" @update:model-value="setTitle" />
                  <q-select v-if="editsBranchEvent && (needsBranchEvent || flowSelected?.branch_wait)" :model-value="flowSelected?.branch_wait?.node.kind ?? null" :options="branchEventOptions"
                    outlined emit-value map-options :clearable="!needsBranchEvent" :readonly="!editable"
                    :label="t('nativeProcesses.branchEvent')" :hint="needsBranchEvent && !selected ? t('nativeProcesses.chooseBranchEvent') : undefined"
                    @update:model-value="setBranchEvent" />
                  <template v-if="selected">
                    <q-select v-if="modeEditable" :model-value="processingSelection" :options="processingOptions"
                      :display-value="selected.kind === 'code' ? t('nativeProcesses.kinds.code') : undefined"
                      outlined emit-value map-options :readonly="!editable" :label="t('nativeProcesses.processingMode')" @update:model-value="setProcessingMode" />
                    <div v-if="showNodeActor || showNodeVariables" class="process-node-bindings">
                      <q-select v-if="showNodeActor" :model-value="nodeActorKey(selected)" :options="actorOptions"
                        :display-value="selected.human_performer ? t('nativeProcesses.bpmnPerformer') : undefined"
                        emit-value map-options outlined dense hide-bottom-space :readonly="!editable || Boolean(selected.human_performer)"
                        :label="t('nativeProcesses.workActor')" @update:model-value="setActor" />
                      <ProcessVariableBindings v-if="showNodeVariables" :key="`${selected.id}-bindings`" class="process-node-variables"
                        :kind="selected.kind" :inputs="selected.inputs" :outputs="selected.outputs" :variables="visibleVariables" :readonly="!editable" :multi-instance="selected.multi_instance"
                        @update:inputs="setNodeVariables('inputs', $event)" @update:outputs="setNodeVariables('outputs', $event)" />
                    </div>
                    <CodeEditor v-if="pythonWork" :key="`${selected.id}-code`" :model-value="configString('code')"
                      language="python" :readonly="!editable" @update:model-value="setConfig('code', $event)" />
                  </template>
                  <template v-if="selected && !pythonWork">
                    <q-select v-if="selected.kind === 'if' && currentMode === 'human'" :model-value="configString('human_prompt_variable') || null"
                      :options="textInputOptions" outlined emit-value map-options clearable :readonly="!editable"
                      :label="t('nativeProcesses.humanQuestionTextSource')" @update:model-value="setConfig('human_prompt_variable', $event)" />
                    <div v-if="selected.kind === 'task' || selected.kind === 'human_task' || selected.kind === 'if' && selected.config.mode && currentMode !== 'code' && !(currentMode === 'human' && configString('human_prompt_variable'))">
                      <div class="text-caption q-mb-xs">{{ t('nativeProcesses.instructions') }}</div>
                      <RichTextEditor :key="selected.id" :model-value="instructionHtml" profile="rich-text" toolbar-mode="simple" compact-toolbar
                        min-height="6rem" max-height="32dvh" :readonly="!editable" :aria-label="t('nativeProcesses.instructions')"
                        @update:model-value="setInstructions" />
                    </div>
                    <ProcessAiDecision v-if="currentMode === 'llm'" :key="selected.id"
                      :config="selected.config" :decision="selected.kind === 'if'" :readonly="!editable" @change="setConfig" />
                    <q-input v-if="selected.transaction" :model-value="selected.transaction.method ?? ''" outlined :readonly="!editable"
                      placeholder="##Compensate" :label="t('nativeProcesses.transaction.method')" @update:model-value="setTransactionMethod" />
                    <q-toggle v-if="enclosingActivity?.transaction && selected.kind === 'end' && (!selected.end_event || selected.end_event === 'cancel')"
                      :model-value="selected.end_event === 'cancel'" :disable="!editable" :label="t('nativeProcesses.transaction.cancelEnd')" @update:model-value="setCancelEnd" />
                    <q-input v-if="selected.kind === 'for' && !selected.multi_instance && !selected.standard_loop" :model-value="configString('items')" outlined :readonly="!editable" :label="t('nativeProcesses.items')" @update:model-value="setConfig('items', String($event ?? ''))" />
                    <template v-if="selected.standard_loop">
                      <q-input :model-value="selected.standard_loop.condition" outlined :readonly="!editable"
                        :label="t('nativeProcesses.standardLoop.condition')" :hint="t('nativeProcesses.standardLoop.conditionHint')"
                        @update:model-value="updateStandardLoop({ condition: String($event ?? '') })" />
                      <q-toggle :model-value="Boolean(selected.standard_loop.test_before)" :disable="!editable"
                        :label="t('nativeProcesses.standardLoop.before')" @update:model-value="updateStandardLoop({ test_before: $event || undefined })" />
                      <q-input :model-value="drafts[selected.id + ':loop_maximum'] ?? selected.standard_loop.maximum ?? ''"
                        type="number" min="0" step="1" outlined :readonly="!editable" :label="t('nativeProcesses.standardLoop.maximum')"
                        hide-bottom-space :error="invalidDrafts[selected.id + ':loop_maximum']" :error-message="t('nativeProcesses.standardLoop.invalidMaximum')"
                        @update:model-value="setStandardLoopMaximum" />
                    </template>
                    <q-select v-if="selected.multi_instance" :model-value="selected.multi_instance.is_sequential === false ? 'parallel' : 'sequential'"
                      :options="instanceExecutionOptions" outlined emit-value map-options :readonly="!editable"
                      :label="t('nativeProcesses.multiInstance.execution')" @update:model-value="setInstanceExecution" />
                    <q-select v-if="selected.multi_instance && graph.schema_version === 'galaris.bpmn/v2'"
                      :model-value="instanceSource"
                      :options="instanceSourceOptions" outlined emit-value map-options :readonly="!editable"
                      :label="t('nativeProcesses.multiInstance.source')" @update:model-value="setInstanceSource" />
                    <q-input v-if="selected.multi_instance && 'cardinality' in selected.multi_instance"
                      :model-value="drafts[selected.id + ':cardinality'] ?? selected.multi_instance.cardinality"
                      type="number" min="0" step="1" outlined :readonly="!editable" :label="t('nativeProcesses.multiInstance.cardinality')"
                      hide-bottom-space :error="invalidDrafts[selected.id + ':cardinality']" :error-message="t('nativeProcesses.multiInstance.invalidCardinality')"
                      @update:model-value="setMultiInstanceCardinality" />
                    <q-select v-else-if="selected.multi_instance && 'count_variable' in selected.multi_instance"
                      :model-value="selected.multi_instance.count_variable || null" :options="countVariableOptions"
                      outlined emit-value map-options :readonly="!editable" :label="t('nativeProcesses.multiInstance.countVariable')"
                      :hint="t('nativeProcesses.multiInstance.countVariableHint')" @update:model-value="setCountVariable" />
                    <q-input v-else-if="selected.multi_instance && 'cardinality_expression' in selected.multi_instance"
                      :model-value="selected.multi_instance.cardinality_expression.expression" outlined :readonly="!editable"
                      :label="t('nativeProcesses.multiInstance.cardinalityExpression')"
                      :hint="t('nativeProcesses.multiInstance.cardinalityExpressionHint')" @update:model-value="setCardinalityExpression" />
                    <template v-else-if="selected.kind === 'foreach' || selected.multi_instance">
                      <q-select :model-value="iterationVariable('array_variable') || null" :options="foreachArrayOptions" outlined emit-value map-options :readonly="!editable"
                        :label="t('nativeProcesses.foreach.arrayVariable')" @update:model-value="setIterationVariable('array_variable', $event)" />
                      <q-select :model-value="iterationVariable('item_variable') || null" :options="foreachItemOptions" outlined emit-value map-options :readonly="!editable"
                        :label="t('nativeProcesses.foreach.itemVariable')" :hint="t(selected.multi_instance ? 'nativeProcesses.multiInstance.itemHint' : 'nativeProcesses.foreach.itemHint')"
                        @update:model-value="setIterationVariable('item_variable', $event)" />
                    </template>
                    <q-input v-if="selected.multi_instance?.completion_condition" readonly outlined
                      :model-value="selected.multi_instance.completion_condition.expression"
                      :label="t('nativeProcesses.multiInstance.completionCondition')" />
                    <q-input v-else-if="selected.multi_instance"
                      :model-value="drafts[selected.id + ':completion_after'] ?? selected.multi_instance.completion_after ?? ''"
                      type="number" min="1" step="1" outlined :readonly="!editable"
                      :label="t('nativeProcesses.multiInstance.completionAfter')" :hint="t('nativeProcesses.multiInstance.completionHint')"
                      hide-bottom-space :error="invalidDrafts[selected.id + ':completion_after']" :error-message="t('nativeProcesses.multiInstance.invalidCompletion')"
                      @update:model-value="setCompletionAfter" />
                    <q-select v-if="selected.multi_instance" :model-value="selected.multi_instance.notification?.behavior ?? 'All'"
                      :options="completionBehaviorOptions" outlined emit-value map-options :readonly="!editable"
                      :label="t('nativeProcesses.multiInstance.notification')" @update:model-value="setCompletionBehavior" />
                    <q-btn v-if="selectedComplex && editable" outline color="primary" :label="t('nativeProcesses.multiInstance.complexRules.edit')"
                      @click="complexRulesOpen = true" />
                    <template v-if="selectedCompletion || isSignalEvent(selected)">
                      <q-input v-if="signalReadonly" :model-value="signalLabel" outlined readonly :label="signalFieldLabel"
                        hide-bottom-space :error="invalidDefaultSignal" :error-message="t('nativeProcesses.multiInstance.invalidDefaultSignal')" />
                      <template v-else>
                        <q-select :model-value="signalSelection" :options="signalOptions" outlined emit-value map-options
                          :label="signalFieldLabel" hide-bottom-space :error="invalidDefaultSignal" :error-message="t('nativeProcesses.multiInstance.invalidDefaultSignal')"
                          @update:model-value="setSignal" />
                        <q-btn v-if="newSignalName === null" outline color="primary" icon="add"
                          :label="t('nativeProcesses.createSignal')" @click="newSignalName = ''" />
                        <template v-else>
                          <q-input v-model="newSignalName" outlined autofocus :label="t('nativeProcesses.signalName')" @keyup.enter.stop="createSignal" />
                          <div class="process-dialog-actions-row">
                            <q-btn color="primary" :label="t('nativeProcesses.createSignal')" :disable="!newSignalName.trim()" @click="createSignal" />
                            <q-btn outline color="primary" :label="t('common.cancel')" @click="newSignalName = null" />
                          </div>
                        </template>
                      </template>
                    </template>
                    <template v-if="selected.multi_instance && graph.schema_version === 'galaris.bpmn/v2'">
                      <q-select :model-value="selected.multi_instance.output?.array_variable || null" :options="outputArrayOptions"
                        outlined emit-value map-options clearable :readonly="!editable" :label="t('nativeProcesses.multiInstance.outputArray')"
                        @update:model-value="setOutputArray" />
                      <q-select v-if="selected.multi_instance.output" :model-value="selected.multi_instance.output.item_variable || null"
                        :options="outputItemOptions" outlined emit-value map-options :readonly="!editable"
                        :label="t('nativeProcesses.multiInstance.outputItem')"
                        :hint="t(selected.body ? 'nativeProcesses.multiInstance.subprocessOutputHint' : 'nativeProcesses.multiInstance.outputHint')"
                        @update:model-value="setOutputItem" />
                    </template>
                    <q-input v-if="selected.kind === 'while'" :model-value="configString('condition')" outlined :readonly="!editable" :label="t('nativeProcesses.whileCondition')" @update:model-value="setConfig('condition', String($event ?? ''))" />
                    <ProcessCallSelect v-if="settingsOpen && selected.kind === 'call' && canChooseCallTarget" :key="`${selected.id}-target`"
                      :outputs="callOutputs"
                      :target-code="callTargetCode" :readonly="!editable || graph.schema_version !== 'galaris.bpmn/v2'"
                      :legacy="selected.config.direct_call !== true" @select="setCallTarget" />
                    <q-input v-else-if="selected.kind === 'call' && !canChooseCallTarget" :model-value="selected.called_element?.name"
                      outlined readonly :label="t('nativeProcesses.callTarget.label')" />
                    <q-toggle v-if="selected.kind === 'multiple_boundary'" :model-value="selected.cancel_activity !== false" :disable="!editable"
                      :label="t('nativeProcesses.interruptActivity')" @update:model-value="setCancelActivity" />
                    <template v-if="selected.kind === 'timer' || selected.kind === 'timer_boundary' || selected.start_event === 'timer'">
                      <q-select :model-value="timerMode" :options="timerOptions" outlined emit-value map-options :readonly="!editable" :label="t('nativeProcesses.wait.mode')" @update:model-value="setTimerMode" />
                      <q-input v-if="timerMode === 'delay_seconds'" :model-value="configString('delay_seconds')" type="number" min="1" max="31536000" step="1" outlined :readonly="!editable" :label="t('nativeProcesses.wait.delay_seconds')" @update:model-value="setConfig('delay_seconds', $event == null || $event === '' ? null : Number($event))" />
                      <q-input v-else-if="timerMode === 'at'" :model-value="configString('at')" placeholder="2026-12-01T09:00:00+01:00" outlined :readonly="!editable" :label="t('nativeProcesses.wait.at')" @update:model-value="setConfig('at', String($event ?? ''))" />
                      <q-input v-else-if="timerMode === 'time_duration' || timerMode === 'time_cycle'" :model-value="configString(timerMode)"
                        :placeholder="timerMode === 'time_cycle' ? 'R3/PT1H' : 'P1DT2H'" outlined :readonly="!editable"
                        :label="t('nativeProcesses.wait.' + timerMode)" @update:model-value="setConfig(timerMode, String($event ?? '').trim())" />
                      <template v-else-if="timerMode === 'timer_expression'">
                        <q-select :model-value="timerExpression.mode" :options="timerExpressionModes" outlined emit-value map-options
                          :readonly="!editable" :label="t('nativeProcesses.wait.expressionResult')" @update:model-value="setTimerExpressionMode" />
                        <q-input :model-value="timerExpression.expression" outlined type="textarea" rows="2" maxlength="4096" :readonly="!editable"
                          :label="t('nativeProcesses.wait.timer_expression')" @update:model-value="setTimerExpressionText" />
                      </template>
                      <q-select v-else :model-value="configString('date_variable') || null" :options="dateInputOptions" outlined emit-value map-options :readonly="!editable" :label="t('nativeProcesses.wait.date_variable')" @update:model-value="setConfig('date_variable', $event)" />
                      <q-toggle v-if="selected.start_event === 'timer' && !rootTimerStart" :model-value="selected.start_interrupting !== false" :disable="!editable"
                        :label="t('nativeProcesses.interruptScope')" @update:model-value="setStartInterrupting" />
                      <q-toggle v-if="selected.kind === 'timer_boundary'" :model-value="selected.cancel_activity !== false" :disable="!editable"
                        :label="t('nativeProcesses.interruptActivity')" @update:model-value="setCancelActivity" />
                    </template>
                    <q-input v-if="selected.link_event" :key="selected.id" :model-value="drafts[selected.id + ':link_name'] ?? selected.link_event.name"
                      outlined :readonly="!editable || !canRenameLink(localGraph, selected)" :label="t('nativeProcesses.linkName')"
                      hide-bottom-space :error="invalidDrafts[selected.id + ':link_name']" :error-message="t('nativeProcesses.invalidLinkName')" @update:model-value="setLinkName" />
                    <q-input v-if="selected.signal_data" :model-value="selected.signal_data.variable" outlined readonly :label="t('nativeProcesses.signalPayloadVariable')" />
                    <q-toggle v-if="selected.start_event === 'signal' && bodyPath.length" :model-value="selected.start_interrupting !== false" :disable="!editable"
                      :label="t('nativeProcesses.interruptScope')" @update:model-value="setStartInterrupting" />
                    <q-toggle v-if="selected.kind === 'signal_boundary'" :model-value="selected.cancel_activity !== false" :disable="!editable"
                      :label="t('nativeProcesses.interruptActivity')" @update:model-value="setCancelActivity" />
                    <template v-if="selected.kind === 'event_wait' || selected.message">
                      <q-input v-if="selected.message" :model-value="selected.message.name || selected.message.reference.id" outlined readonly
                        :label="t('nativeProcesses.wait.message')" />
                      <q-input v-else :model-value="configString('event_name')" outlined :readonly="!editable" :label="t('nativeProcesses.wait.eventName')" @update:model-value="setConfig('event_name', String($event ?? ''))" />
                      <q-input v-if="selected.message_data" :model-value="selected.message_data.variable" outlined readonly
                        :label="t('nativeProcesses.wait.payloadVariable')" />
                      <q-toggle v-if="selected.start_event === 'message' && bodyPath.length" :model-value="selected.start_interrupting !== false" :disable="!editable"
                        :label="t('nativeProcesses.interruptScope')" @update:model-value="setStartInterrupting" />
                      <q-toggle v-if="selected.kind === 'message_boundary'" :model-value="selected.cancel_activity !== false" :disable="!editable"
                        :label="t('nativeProcesses.interruptActivity')" @update:model-value="setCancelActivity" />
                      <q-select v-if="!selected.instantiate && selected.start_event !== 'message' && selected.end_event !== 'message'" :model-value="configString('correlation_variable') || null" :options="textInputOptions" outlined emit-value map-options :readonly="!editable" :label="t('nativeProcesses.wait.correlationVariable')" @update:model-value="setConfig('correlation_variable', $event)" />
                    </template>
                    <q-input v-if="selected.kind === 'error_boundary' || selected.start_event === 'error' || selected.end_event === 'error'" :model-value="configString('error_code')" outlined :readonly="!editable"
                      :label="t(selected.end_event === 'error' ? 'nativeProcesses.errorEndCode' : 'nativeProcesses.wait.errorCode')"
                      @update:model-value="setConfig('error_code', String($event ?? '').trim() || null)" />
                    <template v-if="selected.escalation_event">
                      <q-input :model-value="selected.escalation_event.escalation?.code ?? ''" outlined :readonly="!editable"
                        :label="t('nativeProcesses.escalationCode')"
                        :hint="selected.kind === 'escalation_boundary' || selected.start_event === 'escalation' ? t('nativeProcesses.escalationCodeHint') : undefined"
                        @update:model-value="setEscalationCode" />
                      <q-input v-if="selected.escalation_data?.variable" :model-value="selected.escalation_data.transformation
                        ? selected.escalation_data.transformation.properties.map(property => property.variable).join(', ')
                        : selected.escalation_data.variable" outlined readonly :label="t('nativeProcesses.escalationPayloadVariables')" />
                      <q-toggle v-if="selected.kind === 'escalation_boundary'" :model-value="selected.cancel_activity !== false" :disable="!editable"
                        :label="t('nativeProcesses.interruptActivity')" @update:model-value="setCancelActivity" />
                      <q-toggle v-if="selected.start_event === 'escalation'" :model-value="selected.start_interrupting !== false" :disable="!editable"
                        :label="t('nativeProcesses.interruptScope')" @update:model-value="setStartInterrupting" />
                    </template>
                    <template v-if="selected.compensation_event && (selected.kind === 'compensation_throw' || selected.end_event === 'compensation')">
                      <q-select :model-value="selected.compensation_event.activity ?? ''" :options="compensationActivities" emit-value map-options
                        outlined :readonly="!editable" :label="t('nativeProcesses.compensation.activity')" @update:model-value="setCompensationActivity" />
                      <q-toggle :model-value="selected.compensation_event.wait_for_completion !== false" :disable="!editable"
                        :label="t('nativeProcesses.compensation.wait')" @update:model-value="setCompensationWait" />
                    </template>
                    <CodeEditor v-if="selected.kind === 'code' || selected.kind === 'if' && currentMode === 'code'" :key="`${selected.id}-code`" :model-value="configString('code')" language="python" :readonly="!editable" :label="t('nativeProcesses.pythonCode')" @update:model-value="setConfig('code', $event)" />
                    <q-input v-if="selected.kind === 'tool_call'" :model-value="configString('tool')" outlined :readonly="!editable" :label="t('nativeProcesses.tool')" @update:model-value="setConfig('tool', String($event ?? ''))" />
                    <CodeEditor v-if="selected.kind === 'tool_call' && localGraph.schema_version === 'galaris.bpmn/v2'" :key="`${selected.id}-arguments`" :model-value="configJson('tool_arguments')" language="json" :readonly="!editable" :label="t('nativeProcesses.toolArguments')" @update:model-value="setConfigJson('tool_arguments', $event)" />
                    <template v-if="selected.kind === 'rest'">
                      <q-input :model-value="configString('service_code')" outlined :readonly="!editable" :label="t('nativeProcesses.restTool')" @update:model-value="setConfig('service_code', String($event ?? ''))" />
                      <CodeEditor :key="`${selected.id}-request`" :model-value="configJson('request')" language="json" :readonly="!editable" :label="t('nativeProcesses.restRequest')" @update:model-value="setConfigJson('request', $event)" />
                    </template>
                    <q-btn outline color="primary" v-if="selected.body" icon="open_in_new"
                      :label="t(selected.kind === 'subprocess' ? 'nativeProcesses.openSubprocess' : 'nativeProcesses.openBody')" @click="openBody" />
                    <CodeEditor v-if="(selected.kind === 'tool_call' || selected.kind === 'program') && localGraph.schema_version === 'galaris.bpmn/v1'" :key="`${selected.id}-input`" :model-value="configJson('input')" language="json" :readonly="!editable" :label="t('nativeProcesses.toolArguments')" @update:model-value="setConfigJson('input', $event)" />
                    <template v-if="['tool_call', 'rest', 'program'].includes(selected.kind) && localGraph.schema_version === 'galaris.bpmn/v2'">
                      <CodeEditor :key="`${selected.id}-mapping`" :model-value="configJson('input_mapping')" language="json" :readonly="!editable" :label="t('nativeProcesses.variables.mapping')" @update:model-value="setConfigJson('input_mapping', $event)" />
                      <template v-if="selected.kind === 'tool_call' || selected.kind === 'rest'">
                        <CodeEditor :key="`${selected.id}-external`" :model-value="configJson('external_output')" language="json" :readonly="!editable" :label="t('nativeProcesses.variables.externalOutput')" @update:model-value="setConfigJson('external_output', $event)" />
                        <q-checkbox :model-value="selected.config.external_output_typed === true" :disable="!editable" :label="t('nativeProcesses.variables.externalTyped')" @update:model-value="setConfig('external_output_typed', Boolean($event))" />
                      </template>
                      <template v-for="phase in ['preprocess', 'postprocess'] as const" :key="`${selected.id}-${phase}`">
                        <q-checkbox :model-value="selected.config[phase] !== undefined" :disable="!editable" :label="t(`nativeProcesses.${phase}`)" @update:model-value="toggleScript(phase, Boolean($event))" />
                        <CodeEditor v-if="selected.config[phase] !== undefined" :model-value="configString(phase)" language="python" :readonly="!editable" :label="t(`nativeProcesses.${phase}`)" @update:model-value="setConfig(phase, $event)" />
                      </template>
                    </template>
                    <template v-if="selected.synchronization">
                      <q-select :model-value="synchronizationMode" :options="synchronizationModes"
                        outlined dense emit-value map-options :readonly="!editable"
                        :label="t('nativeProcesses.synchronization.waitFor')" @update:model-value="setSynchronizationMode" />
                      <q-select v-if="synchronizationMode === 'minimum'" :model-value="synchronizationThreshold"
                        :options="synchronizationMinimums" outlined dense :readonly="!editable"
                        :label="t(selected.synchronization.mode === 'minimum' ? 'nativeProcesses.synchronization.count' : 'nativeProcesses.synchronization.predecessorCount')"
                        hide-bottom-space :error="synchronizationThreshold > synchronizationInputs"
                        :error-message="t('nativeProcesses.synchronization.minimumInvalid', { count: synchronizationInputs })"
                        @update:model-value="setSynchronizationMinimum" />
                      <div v-if="synchronizationInputs < (selected.synchronization.mode === 'predecessors' ? 1 : 2) || outgoing.length !== 1" class="text-caption">
                        {{ t(selected.synchronization.mode === 'predecessors' ? 'nativeProcesses.synchronization.predecessorConnections' : 'nativeProcesses.synchronization.connections') }}
                      </div>
                    </template>
                    <template v-else-if="caseWhenOutputs(selected)">
                      <div v-for="({ id, flow }, index) in selectedCases" :key="id" class="process-dialog-fields">
                        <div class="row items-center no-wrap">
                          <span class="col">{{ t('nativeProcesses.caseWhen.when', { number: index + 1 }) }}</span>
                          <q-btn v-if="editable && selectedCases.length > 1" flat round dense color="primary" icon="keyboard_arrow_up"
                            :disable="index === 0" :aria-label="t('nativeProcesses.xor.moveEarlier', { target: t('nativeProcesses.caseWhen.when', { number: index + 1 }) })"
                            @click="moveCase(index, -1)" />
                          <q-btn v-if="editable && selectedCases.length > 1" flat round dense color="primary" icon="keyboard_arrow_down"
                            :disable="index === selectedCases.length - 1" :aria-label="t('nativeProcesses.xor.moveLater', { target: t('nativeProcesses.caseWhen.when', { number: index + 1 }) })"
                            @click="moveCase(index, 1)" />
                          <q-btn v-if="editable && !flow && selectedCases.length > 1" flat round dense color="negative" icon="delete_outline"
                            :aria-label="t('nativeProcesses.caseWhen.remove', { number: index + 1 })" @click="removeCase(id)" />
                        </div>
                        <q-input v-if="flow" :model-value="flow.condition ?? ''" outlined dense :readonly="!editable"
                          :label="t(currentMode === 'llm' ? 'nativeProcesses.caseCriterion' : 'nativeProcesses.caseCondition', { target: flowDestination(flow.target) })"
                          @update:model-value="setFlowCondition(id, $event)" />
                        <div v-else class="text-caption">{{ t('nativeProcesses.caseWhen.unconnected') }}</div>
                      </div>
                      <div class="process-dialog-actions-row justify-between">
                        <div>
                          <span class="text-weight-medium">{{ t('nativeProcesses.caseWhen.else') }}</span>
                          <div class="text-caption">{{ caseFallback ? flowDestination(caseFallback.target) : t('nativeProcesses.caseWhen.unconnected') }}</div>
                        </div>
                        <q-btn v-if="editable" outline color="primary" icon="add" :label="t('nativeProcesses.caseWhen.add')"
                          @click="addCase" />
                      </div>
                    </template>
                    <template v-else-if="selectedGateway || selectedActivityFlows">
                      <q-toggle v-if="selected.exclusive_gateway" :model-value="!!selected.exclusive_gateway.marker_visible" :disable="!editable"
                        :label="t('nativeProcesses.xor.marker')" @update:model-value="setGatewayMarker" />
                      <q-input v-if="selected.complex_gateway" :model-value="selected.complex_gateway.activation?.expression ?? ''"
                        outlined dense autogrow type="textarea" :readonly="!editable"
                        :label="t('nativeProcesses.complexActivation')" :hint="t('nativeProcesses.complexActivationHint')"
                        @update:model-value="setComplexActivation" />
                      <q-select v-if="outgoing.length" :model-value="selectedDefaultFlow ?? null" :options="gatewayFlowOptions"
                        outlined emit-value map-options clearable :readonly="!editable"
                        :label="t('nativeProcesses.xor.defaultFlow')" @update:model-value="setDefaultFlow" />
                      <div v-for="(flow, index) in orderedGatewayConditions" :key="flow.id" class="process-dialog-fields">
                        <div v-if="selectedGateway" class="row items-center no-wrap">
                          <span class="col text-caption">{{ flowDestination(flow.target) }}</span>
                          <q-btn v-if="editable && selected.exclusive_gateway && orderedGatewayConditions.length > 1" flat round dense color="primary"
                            icon="keyboard_arrow_up" :disable="index === 0"
                            :aria-label="t('nativeProcesses.xor.moveEarlier', { target: flowDestination(flow.target) })"
                            @click="moveGatewayCondition(index, -1)" />
                          <q-btn v-if="editable && selected.exclusive_gateway && orderedGatewayConditions.length > 1" flat round dense color="primary"
                            icon="keyboard_arrow_down" :disable="index === orderedGatewayConditions.length - 1"
                            :aria-label="t('nativeProcesses.xor.moveLater', { target: flowDestination(flow.target) })"
                            @click="moveGatewayCondition(index, 1)" />
                        </div>
                        <q-input :model-value="flow.condition ?? ''" outlined :readonly="!editable"
                          :label="selectedGateway ? t('nativeProcesses.xor.condition') : t('nativeProcesses.xor.conditionFor', { target: flowDestination(flow.target) })"
                          @update:model-value="setFlowCondition(flow.id, $event)" />
                      </div>
                    </template>
                    <template v-else-if="selected.kind === 'if' && !selected.config.mode">
                      <div v-for="flow in outgoing" :key="flow.id" class="process-dialog-fields">
                        <div class="text-caption">{{ flow.target }}</div><q-input :model-value="flow.condition ?? ''" outlined :readonly="!editable" :label="t('nativeProcesses.condition')" @update:model-value="setFlowCondition(flow.id, $event)" />
                      </div>
                    </template>
                  </template>
                  <template v-if="flowSelected">
                    <q-select :model-value="flowSelected.source" :options="flowSourceOptions" emit-value map-options outlined :readonly="!editable || !!caseWhenOutputs(flowSource) || !!flowSelected.loop_return || !!flowSelected.foreach_branch || !!flowSelected.compensation_association" :label="t('nativeProcesses.flowSource')" @update:model-value="setFlowEndpoint('source', $event)" />
                    <q-select :model-value="flowSelected.target" :options="flowTargetOptions" emit-value map-options outlined :readonly="!editable || !!flowSelected.loop_return || !!flowSelected.compensation_association" :label="t('nativeProcesses.flowTarget')" @update:model-value="setFlowEndpoint('target', $event)" />
                    <q-input v-if="localGraph.token_semantics === 'bpmn' && flowTarget?.kind === 'call' && flowTarget.config.direct_call !== true"
                      :model-value="flowSelected.called_start_event_id ?? ''" outlined :readonly="!editable"
                      :label="t('nativeProcesses.calledStartEvent')" @update:model-value="setCalledStartEvent" />
                    <template v-if="flowSelected.loop_return">
                      <q-input :model-value="flowSelected.loop_return.amount" :readonly="!editable" type="number" min="0" step="1" outlined
                        :label="t('nativeProcesses.loopReturn.duration')" :hint="t('nativeProcesses.loopReturn.immediate')"
                        @update:model-value="setLoopReturn({ amount: Number($event ?? 0) })" />
                      <q-select :model-value="flowSelected.loop_return.unit" :options="loopPauseOptions" emit-value map-options outlined :readonly="!editable"
                        :label="t('nativeProcesses.loopReturn.unit')" @update:model-value="setLoopReturn({ unit: $event })" />
                    </template>
                    <q-input v-if="flowConditionEditable"
                      :model-value="flowSelected.condition ?? ''" outlined :readonly="!editable"
                      :label="t(formalFlowCondition ? 'nativeProcesses.xor.condition' : 'nativeProcesses.condition')"
                      @update:model-value="setFlowCondition(flowSelected.id, $event)" />
                  </template>
              <template v-if="editable && (canRestoreSelectedLink || canRemoveSelectedNode || (flowSelected && (flowSelected.waypoints || !flowSelected.compensation_association)))" #actions>
                <q-btn v-if="canRestoreSelectedLink" outline color="primary" icon="trending_flat" :label="t('nativeProcesses.restoreLinkFlow')" @click="restoreSelectedLink" />
                <q-btn v-if="selected && canRemoveSelectedNode" color="negative" icon="delete_outline" :label="t('nativeProcesses.removeNode')" @click="removeNode(selected.id)" />
                <q-btn v-if="flowSelected?.waypoints" outline color="primary" icon="alt_route"
                  :label="t('nativeProcesses.resetFlowRoute')" @click="resetFlowRoute" />
                <q-btn v-if="flowSelected && !flowSelected.compensation_association" color="negative" icon="delete_outline" :label="t('nativeProcesses.removeFlow')" @click="removeFlow(flowSelected.id)" />
              </template>
            </ProcessSettingsDialog>
          </div>
        </div>
        <ProcessActors v-if="hasDiagram" :model-value="graph.actors ?? []" :used="usedActors" :readonly="!editable"
          :agents="agents" :humans="humans" :humans-loading="humansLoading" :humans-error="humansError"
          @update:model-value="graph = { ...graph, actors: $event }" @reload-humans="loadHumans" />
        <q-card v-if="hasDiagram && graph.schema_version === 'galaris.bpmn/v2'" flat bordered>
          <q-card-section>
            <div class="text-subtitle2 q-mb-sm">{{ t('nativeProcesses.variables.processBoundary') }}</div>
            <ProcessVariableBindings :inputs="processInputs(graph)" :outputs="processOutputs(graph)" :variables="graph.variables ?? []" readonly />
            <q-separator class="q-my-md" />
            <ProcessVariableDeclarations :key="`${definition?.code ?? 'new'}:${definition?.revision ?? 0}`" :model-value="sharedVariables" :readonly="!editable"
              :draft-values="declarationDrafts.process" @update:draft-values="declarationDrafts.process = $event"
              :label="t('nativeProcesses.variables.title')" @update:model-value="setVariables"
              @validity="invalidDrafts.process = !$event">
              <template #usage="{ variable }">
                <ProcessVariableUsage :graph="graph" :name="variable.name" :readonly="!editable" @update:graph="setBindingsGraph" />
              </template>
            </ProcessVariableDeclarations>
            <p class="text-caption q-mb-none">{{ t('nativeProcesses.variables.sharedHint') }}</p>
          </q-card-section>
        </q-card>
        <template v-if="definition">
          <q-expansion-item :label="t('nativeProcesses.history')" icon="history" @show="loadHistory()">
            <q-banner v-if="historyError" role="alert">
              {{ t('nativeProcesses.error') }}
              <template #action><q-btn color="primary" outline :label="t('nativeProcesses.retry')" @click="loadHistory(historyRequest.page, historyRequest.rowsPerPage)" /></template>
            </q-banner>
            <div class="history-workspace">
            <q-table class="history-list" bordered flat wrap-cells hide-header :rows="history?.items ?? []" :columns="historyColumns" row-key="revision"
              :aria-label="t('nativeProcesses.history')" :loading="historyLoading" v-model:pagination="historyPagination"
              :rows-per-page-options="[10, 20, 50, 100, 500]" :rows-per-page-label="t('nativeProcesses.historyPageSize')"
              :pagination-label="(first, last, total) => t('nativeProcesses.historyRange', { first, last, total })"
              :no-data-label="t('nativeProcesses.historyEmpty')" @request="requestHistoryPage">
              <template #body-cell-revision="scope">
                <q-td :props="scope" class="history-revision-cell" :class="{ 'history-revision-selected': selectedRevision === scope.row.revision }">
                  <q-item clickable class="q-px-sm" role="button" :aria-label="formatRevisionDate(scope.row.created_at)" :aria-pressed="selectedRevision === scope.row.revision" :active="selectedRevision === scope.row.revision" @click="viewRevision(scope.row.revision)">
                    <q-item-section>
                      <q-item-label>{{ formatRevisionDate(scope.row.created_at) }}</q-item-label>
                    </q-item-section>
                    <q-item-section side>
                      <div class="row q-gutter-sm no-wrap">
                        <q-btn flat v-if="canWrite && scope.row.revision !== definition.revision" round dense color="primary" icon="restore" :aria-label="t('nativeProcesses.restore')" :disable="saving || deletingRevision" @click.stop="requestRevisionAction('restore', scope.row)" @keydown.stop @keyup.stop>
                          <q-tooltip>{{ t('nativeProcesses.restore') }}</q-tooltip>
                        </q-btn>
                        <q-btn v-if="canWrite && scope.row.revision !== definition.revision" outline round dense color="negative" icon="delete_outline" :aria-label="t('nativeProcesses.deleteRevision')" :disable="saving || deletingRevision" @click.stop="requestRevisionAction('delete', scope.row)" @keydown.stop @keyup.stop>
                          <q-tooltip>{{ t('nativeProcesses.deleteRevision') }}</q-tooltip>
                        </q-btn>
                      </div>
                    </q-item-section>
                  </q-item>
                </q-td>
              </template>
            </q-table>
            <section class="history-comparison" :aria-label="t('nativeProcesses.historyComparison')" :aria-busy="revisionLoading">
              <div v-if="revisionLoading" class="history-state"><q-spinner color="primary" size="32px" /></div>
              <q-banner v-else-if="revisionError" role="alert">
                {{ t('nativeProcesses.error') }}
                <template #action><q-btn color="primary" outline :label="t('nativeProcesses.retry')" @click="selectedRevision !== null && viewRevision(selectedRevision)" /></template>
              </q-banner>
              <div v-else-if="pastRevision">
                <BpmnCanvas v-if="pastRevision.graph" :key="`${pastRevision.revision}-saved`" :model-value="pastRevision.graph"
                  readonly :show-guide="false" :agents="agents" :humans="humans" />
                <BpmnCanvas v-else-if="revisionDiagram" :key="pastRevision.revision" :model-value="revisionDiagram"
                  readonly auto-fit :show-guide="false" structure-only />
                <q-banner v-if="!pastRevision.graph">
                  {{ t('nativeProcesses.historicalBpmn') }}
                  <template #action>
                    <q-btn outline color="primary" icon="download" :label="t('nativeProcesses.downloadBpmn')"
                      @click="downloadBpmn(pastRevision.xml, `${definition.title}-${pastRevision.revision}`)" />
                  </template>
                </q-banner>
              </div>
              <div v-else class="history-state text-body2">{{ t('nativeProcesses.historySelect') }}</div>
            </section>
            </div>
          </q-expansion-item>
          <NativeRunsTable :code="definition.code" />
        </template>
      </template>
    </div>
      <aside v-if="chatStarted && chatAvailable" v-show="chatOpen && !$q.screen.lt.md" class="process-editor-chat">
        <Teleport :to="mobileChatHost ?? 'body'" :disabled="!$q.screen.lt.md || !mobileChatHost">
          <AgentConversationPanel :object-uri="definition?.code ? 'galaris://processes/' + definition.code : null" :context-text="() => JSON.stringify(captureProcessContext())" :visible="chatOpen" :in-dialog="$q.screen.lt.md"
            @close="chatOpen = false" @open-document="openChatDocument">
            <template #context>
              <div class="process-chat-context q-px-sm q-py-xs text-caption">
                <div>{{ t('nativeProcesses.chatContext') }}</div>
                <div v-if="selected">{{ t('nativeProcesses.chatNode', { node: selected.title || t(nodeKindLabelKey(selected)) }) }}</div>
                <div v-else-if="flowSelected">{{ t('nativeProcesses.chatFlow', { source: flowSelected.source, target: flowSelected.target }) }}</div>
              </div>
            </template>
          </AgentConversationPanel>
        </Teleport>
      </aside>
    </div>
    <q-dialog v-if="chatAvailable && $q.screen.lt.md" v-model="chatOpen" :aria-label="t('chat.documentPanel.title')">
      <q-card class="process-mobile-chat galaris-dialog-card">
        <div ref="mobileChatHost" class="process-mobile-chat-host galaris-dialog-body" />
        <q-card-actions align="right" class="galaris-dialog-actions">
          <ProcessDialogClose @close="chatOpen = false" />
        </q-card-actions>
      </q-card>
    </q-dialog>
    <ProcessCompletionRulesDialog v-if="complexRulesOpen" v-model="complexRulesOpen" :notification="selectedComplex"
      :declarations="signalDefinitions" :escalations="escalationDefinitions"
      :namespace="definition?.target_namespace || bpmnTargetNamespace" @apply="applyComplexRules" />
    <ProcessSimulationDialog v-if="simulationDraft" :graph="simulationDraft.graph" :definition="simulationDraft.definition"
      :agent-id="launcherAgentId" :process-title="title"
      @close="simulationDraft = null" />
    <ProcessRegressionDialog v-if="regressionOpen && validatedDraft?.source === graph" :graph="validatedDraft.graph"
      :definition="validatedDraft.definition" @close="regressionOpen = false" @finished="testFailures = $event" />
  </div>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import { isAxiosError } from 'axios'
import { useI18n } from 'vue-i18n'
import { useRouter } from 'vue-router'
import { useQuasar, type QTableColumn } from 'quasar'
import { usePrivilegeStore } from '@/core/authorize'
import { processSimulationEditPrivilege, processSimulationReadPrivilege } from '@/core/util/composition/processSimulationLab'
import { navigationIcon } from '@/core/navigation'
import { AgentConversationPanel, CodeEditor, conversationPanel, documentResourceHref, PageHeader, PersonAvatar, processEditorDiagramLimit, RichTextEditor, saveBlobAsResource, showConfirmationDialog, type ProcessEditorContext } from '@/core/util'
import { AgentAvatar } from '@/app/agent'
import { OwnerSelect, ownerKey, ResourceSharingPanel, type OwnerOption, type SharingDraft, type SharingState as DocumentSharing, type SharingUpdate as DocumentSharingLevelUpdate } from '@/app/share'
import BpmnCanvas from './BpmnCanvas.vue'
import { savedBpmnDiagram } from '../savedBpmnDiagram'
import NativeRunsTable from './NativeRunsTable.vue'
import ProcessSharingDraft from './ProcessSharingDraft.vue'
import ProcessVariableDeclarations from './ProcessVariableDeclarations.vue'
import ProcessVariableBindings from './ProcessVariableBindings.vue'
import ProcessVariableUsage from './ProcessVariableUsage.vue'
import { allowsNodeVariableDirection, isInstanceCountVariable, processInputs, processOutputs, updateProcessVariables, variableConsumers, withVariableBindings, type VariableDirection } from '../variableBindings'
import ProcessAiDecision from './ProcessAiDecision.vue'
import ProcessCallSelect from './ProcessCallSelect.vue'
import ProcessActors from './ProcessActors.vue'
import ProcessSettingsDialog from './ProcessSettingsDialog.vue'
import ProcessDialogClose from './ProcessDialogClose.vue'
import ProcessCompletionRulesDialog from './ProcessCompletionRulesDialog.vue'
import ProcessSimulationDialog from './ProcessSimulationDialog.vue'
import ProcessRegressionDialog from './ProcessRegressionDialog.vue'
import { persistLayout, processingMode, canAssignActivityActor, assignActivityActor, defaultDecisionCode, defaultTaskCode, nodeKindLabelKey, subprocessBody, createActivity, boundaryKinds, conditionalGateway, defaultSequenceFlow, hasActivityFlows, normalOutgoing, canRemoveNode, retargetFlow, canRenameLink, renameLink, canRestoreLinkFlow, restoreLinkFlow, isSignalEvent, isThrowingLink, eventSubprocessStart, completionNotification, canCatchDefaultCompletionSignal, hasInvalidCompletionSignal, signalChoiceKey, signalChoices, configureSynchronization,
  collapseBranchWaits, expandBranchWaits, waitKinds, caseWhenOutputs, setCaseWhenOutputs, addCaseWhenOutput, hasErrorBoundary,
  automaticActivity, nodeActorKey, processActors, relativeActors, scopedProcessActors, unifyProcessActors } from '../graphEditing'
import { bpmnTargetNamespace, emptyGraph, nativeProcessService as service, type BpmnComplexCompletion, type BpmnFlow, type BpmnGraph, type BpmnNode, type BpmnSignalDefinition, type DefinitionDiagnostic, type DefinitionRevisionContext, type LoopPauseUnit, type LoopReturn, type NativeDefinition, type ProcessCallImpact, type ProcessHistory, type ProcessAgentOption, type ProcessVariable } from '../services/nativeProcessService'
const props = withDefaults(defineProps<{ code?: string | null }>(), { code: null })
const { t, locale } = useI18n(), router = useRouter(), $q = useQuasar(), privileges = usePrivilegeStore()
const definition = shallowRef<NativeDefinition | null>(null), graph = shallowRef(emptyGraph()), title = ref('')
const hasDiagram = computed(() => definition.value?.graph !== null)
const savedDiagram = computed(() => definition.value?.graph === null ? savedBpmnDiagram(definition.value.xml) : null)
const description = ref('')
const agents = ref<ProcessAgentOption[]>([]), launcherAgentId = ref<number | null>(null)
const ownerOptions = ref<OwnerOption[]>([]), ownerSelection = ref('')
const ownerOptionsLoading = ref(false)
let ownerOptionsGeneration = 0
const ownerDirectoryAllowed = computed(() => privileges.loaded && (privileges.hasPrivilege('PROCESS_EDIT') || privileges.hasPrivilege('PROCESS_ADMIN')))
const owner = computed<'user' | 'agent'>(() => ownerSelection.value.startsWith('agent:') ? 'agent' : 'user')
const ownerId = computed(() => Number(ownerSelection.value.split(':')[1]) || undefined)
const humans = ref<{ id: number; label: string }[]>([])
const sharingDraft = ref<SharingDraft>({ level: 'private', can_write: false, grants: [] })
const sharingPending = ref(false)
const humansLoading = ref(false), humansError = ref(false)
let humansRequest: AbortController | null = null
const loading = ref(true), saving = ref(false), archiving = ref(false), error = ref('')
const validating = ref(false)
const simulationDraft = shallowRef<{ graph: BpmnGraph; definition?: DefinitionRevisionContext } | null>(null)
const validatedDraft = shallowRef<{ source: BpmnGraph; graph: BpmnGraph; definition: DefinitionRevisionContext } | null>(null)
const regressionOpen = ref(false), testFailures = ref(0)
const labPrivileges = usePrivilegeStore()
const canRunTests = computed(() => graph.value.schema_version === 'galaris.bpmn/v2'
  && labPrivileges.hasAnyPrivilege([processSimulationReadPrivilege, processSimulationEditPrivilege])
  && labPrivileges.hasAnyPrivilege(['PROCESS_READ', 'PROCESS_ADMIN']))
const retryAction = shallowRef<(() => Promise<void>) | null>(null)
const validationIssues = ref<DefinitionDiagnostic[]>([])
const chatOpen = ref(false), chatStarted = ref(false)
const mobileChatHost = ref<HTMLElement | null>(null)
const chatAvailable = computed(() => Boolean(conversationPanel) && privileges.hasPrivilege('CHAT_ACCESS')
  && !loading.value && (!props.code || definition.value?.code === props.code))
function toggleChat(): void {
  chatStarted.value = true
  chatOpen.value = !chatOpen.value
}
function openChatDocument(id: string): void {
  window.open(router.resolve(documentResourceHref(id)).href, '_blank', 'noopener')
}
let archiveDialog: ReturnType<typeof showConfirmationDialog> | null = null
let revisionDialog: ReturnType<typeof showConfirmationDialog> | null = null
let impactDialog: ReturnType<typeof showConfirmationDialog> | null = null
const deletingRevision = ref(false)
const selectedNode = ref<string | null>(null), selectedFlow = ref<string | null>(null), bodyPath = ref<string[]>([])
const settingsOpen = ref(false)
const history = ref<ProcessHistory | null>(null)
const historyPagination = ref({ page: 1, rowsPerPage: 50, rowsNumber: 0 })
const historyLoading = ref(false), historyError = ref(false)
let historyGeneration = 0, historyRequest = { page: 1, rowsPerPage: 50 }
const historyColumns = computed<QTableColumn[]>(() => [
  { name: 'revision', label: t('nativeProcesses.historyRevision'), field: 'revision', align: 'left', format: value => t('nativeProcesses.revision', { revision: value }) },
])
const pastRevision = shallowRef<{ revision: number; graph: BpmnGraph | null; xml: string } | null>(null)
const revisionDiagram = computed(() => pastRevision.value?.graph === null ? savedBpmnDiagram(pastRevision.value.xml) : null)
const selectedRevision = ref<number | null>(null), revisionLoading = ref(false), revisionError = ref(false)
const invalidDrafts = ref<Record<string, boolean>>({})
const drafts = ref<Record<string, string>>({})
const inactiveFields = new Map<string, { value: unknown; invalid?: boolean }>()
const declarationDrafts = ref<Record<string, Record<number, string>>>({})
let generation = 0, revisionGeneration = 0
const canWrite = computed(() => (privileges.hasPrivilege('PROCESS_EDIT') || privileges.hasPrivilege('PROCESS_ADMIN')) && (!props.code || Boolean(definition.value?.can_write)))
const editable = computed(() => canWrite.value && hasDiagram.value && definition.value?.declared_executable !== false)
const humanSourceAgentId = computed(() => launcherAgentId.value)
function clearHumans(): void {
  humansRequest?.abort(); humansRequest = null
  humans.value = []; humansLoading.value = false; humansError.value = false
}
async function loadHumans(): Promise<void> {
  const agentId = humanSourceAgentId.value
  if (!editable.value || loading.value || agentId === null || humansRequest) return
  const request = new AbortController()
  humansRequest = request; humansLoading.value = true; humansError.value = false
  try {
    const options = await service.humans(agentId, request.signal)
    if (humansRequest === request && humanSourceAgentId.value === agentId && editable.value) humans.value = options
  } catch {
    if (humansRequest === request && !request.signal.aborted) { humans.value = []; humansError.value = true }
  } finally {
    if (humansRequest === request) { humansRequest = null; humansLoading.value = false }
  }
}
function atPath(root: BpmnGraph, path: string[]): BpmnGraph { let current = root; for (const key of path) { const body = current.nodes.find(node => node.id === key)?.body; if (!body) break; current = body } return current }
const localGraph = computed<BpmnGraph>({ get: () => scopedProcessActors(graph.value, bodyPath.value), set: value => {
  function replace(root: BpmnGraph, path: string[]): BpmnGraph {
    if (!path.length) return { ...value, actors: root.actors }
    return { ...root, nodes: root.nodes.map(node => node.id === path[0] && node.body ? { ...node, body: replace(node.body, path.slice(1)) } : node) }
  }
  graph.value = replace(graph.value, bodyPath.value)
} })
const flowSelected = computed(() => localGraph.value.flows.find(flow => flow.id === selectedFlow.value))
const selected = computed(() => flowSelected.value?.branch_wait?.node ?? localGraph.value.nodes.find(node => node.id === selectedNode.value))
const showNodeActor = computed(() => {
  const node = selected.value
  return !!node && node.kind !== 'start' && node.kind !== 'end'
    && !(node.kind === 'if' && node.config.ai_mode === 'llm')
    && (node.kind !== 'call' || Boolean(node.global_task)) && !automaticActivity(node)
})
const showNodeVariables = computed(() => {
  const node = selected.value
  if (!node || graph.value.schema_version !== 'galaris.bpmn/v2') return false
  const nested = bodyPath.value.length > 0
  return allowsNodeVariableDirection(node, 'inputs', undefined, nested) || allowsNodeVariableDirection(node, 'outputs', undefined, nested)
})
const canRestoreSelectedLink = computed(() => Boolean(selected.value && canRestoreLinkFlow(localGraph.value, selected.value)))
const canRemoveSelectedNode = computed(() => Boolean(selected.value && !flowSelected.value && canRemoveNode(localGraph.value, selected.value)))
const expandedGraph = computed(() => expandBranchWaits(graph.value))
function limitContextText(value: string, limit: number): string {
  return Array.from(value).slice(0, limit).join('')
}
function captureProcessContext(): ProcessEditorContext {
  const record = definition.value, node = selected.value, scope = localGraph.value
  let diagram = hasDiagram.value ? JSON.stringify(expandedGraph.value) : record?.xml ?? ''
  let format: ProcessEditorContext['diagram_format'] = hasDiagram.value ? 'graph' : 'bpmn_xml'
  if (diagram.length > processEditorDiagramLimit && hasDiagram.value) {
    format = 'scope_summary'
    diagram = JSON.stringify({
      nodes: scope.nodes.map(({ id, kind, title }) => ({ id, kind, title })),
      flows: scope.flows.map(({ id, source, target }) => ({ id, source, target })),
    })
  }
  if (diagram.length > processEditorDiagramLimit) {
    format = 'omitted'
    diagram = ''
  }
  return {
    code: record?.code ?? null,
    revision: record?.revision ?? null,
    title: limitContextText(title.value, 512),
    description: limitContextText(description.value, 2000),
    scope_path: bodyPath.value.slice(0, 32).map(id => limitContextText(id, 256)),
    selected_node_id: node ? limitContextText(node.id, 256) : null,
    selected_node_title: node ? limitContextText(node.title, 512) : null,
    selected_node_kind: node?.kind ?? null,
    selected_flow_id: flowSelected.value ? limitContextText(flowSelected.value.id, 256) : null,
    diagram_format: format,
    diagram,
  }
}
const usedActors = computed(() => {
  const nodes = variableConsumers(expandedGraph.value).map(({ node }) => node)
  const used = new Set(nodes.map(nodeActorKey))
  if (nodes.some(node => node.human_performer || node.global_task?.performer))
    for (const actor of graph.value.actors ?? []) if (actor.kind === 'human') used.add(actor.id)
  return used
})
const enclosingGraph = computed(() => atPath(graph.value, bodyPath.value.slice(0, -1)))
const enclosingActivity = computed(() => enclosingGraph.value.nodes.find(node => node.id === bodyPath.value.at(-1)))
const localPropertyNames = computed(() => {
  const names = new Set<string>()
  const pending = [graph.value]
  while (pending.length) {
    const scope = pending.pop()!
    for (const entry of scope.local_properties ?? []) names.add(entry.binding.variable)
    for (const node of scope.nodes) if (node.body) pending.push(node.body)
  }
  return names
})
const sharedVariables = computed(() => (graph.value.variables ?? []).filter(variable => !localPropertyNames.value.has(variable.name)))
const visibleVariables = computed(() => {
  const local = new Set<string>()
  let scope = graph.value
  for (const id of bodyPath.value) {
    const body = scope.nodes.find(node => node.id === id)?.body
    if (!body) break
    scope = body
    for (const entry of scope.local_properties ?? []) local.add(entry.binding.variable)
  }
  return (graph.value.variables ?? []).filter(variable => !localPropertyNames.value.has(variable.name) || local.has(variable.name))
})
const callOutputs = computed(() => visibleVariables.value.filter(variable => selected.value?.outputs?.includes(variable.name)))
const callTargetCode = computed(() => {
  const node = selected.value
  if (typeof node?.config.process_code === 'string' && node.config.process_code.trim()) return node.config.process_code.trim()
  const reference = node?.called_element
  return reference?.namespace === bpmnTargetNamespace && reference.name.startsWith('Process_')
    ? reference.name.slice('Process_'.length) || null : null
})
const canChooseCallTarget = computed(() => {
  const node = selected.value
  return !node?.call_data && !node?.global_task && (!node?.called_element || callTargetCode.value !== null)
})
function setCallTarget(code: string): void {
  const node = selected.value
  if (!editable.value || node?.kind !== 'call' || !canChooseCallTarget.value || graph.value.schema_version !== 'galaris.bpmn/v2') return
  const config: BpmnNode['config'] = { ...node.config, process_code: code, direct_call: true }
  for (const field of ['input_mapping', 'external_output', 'external_output_typed', 'preprocess', 'postprocess']) delete config[field]
  localGraph.value = { ...localGraph.value,
    nodes: localGraph.value.nodes.map(item => item.id === node.id ? { ...node, config, called_element: undefined } : item),
    flows: localGraph.value.flows.map(flow => flow.target === node.id ? { ...flow, called_start_event_id: undefined } : flow),
  }
}
const defaultCompletionSignal = '@completion'
const selectedCompletion = computed(() => completionNotification(selected.value))
const selectedComplex = computed(() => {
  const notification = selected.value?.multi_instance?.notification
  return notification?.behavior === 'Complex' ? notification : undefined
})
const complexRulesOpen = ref(false)
const defaultSignalAllowed = computed(() => Boolean(selectedCompletion.value || selected.value
  && canCatchDefaultCompletionSignal(localGraph.value, selected.value)))
const invalidDefaultSignal = computed(() => Boolean(selected.value?.completion_signal && !defaultSignalAllowed.value))
const signalReadonly = computed(() => !editable.value || Boolean(selected.value?.signal?.item || selected.value?.signal_data))
const selectedSignal = computed(() => selectedCompletion.value?.signal ?? selected.value?.signal)
const signalSelection = computed(() => selectedSignal.value ? signalChoiceKey(selectedSignal.value.reference)
  : selectedCompletion.value || selected.value?.completion_signal ? defaultCompletionSignal : null)
const signalLabel = computed(() => signalSelection.value === defaultCompletionSignal ? t('nativeProcesses.defaultCompletionSignal')
  : selectedSignal.value?.name || selectedSignal.value?.reference.id)
const signalFieldLabel = computed(() => t(selectedCompletion.value ? 'nativeProcesses.multiInstance.emittedSignal' : 'nativeProcesses.bpmnSignal'))
const newSignalName = ref<string | null>(null)
watch(() => selected.value?.id, () => { newSignalName.value = null; complexRulesOpen.value = false })
const signalDefinitions = computed(() => {
  const signals = new Map<string, BpmnSignalDefinition>()
  function remember(signal: BpmnSignalDefinition): void { signals.set(signalChoiceKey(signal.reference), signal) }
  for (const signal of definition.value?.signal_definitions ?? []) remember(signal)
  for (const { node } of variableConsumers(expandedGraph.value)) {
    if (node.signal) remember(node.signal)
    const notification = node.multi_instance?.notification
    if (notification?.behavior === 'Complex') {
      for (const rule of notification.rules) if (rule.signal) remember(rule.signal)
    } else if (notification?.signal) remember(notification.signal)
  }
  return signals
})
const escalationDefinitions = computed(() => variableConsumers(graph.value).flatMap(({ node }) => {
  const notification = node.multi_instance?.notification
  return [node.escalation_event?.escalation, ...(notification?.behavior === 'Complex'
    ? notification.rules.map(rule => rule.escalation) : [])].filter(entry => entry !== undefined)
}))
function canSelectSignal(signal: BpmnSignalDefinition): boolean {
  return !signal.item || Boolean(selectedCompletion.value && signal.item.structure === 'object' && !signal.item.collection)
}
const signalOptions = computed(() => {
  const options = signalChoices([...signalDefinitions.value.values()].filter(canSelectSignal))
  return defaultSignalAllowed.value || invalidDefaultSignal.value
    ? [{ value: defaultCompletionSignal, label: t('nativeProcesses.defaultCompletionSignal'), disable: invalidDefaultSignal.value }, ...options]
    : options
})
type CompletionBehavior = 'All' | 'One' | 'None' | 'Complex'
const completionBehaviorOptions = computed(() => [
  { value: 'All', label: t('nativeProcesses.multiInstance.noNotification') },
  { value: 'One', label: t('nativeProcesses.multiInstance.firstCompletion') },
  { value: 'None', label: t('nativeProcesses.multiInstance.eachCompletion') },
  { value: 'Complex', label: t('nativeProcesses.multiInstance.complexNotification') },
])
const instanceExecutionOptions = computed(() => [
  { value: 'sequential', label: t('nativeProcesses.multiInstance.sequential') },
  { value: 'parallel', label: t('nativeProcesses.multiInstance.parallel') },
])
const instanceSourceOptions = computed(() => [
  { value: 'array', label: t('nativeProcesses.multiInstance.array') },
  { value: 'count', label: t('nativeProcesses.multiInstance.fixedCount') },
  { value: 'variable', label: t('nativeProcesses.multiInstance.variableCount') },
  { value: 'expression', label: t('nativeProcesses.multiInstance.expressionCount') },
])
type InstanceSource = 'array' | 'count' | 'variable' | 'expression'
const instanceSource = computed<InstanceSource | undefined>(() => {
  const settings = selected.value?.multi_instance
  if (!settings) return undefined
  if ('cardinality' in settings) return 'count'
  if ('cardinality_expression' in settings) return 'expression'
  return 'count_variable' in settings ? 'variable' : 'array'
})
const countVariableOptions = computed(() => (graph.value.variables ?? []).filter(isInstanceCountVariable)
  .map(variable => ({ value: variable.name, label: variable.label ? `${variable.label} · ${variable.name}` : variable.name })))
const outputArrayOptions = computed(() => (graph.value.variables ?? [])
  .filter(variable => variable.type === 'array' && !selected.value?.outputs?.includes(variable.name))
  .map(variable => ({ value: variable.name, label: variable.label ? `${variable.label} · ${variable.name}` : variable.name })))
const outputItemOptions = computed(() => {
  const node = selected.value
  if (!node) return []
  const inputItem = node.multi_instance && 'item_variable' in node.multi_instance ? node.multi_instance.item_variable : undefined
  return (graph.value.variables ?? [])
    .filter(({ name, type }) => type !== 'array' && (node.body ? name !== inputItem : node.outputs?.includes(name) && !node.inputs?.includes(name)))
    .map(variable => ({ value: variable.name, label: variable.label ? `${variable.label} · ${variable.name}` : variable.name }))
})
function setOutputArray(value: string | null): void {
  editNode(node => {
    const settings = node.multi_instance
    if (!settings) return node
    const output = value ? { array_variable: value, item_variable: settings.output?.item_variable ?? '' } : undefined
    return { ...node, multi_instance: { ...settings, output } }
  })
}
function setOutputItem(value: string): void {
  editNode(node => node.multi_instance?.output
    ? { ...node, multi_instance: { ...node.multi_instance, output: { ...node.multi_instance.output, item_variable: value } } }
    : node)
}
function updateStandardLoop(patch: Partial<NonNullable<BpmnNode['standard_loop']>>): void {
  editNode(node => node.standard_loop ? { ...node, standard_loop: { ...node.standard_loop, ...patch } } : node)
}
function setStandardLoopMaximum(value: string | number | null): void {
  if (!editable.value || !selectedNode.value) return
  const maximum = value === null || value === '' ? undefined : Number(value)
  const key = selectedNode.value + ':loop_maximum'
  drafts.value[key] = String(value ?? '')
  invalidDrafts.value[key] = maximum !== undefined && (!Number.isSafeInteger(maximum) || maximum < 0)
  if (!invalidDrafts.value[key]) updateStandardLoop({ maximum })
}
function setInstanceExecution(value: 'sequential' | 'parallel'): void {
  editNode(node => node.multi_instance
    ? { ...node, multi_instance: { ...node.multi_instance, is_sequential: value === 'sequential' ? undefined : false } }
    : node)
}
function setCompletionBehavior(behavior: CompletionBehavior): void {
  if (behavior === 'Complex') {
    complexRulesOpen.value = true
    return
  }
  editNode(node => {
    const settings = node.multi_instance
    if (!settings) return node
    const notification = behavior === 'All' ? undefined : { ...completionNotification(node), behavior }
    return { ...node, multi_instance: { ...settings, notification } }
  })
}
function applyComplexRules(notification: BpmnComplexCompletion): void {
  editNode(node => node.multi_instance ? { ...node, multi_instance: { ...node.multi_instance, notification } } : node)
}
function setInstanceSource(source: InstanceSource): void {
  editNode(node => {
    const settings = node.multi_instance
    if (!settings || source === instanceSource.value) return node
    delete drafts.value[node.id + ':cardinality']
    delete invalidDrafts.value[node.id + ':cardinality']
    const mode = { is_sequential: settings.is_sequential, completion_after: settings.completion_after,
      completion_condition: settings.completion_condition, notification: settings.notification, output: settings.output }
    if (source === 'count') return { ...node, multi_instance: { ...mode, cardinality: 1 } }
    if (source === 'variable') return { ...node, multi_instance: { ...mode, count_variable: '' } }
    if (source === 'expression') return { ...node, multi_instance: { ...mode, cardinality_expression: { expression: '' } } }
    return { ...node, multi_instance: { ...mode, array_variable: '', item_variable: '' } }
  })
}
function setCountVariable(value: string | null): void {
  editNode(node => node.multi_instance && 'count_variable' in node.multi_instance
    ? { ...node, multi_instance: { ...node.multi_instance, count_variable: value ?? '' } }
    : node)
}
function setCardinalityExpression(value: string | number | null): void {
  editNode(node => {
    const settings = node.multi_instance
    if (!settings || !('cardinality_expression' in settings)) return node
    const cardinality_expression = { ...settings.cardinality_expression, expression: String(value ?? '') }
    return { ...node, multi_instance: { ...settings, cardinality_expression } }
  })
}
type IterationVariable = 'array_variable' | 'item_variable'
function iterationVariable(key: IterationVariable): string {
  const settings = selected.value?.multi_instance
  return settings && 'array_variable' in settings ? settings[key] : configString(key)
}
function setIterationVariable(key: IterationVariable, value: string | null): void {
  if (!selected.value?.multi_instance) {
    setConfig(key, value)
    return
  }
  editNode(node => node.multi_instance && 'array_variable' in node.multi_instance
    ? { ...node, multi_instance: { ...node.multi_instance, [key]: value ?? '' } }
    : node)
}
function setMultiInstanceCardinality(value: string | number | null): void {
  if (!editable.value || !selectedNode.value) return
  const count = value === null || value === '' ? NaN : Number(value)
  const key = selectedNode.value + ':cardinality'
  drafts.value[key] = String(value ?? '')
  invalidDrafts.value[key] = !Number.isSafeInteger(count) || count < 0
  if (!invalidDrafts.value[key]) editNode(node => node.multi_instance && 'cardinality' in node.multi_instance
    ? { ...node, multi_instance: { ...node.multi_instance, cardinality: count } }
    : node)
}
function setCompletionAfter(value: string | number | null): void {
  if (!editable.value || !selectedNode.value) return
  const limit = value === null || value === '' ? undefined : Number(value)
  const key = selectedNode.value + ':completion_after'
  drafts.value[key] = String(value ?? '')
  invalidDrafts.value[key] = limit !== undefined && (!Number.isSafeInteger(limit) || limit < 1)
  if (!invalidDrafts.value[key]) editNode(node => node.multi_instance
    ? { ...node, multi_instance: { ...node.multi_instance, completion_after: limit } }
    : node)
}
function foreachVariableOptions(excluded: IterationVariable, arraysOnly = false): { value: string; label: string }[] {
  return (graph.value.variables ?? []).filter(variable => variable.name !== iterationVariable(excluded)
    && (arraysOnly ? variable.type === 'array' : !selected.value?.outputs?.includes(variable.name)))
    .map(variable => ({ value: variable.name, label: variable.label ? `${variable.label} · ${variable.name}` : variable.name }))
}
const foreachArrayOptions = computed(() => foreachVariableOptions('item_variable', true))
const foreachItemOptions = computed(() => foreachVariableOptions('array_variable'))
const pythonWork = computed(() => selected.value?.kind === 'python')
const modeEditable = computed(() => {
  const node = selected.value
  if (!node || node.exclusive_gateway && !caseWhenOutputs(node)) return false
  if (['task', 'human_task', 'tool_call'].includes(node.kind)) return true
  return localGraph.value.schema_version === 'galaris.bpmn/v2' && ['code', 'python', 'rest', 'if'].includes(node.kind)
})
const currentMode = computed(() => selected.value ? processingMode(selected.value) : 'ai')
const processingSelection = computed(() => {
  if (caseWhenOutputs(selected.value) && currentMode.value !== 'llm') return 'conditions'
  if (selected.value?.kind === 'if' && !selected.value.config.mode) return null
  if (selected.value?.kind === 'python') return 'python'
  return currentMode.value
})
function inputOptions(type: 'string' | 'datetime') {
  return (graph.value.variables ?? []).filter(variable => variable.type === type && selected.value?.inputs?.includes(variable.name))
    .map(variable => ({ value: variable.name, label: variable.label || variable.name }))
}
const textInputOptions = computed(() => inputOptions('string'))
const dateInputOptions = computed(() => inputOptions('datetime'))
const timerKeys = ['delay_seconds', 'time_duration', 'at', 'date_variable', 'time_cycle', 'timer_expression'] as const
type TimerExpression = { mode: 'timeDate' | 'timeDuration' | 'timeCycle'; expression: string }
const defaultTimerExpression: TimerExpression = { mode: 'timeDuration', expression: '' }
const timerDefaults = { delay_seconds: 60, time_duration: 'PT1H', at: '', date_variable: '', time_cycle: 'R3/PT1H', timer_expression: defaultTimerExpression }
const timerMode = computed(() => timerKeys.find(key => key in (selected.value?.config ?? {})) ?? 'delay_seconds')
const timerExpression = computed(() => (selected.value?.config.timer_expression as TimerExpression | undefined) ?? defaultTimerExpression)
const timerExpressionModes = computed(() => [
  { value: 'timeDuration', label: t('nativeProcesses.wait.time_duration') },
  { value: 'timeDate', label: t('nativeProcesses.wait.at') },
  { value: 'timeCycle', label: t('nativeProcesses.wait.time_cycle') },
])
function setTimerExpressionMode(mode: TimerExpression['mode']): void {
  setConfig('timer_expression', { ...timerExpression.value, mode })
}
function setTimerExpressionText(text: string | number | null): void {
  setConfig('timer_expression', { ...timerExpression.value, expression: String(text ?? '') })
}
const rootTimerStart = computed(() => selected.value?.start_event === 'timer' && !bodyPath.value.length)
const timerStartsProcess = computed(() => rootTimerStart.value || selected.value?.kind === 'timer' && (
  flowSource.value?.instantiate || localGraph.value.flows.some(flow => flow.target === selectedNode.value
    && localGraph.value.nodes.some(node => node.id === flow.source && node.kind === 'event_choice' && node.instantiate))))
const timerOptions = computed(() => timerKeys.filter(value => value !== 'date_variable' || !timerStartsProcess.value)
  .map(value => ({ value, label: t('nativeProcesses.wait.' + value) })))
function setTimerMode(value: typeof timerKeys[number]): void {
  if (value === 'date_variable' && timerStartsProcess.value) return
  editNode(node => ({ ...node, config: Object.fromEntries([
    ...Object.entries(node.config).filter(([key]) => !timerKeys.some(timerKey => timerKey === key)),
    [value, timerDefaults[value]],
  ]) }))
}
function setStartInterrupting(value: boolean): void {
  editNode(node => ({ ...node, start_interrupting: value }))
}
function setCancelActivity(value: boolean): void {
  editNode(node => ({ ...node, cancel_activity: value }))
}
function setEscalationCode(value: string | number | null): void {
  const code = String(value ?? '').trim()
  editNode(node => {
    const event = node.escalation_event
    if (!event || (event.escalation?.code ?? '') === code) return node
    const binding = node.escalation_data
    const item = event.escalation?.item ?? (binding && { item_ref: binding.item_ref, structure: binding.structure,
      schema_type: binding.schema_type, collection: binding.collection })
    const declared = code ? escalationDefinitions.value.find(entry => entry.code === code && entry.item?.item_ref === item?.item_ref) : undefined
    const escalation = code ? declared ?? { code, name: null, item, reference: {
      namespace: definition.value?.target_namespace || bpmnTargetNamespace, id: 'Escalation_' + crypto.randomUUID(),
    } } : undefined
    return { ...node, escalation_event: { id: event.id, escalation } }
  })
}
const processingOptions = computed(() => {
  const node = selected.value
  if (!node) return []
  const modes = caseWhenOutputs(node) ? ['conditions', 'llm']
    : localGraph.value.schema_version !== 'galaris.bpmn/v2' ? ['ai', 'human', 'tool_call']
    : node.kind === 'if' ? [...(node.config.mode && currentMode.value === 'ai' ? ['ai'] : []), 'code', 'llm', 'human']
    : ['human', 'ai', 'llm', 'tool_call', 'rest', 'python']
  const needsErrorHandler = !node.multi_instance && hasErrorBoundary(localGraph.value, node)
  return modes.map(value => ({ value,
    label: value === 'tool_call' || value === 'rest' ? t(`nativeProcesses.kinds.${value}`)
      : t('nativeProcesses.processingModes.' + (node.kind === 'if' && value === 'llm' ? 'decision' : value)),
    disable: needsErrorHandler && value !== 'rest' || node.kind === 'if' && value === 'ai',
  }))
})

function workFields(kind: BpmnNode['kind']): string[] {
  const mapping = ['input_mapping', 'preprocess', 'postprocess']
  const external = [...mapping, 'external_output', 'external_output_typed']
  if (kind === 'tool_call') return [...external, 'tool', 'input', 'tool_arguments']
  if (kind === 'rest') return [...external, 'service_code', 'request']
  if (kind === 'python') return [...mapping, 'capabilities']
  return []
}

// Keep unsaved settings when switching back, while exposing only active mappings and capabilities to the engine.
function switchWorkFields(node: BpmnNode, config: BpmnNode['config'], next: BpmnNode['kind']): void {
  const fields = workFields(next)
  for (const field of workFields(node.kind)) {
    if (fields.includes(field)) continue
    const key = node.id + ':' + field
    inactiveFields.set(key, { value: config[field], invalid: invalidDrafts.value[key] })
    delete invalidDrafts.value[key]
    delete config[field]
  }
  for (const field of fields) {
    const key = node.id + ':' + field
    const saved = inactiveFields.get(key)
    if (saved?.value !== undefined) config[field] = saved.value
    if (saved?.invalid) invalidDrafts.value[key] = true
    inactiveFields.delete(key)
  }
}
function setProcessingMode(value: unknown): void {
  if (!editable.value || !modeEditable.value || !processingOptions.value.some(option => option.value === value && !option.disable)) return
  if (caseWhenOutputs(selected.value)) {
    editNode(node => {
      const config = { ...node.config }
      if (value === 'llm') {
        config.mode = 'ai'
        config.ai_mode = 'llm'
        config.llm_profile ??= { model_field: 'decision_llm_id' }
        delete config.actor
      } else {
        delete config.mode
        delete config.ai_mode
      }
      return { ...node, config }
    })
    return
  }
  const converting = selected.value?.kind === 'if' && !selected.value.config.mode ? selected.value.id : null
  editNode(node => {
    const config: Record<string, unknown> = { prompt: '', ...node.config }
    delete config.ai_mode
    if (value === 'llm' && config.llm_profile == null && typeof config.llm_id !== 'number')
      config.llm_profile = { model_field: node.kind === 'if' ? 'decision_llm_id' : 'text_standard_llm_id' }
    const kind: BpmnNode['kind'] = node.kind === 'if' ? 'if'
      : value === 'python' || value === 'tool_call' || value === 'rest' ? value : value === 'human' ? 'human_task' : 'task'
    if (kind === 'if') {
      config.mode = value === 'llm' ? 'ai' : value
      if (value === 'code') config.code ??= defaultDecisionCode
    } else {
      delete config.mode
      switchWorkFields(node, config, kind)
    }
    if (kind === 'python') { config.code ??= defaultTaskCode; config.dataset_code = true }
    if (value === 'llm') config.ai_mode = 'llm'
    const next = { ...node, kind, config }
    if (automaticActivity(next)) delete config.actor
    else if (!canAssignActivityActor(next, String(config.actor ?? ''), localGraph.value)) {
      delete config.actor
      config.actor = nodeActorKey(next)
    }
    return next
  })
  if (converting) {
    const links = localGraph.value.flows.filter(flow => flow.source === converting)
    if (links.length && links.length <= 2) {
      const positive = links.find(flow => flow.condition !== null) ?? links[0]!
      const flows = localGraph.value.flows.map(flow => flow.source === converting ? { ...flow, condition: flow.id === positive.id ? 'decision' : null } : flow)
      if (links.length === 1) flows.push({ id: 'flow_' + crypto.randomUUID().replaceAll('-', ''), source: converting, target: positive.target, condition: null })
      localGraph.value = { ...localGraph.value, flows }
    }
  }
}
function toggleScript(phase: 'preprocess' | 'postprocess', enabled: boolean): void { editNode(node => { const config = { ...node.config }; if (enabled) config[phase] = ''; else delete config[phase]; return { ...node, config } }) }
function setVariables(values: ProcessVariable[]): void {
  if (editable.value) graph.value = collapseBranchWaits(updateProcessVariables(expandedGraph.value, [...values,
    ...(graph.value.variables ?? []).filter(variable => localPropertyNames.value.has(variable.name))]))
}
function setNodeVariables(direction: VariableDirection, values: string[]): void {
  editNode(node => allowsNodeVariableDirection(node, direction, undefined, bodyPath.value.length > 0) ? withVariableBindings(node, direction, values) : node)
}
function setBindingsGraph(value: BpmnGraph): void { if (editable.value) graph.value = value }
function upgradeProfile(): void {
  if (!editable.value) return
  function upgrade(value: BpmnGraph): BpmnGraph { return { ...value, schema_version: 'galaris.bpmn/v2', variables: [], nodes: value.nodes.map(node => ({ ...node,
    body: node.body ? upgrade(node.body) : null })) } }
  graph.value = upgrade(graph.value)
}
const actorOptions = computed(() => processActors(localGraph.value)
  .filter(actor => selected.value && canAssignActivityActor(selected.value, actor.id, localGraph.value))
  .map(actor => ({ value: actor.id, label: relativeActors.includes(actor) ? t(`nativeProcesses.${actor.name}`) : actor.name })))
const flowSourceOptions = computed(() => localGraph.value.nodes.filter(node => node.kind !== 'end' && !isThrowingLink(node)
    && (!caseWhenOutputs(node) || node.id === flowSelected.value?.source))
  .map(node => ({ value: node.id, label: node.title || node.link_event?.name || t(nodeKindLabelKey(node)) })))
const flowTargetOptions = computed(() => localGraph.value.nodes.filter(node => node.kind !== 'start' && node.kind !== 'link_catch')
  .map(node => ({ value: node.id, label: node.title || node.link_event?.name || t(nodeKindLabelKey(node)) })))
function setActor(value: unknown): void { if (typeof value === 'string') editNode(node => assignActivityActor(node, value, localGraph.value)) }
const flowSource = computed(() => localGraph.value.nodes.find(node => node.id === flowSelected.value?.source))
const flowTarget = computed(() => localGraph.value.nodes.find(node => node.id === flowSelected.value?.target))
const branchEventKinds = ['timer', 'event_wait'] as const
const branchEventOptions = computed(() => branchEventKinds
  .filter(kind => kind !== 'event_wait' || !flowSource.value?.instantiate && localGraph.value.schema_version === 'galaris.bpmn/v2')
  .map(value => ({ value, label: t(`nativeProcesses.kinds.${value}`) })))
const editsBranchEvent = computed(() => flowSource.value?.kind === 'event_choice' && !flowSource.value.parallel_event_gateway)
function branchNeedsEvent(scope: BpmnGraph, flow: BpmnFlow): boolean {
  const source = scope.nodes.find(node => node.id === flow.source)
  const target = scope.nodes.find(node => node.id === flow.target)
  return source?.kind === 'event_choice' && !source.parallel_event_gateway && !!target
    && (!waitKinds.includes(target.kind) || scope.flows.some(other => other.target === target.id && other.id !== flow.id))
}
const needsBranchEvent = computed(() => !!flowSelected.value && branchNeedsEvent(localGraph.value, flowSelected.value))
function setBranchEvent(value: typeof branchEventKinds[number] | null): void {
  const current = flowSelected.value
  if (!editable.value || !current || !editsBranchEvent.value || value === current.branch_wait?.node.kind) return
  const node = value ? createActivity(value, localGraph.value) : undefined
  const branch_wait = node ? {
    node: { ...node, title: current.branch_wait?.node.title ?? node.title }, continuation_id: `flow_${node.id}`,
  } : undefined
  localGraph.value = { ...localGraph.value, flows: localGraph.value.flows.map(flow => flow.id === current.id ? { ...flow, branch_wait } : flow) }
}
const compensationActivities = computed(() => {
  const start = enclosingActivity.value && eventSubprocessStart(enclosingActivity.value)?.start_event
  const parent = start === 'compensation' || start === 'error' ? enclosingGraph.value.nodes : []
  const targets = [...localGraph.value.nodes, ...parent].filter(node => hasActivityFlows(node) && !node.is_for_compensation)
  return [{ value: '', label: t('nativeProcesses.compensation.all') },
    ...targets.map(node => ({ value: node.id, label: node.title || node.id }))]
})
function setCompensationActivity(value: string): void {
  editNode(node => node.compensation_event ? { ...node, compensation_event: { ...node.compensation_event,
    activity: value || null, reference: null } } : node)
}
function setCompensationWait(wait: boolean): void {
  editNode(node => node.compensation_event ? { ...node, compensation_event: { ...node.compensation_event,
    wait_for_completion: wait, reference: null } } : node)
}
const formalFlowCondition = computed(() => Boolean(conditionalGateway(flowSource.value)) || hasActivityFlows(flowSource.value))
const flowConditionEditable = computed(() => {
  const flow = flowSelected.value, source = flowSource.value
  if (!flow || flow.loop_return || source?.synchronization || defaultSequenceFlow(source) === flow.id) return false
  if (hasActivityFlows(source)) {
    const paths = normalOutgoing(localGraph.value, source?.id)
    return paths.length > 1 && paths.some(path => path.id === flow.id)
  }
  return Boolean(conditionalGateway(source)) || source?.kind === 'if' && !source.config.mode
})
function setFlowEndpoint(side: 'source' | 'target', value: unknown): void {
  const selected = flowSelected.value
  if (!editable.value || !selected || typeof value !== 'string' || selected[side] === value) return
  const source = side === 'source' ? localGraph.value.nodes.find(node => node.id === value) : flowSource.value
  if (side === 'source' && (caseWhenOutputs(source) || caseWhenOutputs(flowSource.value))) return
  const nextFormal = Boolean(conditionalGateway(source)) || hasActivityFlows(source)
  const sameDialect = formalFlowCondition.value ? nextFormal : source?.kind === 'if' && !nextFormal
  const condition = !source?.synchronization && (side === 'target' || sameDialect) ? selected.condition : null
  const next = localGraph.value.flows.map(flow => flow.id === selected.id
    ? side === 'target' ? retargetFlow(flow, value) : { ...flow, source: value, condition, waypoints: undefined,
      branch_wait: source?.kind === 'event_choice' ? flow.branch_wait : undefined } : flow)
  localGraph.value = retainFlowDefaults({ ...localGraph.value, flows: next })
}
function resetFlowRoute(): void {
  const id = flowSelected.value?.id
  if (editable.value && id) localGraph.value = { ...localGraph.value, flows: localGraph.value.flows.map(flow =>
    flow.id === id ? { ...flow, waypoints: undefined } : flow) }
}
function setCalledStartEvent(value: unknown): void {
  if (!editable.value || flowTarget.value?.kind !== 'call') return
  const called_start_event_id = String(value ?? '').trim() || undefined
  localGraph.value = { ...localGraph.value, flows: localGraph.value.flows.map(flow =>
    flow.id === selectedFlow.value ? { ...flow, called_start_event_id } : flow) }
}
const loopPauseUnits: LoopPauseUnit[] = ['seconds', 'minutes', 'hours', 'days', 'weeks', 'months']
const loopPauseOptions = computed(() => loopPauseUnits.map(value => ({ value, label: t('nativeProcesses.loopReturn.units.' + value, 2) })))
function setLoopReturn(patch: Partial<LoopReturn>): void {
  const flow = flowSelected.value
  if (!editable.value || !flow?.loop_return) return
  const replacement = { ...flow, loop_return: { ...flow.loop_return, ...patch } }
  localGraph.value = { ...localGraph.value, flows: localGraph.value.flows.map(item => item.id === flow.id ? replacement : item) }
}
const outgoing = computed(() => normalOutgoing(localGraph.value, selectedNode.value))
const selectedCases = computed(() => (caseWhenOutputs(selected.value) ?? [])
  .map(id => ({ id, flow: outgoing.value.find(flow => flow.id === id) })))
const caseFallback = computed(() => outgoing.value.find(flow => flow.id === defaultSequenceFlow(selected.value)))
function addCase(): void {
  if (editable.value && selected.value) localGraph.value = addCaseWhenOutput(localGraph.value, selected.value)
}
function removeCase(id: string): void {
  const node = selected.value, cases = caseWhenOutputs(node)
  if (editable.value && node && cases && cases.length > 1 && !outgoing.value.some(flow => flow.id === id))
    localGraph.value = setCaseWhenOutputs(localGraph.value, node, cases.filter(output => output !== id))
}
function moveCase(index: number, offset: number): void {
  const node = selected.value, cases = caseWhenOutputs(node), target = index + offset
  if (!editable.value || !node || !cases || !cases[index] || !cases[target]) return
  const order = [...cases]
  order[index] = cases[target]
  order[target] = cases[index]
  localGraph.value = setCaseWhenOutputs(localGraph.value, node, order)
}
const synchronizationMode = computed(() => {
  const rule = selected.value?.synchronization
  if (rule?.mode === 'minimum' || rule?.mode === 'predecessors')
    return rule.minimum === 1 ? 'first' : rule.minimum == null ? 'all' : 'minimum'
  return rule?.mode
})
const synchronizationThreshold = computed(() => {
  const rule = selected.value?.synchronization
  return rule && 'minimum' in rule ? rule.minimum ?? 0 : 0
})
const synchronizationModes = computed(() => ['first', 'minimum', 'all', ...(synchronizationMode.value === 'active' ? ['active'] : [])]
  .map(value => ({ value, label: t(`nativeProcesses.synchronization.${value === 'all' && selected.value?.synchronization?.mode !== 'all' ? 'allPredecessors' : value}`) })))
const synchronizationInputs = computed(() => {
  const incoming = localGraph.value.flows.filter(flow => flow.target === selectedNode.value)
  return selected.value?.synchronization?.mode === 'predecessors' ? new Set(incoming.map(flow => flow.source)).size : incoming.length
})
const synchronizationMinimums = computed(() => Array.from({ length: synchronizationInputs.value - 1 }, (_, index) => index + 2))
function setSynchronizationMode(mode: unknown): void {
  if (synchronizationMode.value === mode) return
  if (mode === 'all') editNode(node => configureSynchronization(node))
  if (mode === 'first' || mode === 'minimum')
    editNode(node => configureSynchronization(node, mode === 'first' ? 1 : 2))
}
function setSynchronizationMinimum(minimum: unknown): void {
  if (typeof minimum === 'number' && synchronizationMinimums.value.includes(minimum))
    editNode(node => node.synchronization?.mode === 'minimum'
      ? { ...node, synchronization: { mode: 'minimum', minimum } } : configureSynchronization(node, minimum))
}
function flowDestination(id: string): string {
  const node = localGraph.value.nodes.find(node => node.id === id)
  return node?.title || node?.link_event?.name || id
}
const gatewayFlowOptions = computed(() => outgoing.value.map(flow => ({ value: flow.id,
  label: outgoing.value.some(other => other.id !== flow.id && flowDestination(other.target) === flowDestination(flow.target))
    ? `${flowDestination(flow.target)} · ${flow.id}` : flowDestination(flow.target) })))
const selectedGateway = computed(() => conditionalGateway(selected.value))
const selectedDefaultFlow = computed(() => defaultSequenceFlow(selected.value))
const selectedActivityFlows = computed(() => hasActivityFlows(selected.value)
  && (outgoing.value.length > 1 || Boolean(selectedDefaultFlow.value)))
const orderedGatewayConditions = computed(() => outgoing.value.filter(flow => !flow.loop_return && flow.id !== selectedDefaultFlow.value))
function withDefaultFlow(node: BpmnNode, value: string | null): BpmnNode {
  const current = conditionalGateway(node)
  if (!current) {
    if (!hasActivityFlows(node)) return node
    const activity = { ...node }
    if (value) activity.default_flow = value
    else delete activity.default_flow
    return activity
  }
  const gateway = { ...current }
  if (value) gateway.default_flow = value
  else delete gateway.default_flow
  if (node.complex_gateway) return { ...node, complex_gateway: gateway }
  return node.inclusive_gateway ? { ...node, inclusive_gateway: gateway } : { ...node, exclusive_gateway: gateway }
}
function setDefaultFlow(value: string | null): void {
  editNode(node => withDefaultFlow(node, value))
}
function setGatewayMarker(value: boolean): void {
  editNode(node => node.exclusive_gateway ? { ...node, exclusive_gateway: { ...node.exclusive_gateway, marker_visible: value } } : node)
}
function setComplexActivation(value: string | number | null): void {
  editNode(node => {
    if (!node.complex_gateway) return node
    const gateway = { ...node.complex_gateway }
    const expression = String(value ?? '')
    if (expression.trim()) gateway.activation = { ...gateway.activation, expression }
    else delete gateway.activation
    return { ...node, complex_gateway: gateway }
  })
}
function moveGatewayCondition(index: number, offset: -1 | 1): void {
  const earlier = orderedGatewayConditions.value[index], later = orderedGatewayConditions.value[index + offset]
  if (!editable.value || !earlier || !later) return
  localGraph.value = { ...localGraph.value, flows: localGraph.value.flows.map(flow => flow.id === earlier.id ? later : flow.id === later.id ? earlier : flow) }
}
function retainFlowDefaults(next: BpmnGraph): BpmnGraph {
  return { ...next, nodes: next.nodes.map(node => {
    const defaultFlow = defaultSequenceFlow(node)
    return defaultFlow && !normalOutgoing(next, node.id).some(flow => flow.id === defaultFlow)
      ? withDefaultFlow(node, null) : node
  }) }
}
function report(cause: unknown, retry: (() => Promise<void>) | null = null): void {
  const response = isAxiosError<{ detail?: unknown; diagnostics?: DefinitionDiagnostic[] }>(cause) ? cause.response?.data : undefined
  retryAction.value = retry
  validationIssues.value = response?.diagnostics ?? []
  error.value = validationIssues.value.length ? '' : typeof response?.detail === 'string' ? response.detail
    : cause instanceof Error ? cause.message : t('nativeProcesses.error')
}
function clearReport(): void {
  error.value = ''
  retryAction.value = null
  validationIssues.value = []
}
function openDiagnostic(issue: DefinitionDiagnostic): void {
  const path = issue.body_path ?? []
  let scope: BpmnGraph | null | undefined = graph.value
  for (const key of path) scope = scope?.nodes.find(node => node.id === key)?.body
  if (!issue.node || !scope?.nodes.some(node => node.id === issue.node)) return
  setBodyPath(path)
  selectNode(issue.node)
}
function confirmCallImpact(cause: unknown, action: 'save' | 'archive' | 'restore', confirmed: (review: string) => void): boolean {
  const detail = isAxiosError<{ detail?: ProcessCallImpact }>(cause) ? cause.response?.data?.detail : undefined
  if (detail?.code !== 'process_call_impact') return false
  const callers = detail.callers.map(caller => `• ${caller.title} › ${caller.node}${caller.reason === 'archived' ? ''
    : ` — ${caller.reason === 'conditional_output' ? t('nativeProcesses.validation.conditionalImpact') : caller.reason}`}`)
  const message = [t(callers.length ? 'nativeProcesses.validation.impact' : 'nativeProcesses.validation.impactClear'), ...callers,
    ...(detail.truncated ? [t('nativeProcesses.validation.moreCallers')] : [])].join('\n')
  const label = t(`nativeProcesses.${action}`)
  const dialog = showConfirmationDialog({ title: label, message,
    ok: { label, color: action === 'archive' ? 'negative' : 'primary', outline: false },
    cancel: { label: t(action === 'restore' ? 'common.cancel' : 'processes.closeWindow'), color: 'primary', outline: false },
  }).onOk(() => confirmed(detail.review)).onDismiss(() => { if (impactDialog === dialog) impactDialog = null })
  impactDialog = dialog
  return true
}
type ModeDrafts = Map<string, BpmnNode['config']>
function apply(value: NativeDefinition, modeDrafts?: ModeDrafts): void {
  validatedDraft.value = null; regressionOpen.value = false; testFailures.value = 0
  inactiveFields.clear()
  definition.value = value
  ownerSelection.value = value.owner ? ownerKey(value.owner) : ''
  graph.value = value.graph ? collapseBranchWaits(unifyProcessActors(value.graph)) : emptyGraph()
  if (modeDrafts?.size) {
    for (const { key, node } of variableConsumers(graph.value)) {
      const saved = modeDrafts.get(key)
      if (saved) node.config = { ...saved, ...node.config }
    }
  }
  title.value = value.title; description.value = value.description ?? ''
  setBodyPath([])
  invalidDrafts.value = {}; drafts.value = {}; declarationDrafts.value = {}
  pastRevision.value = null; selectedRevision.value = null; revisionLoading.value = false; revisionError.value = false
  revisionGeneration++; clearReport()
}

async function load(): Promise<void> {
  simulationDraft.value = null
  validatedDraft.value = null; regressionOpen.value = false; testFailures.value = 0
  inactiveFields.clear()
  const token = ++generation, code = props.code
  sharingPending.value = false; sharingDraft.value = { level: 'private', can_write: false, grants: [] }
  loading.value = true; clearReport(); definition.value = null; history.value = null; pastRevision.value = null; revisionGeneration++; drafts.value = {}; invalidDrafts.value = {}
  selectedRevision.value = null; revisionLoading.value = false; revisionError.value = false
  historyGeneration++; historyLoading.value = false; historyError.value = false
  historyPagination.value = { page: 1, rowsPerPage: 50, rowsNumber: 0 }; historyRequest = { page: 1, rowsPerPage: 50 }
  declarationDrafts.value = {}
  try {
    if (code) { const value = await service.get(code); if (token !== generation) return; apply(value) }
    else {
      graph.value = emptyGraph()
      title.value = ''; description.value = ''; ownerSelection.value = ''; bodyPath.value = []
    }
    const options = await service.agents(); if (token !== generation) return; agents.value = options; launcherAgentId.value = options[0]?.id ?? null
  } catch (cause) { if (token === generation) report(cause, load) }
  finally { if (token === generation) loading.value = false }
}
watch([ownerDirectoryAllowed, loading], async ([allowed, pageLoading]) => {
  const request = ++ownerOptionsGeneration, token = generation
  ownerOptions.value = []
  if (!allowed || pageLoading) { ownerOptionsLoading.value = false; return }
  ownerOptionsLoading.value = true
  try {
    const owners = await service.ownerOptions()
    if (request !== ownerOptionsGeneration || token !== generation) return
    ownerOptions.value = owners
    if (!props.code && !ownerSelection.value) {
      const me = owners.find(option => option.is_current_user)
      ownerSelection.value = me ? ownerKey(me) : ''
    }
  } catch (cause) { if (request === ownerOptionsGeneration && token === generation) report(cause, refreshOwners) }
  finally { if (request === ownerOptionsGeneration && token === generation) ownerOptionsLoading.value = false }
}, { immediate: true })
function selectNode(id: string): void { selectedNode.value = id; selectedFlow.value = null; settingsOpen.value = true }
function setBodyPath(path: string[]): void {
  bodyPath.value = path
  selectedNode.value = null
  selectedFlow.value = null
  settingsOpen.value = false
}
async function refreshOwners(): Promise<void> {
  if (!ownerDirectoryAllowed.value || loading.value) return
  const request = ++ownerOptionsGeneration, token = generation
  try {
    const owners = await service.ownerOptions()
    if (request === ownerOptionsGeneration && token === generation) ownerOptions.value = owners
  } catch (cause) { if (request === ownerOptionsGeneration && token === generation) report(cause, refreshOwners) }
}
function readSharing(_id: string): Promise<DocumentSharing> { return service.sharing(definition.value?.code ?? '') }
async function writeSharing(_id: string, value: DocumentSharingLevelUpdate): Promise<DocumentSharing> {
  const record = definition.value, token = generation
  const state = await service.share(record?.code ?? '', value)
  if (record && token === generation && definition.value?.id === record.id) definition.value = { ...definition.value, lock_version: state.lock_version, can_manage: state.can_manage }
  return state
}
async function selectOwner(key: string): Promise<void> {
  const selected = ownerOptions.value.find(option => ownerKey(option) === key)
  if (!canWrite.value || saving.value || !selected) return
  const record = definition.value, token = generation
  if (!record) { ownerSelection.value = key; return }
  if (!record.can_manage || key === ownerSelection.value) return
  saving.value = true
  try {
    const result = await service.transferOwner(record.code, selected, record.lock_version)
    if (token !== generation) return
    // Ownership changes do not rebase an unsaved process draft onto a newer revision.
    definition.value = { ...record, owner: result.owner, lock_version: result.lock_version,
      can_write: result.can_write, can_manage: result.can_manage }
    ownerSelection.value = result.owner ? ownerKey(result.owner) : ''
    error.value = ''
  } catch (cause) { if (token === generation) report(cause) }
  finally { if (token === generation) saving.value = false }
}
function selectFlow(id: string): void { selectedFlow.value = id; selectedNode.value = null; settingsOpen.value = true }
function setLinkName(value: unknown): void {
  const node = selected.value
  if (!editable.value || !node?.link_event || !canRenameLink(localGraph.value, node)) return
  const input = String(value ?? '')
  const next = renameLink(localGraph.value, node, input)
  const key = node.id + ':link_name'
  drafts.value[key] = input
  if (!next) {
    invalidDrafts.value[key] = true
    return
  }
  for (const member of localGraph.value.nodes) if (member.link_event?.name === node.link_event.name) {
    if (member.id !== node.id) delete drafts.value[member.id + ':link_name']
    delete invalidDrafts.value[member.id + ':link_name']
  }
  localGraph.value = next
}
function restoreSelectedLink(): void {
  const node = selected.value
  if (!editable.value || !node) return
  const restored = restoreLinkFlow(localGraph.value, node)
  if (!restored) return
  for (const member of localGraph.value.nodes) if (member.link_event?.name === node.link_event?.name) {
    delete drafts.value[member.id + ':link_name']
    delete invalidDrafts.value[member.id + ':link_name']
  }
  localGraph.value = restored.graph
  selectFlow(restored.id)
}
function editNode(update: (node: BpmnNode) => BpmnNode): void {
  if (!editable.value || !selected.value) return
  const flow = flowSelected.value
  if (flow?.branch_wait) {
    const branch_wait = { ...flow.branch_wait, node: update(flow.branch_wait.node) }
    localGraph.value = { ...localGraph.value, flows: localGraph.value.flows.map(link => link.id === flow.id ? { ...link, branch_wait } : link) }
  } else {
    localGraph.value = { ...localGraph.value, nodes: localGraph.value.nodes.map(node => node.id === selectedNode.value ? update(node) : node) }
  }
}
function setSignal(id: string): void {
  if (id === defaultCompletionSignal) {
    if (defaultSignalAllowed.value) updateSelectedSignal()
    return
  }
  const signal = signalDefinitions.value.get(id)
  if (signal && canSelectSignal(signal)) updateSelectedSignal(signal)
}
function updateSelectedSignal(signal?: BpmnSignalDefinition): void {
  if (signalReadonly.value) return
  editNode(node => {
    const completion = completionNotification(node)
    if (node.multi_instance && completion) {
      const { behavior } = completion
      if (!signal) return { ...node, multi_instance: { ...node.multi_instance, notification: { behavior } } }
      if (completion.signal && signalChoiceKey(completion.signal.reference) === signalChoiceKey(signal.reference))
        return node
      const event = { namespace: definition.value?.target_namespace || bpmnTargetNamespace, id: 'SignalEvent_' + crypto.randomUUID() }
      return { ...node, multi_instance: { ...node.multi_instance, notification: { behavior, signal, event } } }
    }
    return isSignalEvent(node) ? { ...node, signal, completion_signal: signal ? undefined : node.completion_signal ?? {} } : node
  })
  newSignalName.value = null
}
function createSignal(): void {
  const name = newSignalName.value?.trim()
  if (!name) return
  const namespace = definition.value?.target_namespace || bpmnTargetNamespace
  const signal = { reference: { namespace, id: 'Signal_' + crypto.randomUUID() }, name }
  updateSelectedSignal(signal)
}
function configString(key: string): string { return String(selected.value?.config[key] ?? '') }
const instructionHtml = computed(() => {
  const prompt = configString('prompt')
  if (!prompt || selected.value?.config.prompt_media_type === 'text/html') return prompt
  return prompt.split(/\r\n?|\n/).map(line => {
    const paragraph = document.createElement('p')
    paragraph.textContent = line
    return paragraph.outerHTML
  }).join('')
})
function setInstructions(prompt: string): void {
  editNode(node => ({ ...node, config: { ...node.config, prompt, prompt_media_type: 'text/html' } }))
}
function configJson(key: string): string { return drafts.value[selectedNode.value + ':' + key] ?? JSON.stringify(selected.value?.config[key] ?? (key === 'external_output' ? { $expr: 'result' } : key === 'tool_arguments' ? { $expr: 'input' } : key === 'request' ? { method: 'GET', path: '' } : { $expr: 'data' }), null, 2) }
function setTitle(value: unknown): void { editNode(node => ({ ...node, title: String(value ?? '') })) }
function setTransactionMethod(value: string | number | null): void {
  editNode(node => ({ ...node, transaction: { method: String(value ?? '').trim() || null } }))
}
function setCancelEnd(enabled: boolean): void {
  editNode(node => ({ ...node, end_event: enabled ? 'cancel' : undefined, cancel_event: enabled ? node.cancel_event ?? {} : undefined }))
}
function setConfig(key: string, value: unknown): void {
  editNode(node => {
    const config = { ...node.config, [key]: value }
    if (key === 'llm_profile') delete config.llm_id
    return { ...node, config }
  })
}
function setConfigJson(key: string, value: string): void { if (!editable.value) return; const id = selectedNode.value + ':' + key; drafts.value[id] = value; try { setConfig(key, JSON.parse(value)); invalidDrafts.value[id] = false } catch { invalidDrafts.value[id] = true } }
function assertDrafts(): void {
  if (invalidDrafts.value.process) throw new Error(t('nativeProcesses.variables.invalid'))
  if (Object.entries(invalidDrafts.value).some(([key, invalid]) => invalid && key.endsWith(':cardinality')))
    throw new Error(t('nativeProcesses.multiInstance.invalidCardinality'))
  if (variableConsumers(graph.value).some(({ node }) => node.multi_instance && 'cardinality_expression' in node.multi_instance
    && !node.multi_instance.cardinality_expression.expression.trim()))
    throw new Error(t('nativeProcesses.multiInstance.missingCardinalityExpression'))
  if (Object.entries(invalidDrafts.value).some(([key, invalid]) => invalid && key.endsWith(':completion_after')))
    throw new Error(t('nativeProcesses.multiInstance.invalidCompletion'))
  if (Object.entries(invalidDrafts.value).some(([key, invalid]) => invalid && key.endsWith(':loop_maximum')))
    throw new Error(t('nativeProcesses.standardLoop.invalidMaximum'))
  if (Object.entries(invalidDrafts.value).some(([key, invalid]) => invalid && key.endsWith(':link_name')))
    throw new Error(t('nativeProcesses.invalidLinkName'))
  if (variableConsumers(graph.value).some(({ node }) => node.standard_loop && !node.standard_loop.condition.trim()))
    throw new Error(t('nativeProcesses.standardLoop.missingCondition'))
  if (variableConsumers(graph.value).some(({ node }) => node.end_event === 'error' && !node.config.error_code))
    throw new Error(t('nativeProcesses.missingErrorEndCode'))
  if (variableConsumers(graph.value).some(({ node }) => (node.end_event === 'escalation' || node.kind === 'escalation_throw')
      && !node.escalation_event?.escalation?.code))
    throw new Error(t('nativeProcesses.missingEscalationCode'))
  if (variableConsumers(expandedGraph.value).some(({ node }) => isSignalEvent(node) && !node.signal && !node.completion_signal))
    throw new Error(t('nativeProcesses.chooseSignal'))
  if (hasInvalidCompletionSignal(graph.value)) throw new Error(t('nativeProcesses.multiInstance.invalidDefaultSignal'))
  if (variableConsumers(graph.value).some(({ node }) => {
    const output = node.multi_instance?.output
    return output && (!output.item_variable || !node.body && !node.outputs?.includes(output.item_variable))
  }))
    throw new Error(t('nativeProcesses.multiInstance.invalidOutput'))
  // Python keeps the last valid input mapping without exposing its draft in the form.
  const hiddenPythonMappings = new Set(variableConsumers(graph.value)
    .filter(({ node }) => node.kind === 'python')
    .map(({ node }) => node.id + ':input_mapping'))
  if (Object.entries(invalidDrafts.value).some(([key, invalid]) => invalid && !hiddenPythonMappings.has(key)))
    throw new Error(t('processes.invalidJson'))
}
function graphForSave(modeDrafts?: ModeDrafts): BpmnGraph {
  const scopes = [graph.value]
  while (scopes.length) {
    const scope = scopes.pop()!
    if (scope.flows.some(flow => !flow.branch_wait && branchNeedsEvent(scope, flow)))
      throw new Error(t('nativeProcesses.chooseBranchEvent'))
    for (const node of scope.nodes) {
      const cases = caseWhenOutputs(node)
      if (cases) {
        const outgoing = normalOutgoing(scope, node.id), fallback = defaultSequenceFlow(node)
        const linkedCases = outgoing.filter(flow => cases.includes(flow.id))
        if (!outgoing.some(flow => flow.id === fallback) || !linkedCases.length)
          throw new Error(t('nativeProcesses.caseWhen.incomplete'))
        if (linkedCases.some(flow => !flow.condition))
          throw new Error(t('nativeProcesses.caseWhen.missingCondition'))
      }
      if (node.body) scopes.push(node.body)
    }
  }
  const candidate = persistLayout(expandBranchWaits(persistLayout(graph.value)))
  for (const { node, key } of variableConsumers(candidate)) {
    if (!['if', 'task', 'human_task', 'code', 'python'].includes(node.kind)) continue
    const mode = processingMode(node)
    // Keep inactive drafts in the editor only.
    const original = node.config
    node.config = { ...original }
    if (mode !== 'code') {
      delete node.config.code
      delete node.config.dataset_code
    } else {
      delete node.config.prompt_media_type
    }
    if (mode !== 'llm') {
      delete node.config.llm_profile
      delete node.config.llm_id
      if (caseWhenOutputs(node)) {
        delete node.config.prompt
        delete node.config.prompt_media_type
      }
    }
    if (mode !== 'human') delete node.config.human_prompt_variable
    if (mode === 'code' || node.kind === 'if' && mode === 'llm') delete node.config.actor
    if (modeDrafts) {
      const inactive = Object.entries(original).filter(([field]) => !Object.hasOwn(node.config, field))
      if (inactive.length) modeDrafts.set(key, Object.fromEntries(inactive))
    }
  }
  return candidate
}
function setFlowCondition(id: string, value: unknown): void { if (editable.value) localGraph.value = { ...localGraph.value, flows: localGraph.value.flows.map(flow => flow.id === id ? { ...flow, condition: String(value ?? '').trim() || null } : flow) } }
function removeFlow(id: string): void {
  const flow = localGraph.value.flows.find(flow => flow.id === id)
  if (!editable.value || !flow || flow.compensation_association) return
  localGraph.value = retainFlowDefaults({ ...localGraph.value, flows: localGraph.value.flows.filter(flow => flow.id !== id) })
  if (selectedFlow.value === id) selectedFlow.value = null
}
function removeNode(id: string): void {
  const node = localGraph.value.nodes.find(node => node.id === id)
  if (!editable.value || !node || !canRemoveNode(localGraph.value, node)) return
  const removed = new Set([id, ...localGraph.value.flows.filter(flow => flow.source === id &&
    localGraph.value.nodes.some(target => target.id === flow.target && boundaryKinds.includes(target.kind))).map(flow => flow.target)])
  for (const flow of localGraph.value.flows) {
    if (flow.compensation_association && removed.has(flow.source)) removed.add(flow.target)
  }
  localGraph.value = retainFlowDefaults({ ...localGraph.value, nodes: localGraph.value.nodes.filter(node => !removed.has(node.id)),
    flows: localGraph.value.flows.filter(flow => !removed.has(flow.source) && !removed.has(flow.target)) })
  for (const key of Object.keys(drafts.value)) if (key.startsWith(id + ':')) { delete drafts.value[key]; delete invalidDrafts.value[key] }
  selectedNode.value = null
}
function openBody(): void { if (selected.value?.body) setBodyPath([...bodyPath.value, selected.value.id]) }
function initializeEmptyScope(): void {
  const identity = bodyPath.value.at(-1)
  if (!editable.value || localGraph.value.nodes.length) return
  const { nodes, flows } = identity ? subprocessBody(localGraph.value, identity) : emptyGraph()
  localGraph.value = { ...localGraph.value, nodes, flows }
}
function downloadBpmn(xml: string, name: string): void {
  const filename = name.replace(/[\p{Cc}/\\:*?"<>|]/gu, '-').trim().slice(0, 180) || 'bpmn'
  saveBlobAsResource(new Blob([xml], { type: 'application/xml;charset=utf-8' }), `${filename}.bpmn`)
}
async function validate(): Promise<void> {
  if (validating.value) return
  const token = generation
  const record = definition.value
  const draft = graph.value
  const context = record ? { code: record.code, revision: record.revision } : undefined
  validating.value = true
  clearReport()
  try {
    assertDrafts()
    const candidate = graphForSave()
    const result = await service.validate({ graph: candidate, definition: context })
    if (token !== generation || draft !== graph.value) return
    validationIssues.value = result.diagnostics ?? []
    if (context && validatedDraft.value?.source !== draft) {
      regressionOpen.value = false
      validatedDraft.value = { source: draft, graph: candidate, definition: context }
      testFailures.value = 0
    }
    if (!validationIssues.value.length) $q.notify({ message: t('nativeProcesses.valid'), color: 'positive' })
  } catch (cause) { if (token === generation && draft === graph.value) report(cause, validate) }
  finally { if (token === generation) validating.value = false }
}
function openSimulation(): void {
  try {
    assertDrafts()
    const record = definition.value
    const context = record ? { code: record.code, revision: record.revision } : undefined
    simulationDraft.value = { graph: graphForSave(), definition: context }
  } catch (cause) {
    report(cause)
  }
}
async function save(confirmedImpact?: string, confirmedTests = false): Promise<void> {
  if (!editable.value || saving.value || archiving.value || (!launcherAgentId.value || !ownerId.value) && !definition.value) return
  const token = generation
  const draft = graph.value
  if (!confirmedTests && !confirmedImpact && testFailures.value && validatedDraft.value?.source === draft) {
    const dialog = showConfirmationDialog({ title: t('nativeProcesses.save'),
      message: t('nativeProcesses.simulation.saveAfterTests', { count: testFailures.value }),
      ok: { label: t('nativeProcesses.save'), color: 'primary', outline: false },
      cancel: { label: t('common.cancel'), color: 'primary', outline: false },
    }).onOk(() => { if (token === generation && draft === graph.value) void save(undefined, true) })
      .onDismiss(() => { if (impactDialog === dialog) impactDialog = null })
    impactDialog = dialog
    return
  }
  saving.value = true
  clearReport()
  try {
    const record = definition.value
    const ownership = { agent_id: launcherAgentId.value!, owner: owner.value, owner_id: ownerId.value! }
    assertDrafts()
    const modeDrafts: ModeDrafts = new Map()
    const data = { title: title.value, description: description.value, graph: graphForSave(modeDrafts) }
    const result = record
      ? await service.save(record.code, { ...data, expected_revision: record.revision,
        ...(confirmedImpact ? { confirm_call_impact: confirmedImpact } : {}) })
      : await service.create({ ...data, ...ownership })
    if (token !== generation) return
    definition.value = result
    if (!record) sharingPending.value = true
    if (sharingPending.value) {
      const state = await service.sharing(result.code)
      if (token !== generation) return
      const shared = await service.share(result.code, { ...sharingDraft.value, expected_lock_version: state.lock_version })
      if (token !== generation) return
      result.lock_version = shared.lock_version
      result.can_manage = shared.can_manage
      sharingPending.value = false
    }
    apply(result, modeDrafts); $q.notify({ message: t('nativeProcesses.saved'), color: 'positive' })
    if (!props.code) await router.replace(`/process/internal/${result.code}`)
  } catch (cause) {
    if (token === generation && !confirmCallImpact(cause, 'save', review => {
      if (token === generation && draft === graph.value) void save(review, confirmedTests)
    })) report(cause, () => save(undefined, confirmedTests))
  } finally { if (token === generation) saving.value = false }
}
async function loadHistory(page = historyPagination.value.page, rowsPerPage = historyPagination.value.rowsPerPage): Promise<void> {
  if (!props.code) return
  const token = generation, request = ++historyGeneration
  historyRequest = { page, rowsPerPage }; historyLoading.value = true; historyError.value = false
  try {
    const result = await service.history(props.code, page, rowsPerPage)
    if (token !== generation || request !== historyGeneration) return
    history.value = result; historyPagination.value = { page, rowsPerPage, rowsNumber: result.total }
  } catch {
    if (token === generation && request === historyGeneration) historyError.value = true
  } finally {
    if (token === generation && request === historyGeneration) historyLoading.value = false
  }
}
function requestHistoryPage(request: { pagination: { page: number; rowsPerPage: number } }): void {
  void loadHistory(request.pagination.page, request.pagination.rowsPerPage)
}
async function viewRevision(revision: number): Promise<void> {
  if (!props.code) return
  const token = generation, request = ++revisionGeneration
  pastRevision.value = null; selectedRevision.value = revision; revisionLoading.value = true; revisionError.value = false
  try {
    const result = await service.revision(props.code, revision)
    if (token !== generation || request !== revisionGeneration) return
    let graph: BpmnGraph | null = null
    try {
      graph = (await service.validate({ xml: result.detail.content })).graph
    } catch (cause) {
      if (!isAxiosError(cause) || cause.response?.status !== 422) throw cause
    }
    if (token === generation && request === revisionGeneration) {
      pastRevision.value = { revision, graph: graph ? collapseBranchWaits(graph) : null, xml: result.detail.content }
    }
  } catch { if (token === generation && request === revisionGeneration) revisionError.value = true }
  finally { if (token === generation && request === revisionGeneration) revisionLoading.value = false }
}
function formatRevisionDate(value: string): string {
  return new Date(value).toLocaleString(locale.value, { dateStyle: 'medium', timeStyle: 'short' })
}
function requestRevisionAction(action: 'restore' | 'delete', entry: ProcessHistory['items'][number]): void {
  if (!definition.value || !canWrite.value || saving.value || archiving.value || deletingRevision.value || revisionDialog || impactDialog || entry.revision === definition.value.revision) return
  const token = generation, expectedRevision = definition.value.revision
  const label = t(action === 'restore' ? 'nativeProcesses.restore' : 'nativeProcesses.deleteRevision')
  const dialog = showConfirmationDialog({
    title: label,
    message: t(action === 'restore' ? 'nativeProcesses.confirmRestore' : 'nativeProcesses.confirmDeleteRevision',
      { date: formatRevisionDate(entry.created_at) }),
    ok: { label, color: action === 'restore' ? 'primary' : 'negative', flat: false },
    cancel: { label: t('processes.closeWindow'), color: 'primary', outline: false },
  }).onOk(() => {
    if (token !== generation || !canWrite.value || definition.value?.revision !== expectedRevision) return
    if (action === 'restore') void restore(entry.revision)
    else void deleteRevision(entry.revision)
  }).onDismiss(() => { if (revisionDialog === dialog) revisionDialog = null })
  revisionDialog = dialog
}
async function deleteRevision(revision: number): Promise<void> {
  if (!definition.value || deletingRevision.value || saving.value) return
  const token = generation
  deletingRevision.value = true
  try {
    await service.deleteRevision(definition.value.code, revision)
    if (token !== generation) return
    if (selectedRevision.value === revision) {
      revisionGeneration++; selectedRevision.value = null; pastRevision.value = null; revisionLoading.value = false; revisionError.value = false
    }
    const { page, rowsPerPage } = historyPagination.value
    const lastPage = Math.max(1, Math.ceil(((history.value?.total ?? 1) - 1) / rowsPerPage))
    await loadHistory(Math.min(page, lastPage), rowsPerPage)
  } catch { if (token === generation) historyError.value = true }
  finally { if (token === generation) deletingRevision.value = false }
}
async function restore(revision: number, confirmedImpact?: string): Promise<void> {
  if (!definition.value || !canWrite.value || saving.value || archiving.value || deletingRevision.value) return
  const token = generation
  const record = definition.value
  saving.value = true
  try {
    const next = await service.restore(record.code, revision, record.revision, confirmedImpact)
    if (token !== generation) return
    apply(next)
    await loadHistory()
  } catch (cause) {
    if (token === generation && !confirmCallImpact(cause, 'restore', review => {
      if (token === generation && definition.value?.revision === record.revision) void restore(revision, review)
    })) historyError.value = true
  }
  finally { if (token === generation) saving.value = false }
}
function requestArchive(): void {
  if (!definition.value || !canWrite.value || saving.value || archiving.value || archiveDialog) return
  if (definition.value.archived) { void archive(false); return }
  const token = generation
  const dialog = showConfirmationDialog({
    title: t('nativeProcesses.archive'), message: t('nativeProcesses.confirmArchive'),
    ok: { label: t('nativeProcesses.archive'), color: 'negative', flat: false },
    cancel: { label: t('processes.closeWindow'), color: 'primary', outline: false },
  }).onOk(() => { if (token === generation) void archive(true) })
    .onDismiss(() => { if (archiveDialog === dialog) archiveDialog = null })
  archiveDialog = dialog
}
async function archive(archived: boolean, confirmedImpact?: string): Promise<void> {
  if (!definition.value || !canWrite.value || saving.value || archiving.value) return
  const token = generation
  archiving.value = true
  clearReport()
  try {
    const next = await service.archive(definition.value.code, archived, confirmedImpact)
    if (token === generation && definition.value) definition.value = { ...definition.value, archived: next.archived }
  } catch (cause) {
    if (token === generation && !confirmCallImpact(cause, 'archive', review => {
      if (token === generation) void archive(archived, review)
    })) report(cause, () => archive(archived))
  }
  finally { if (token === generation) archiving.value = false }
}
watch(() => props.code, () => {
  chatOpen.value = false; chatStarted.value = false
  archiveDialog?.hide(); archiveDialog = null; revisionDialog?.hide(); revisionDialog = null
  impactDialog?.hide(); impactDialog = null
  saving.value = false; validating.value = false; archiving.value = false; deletingRevision.value = false
  void load()
}, { immediate: true })
watch([editable, humanSourceAgentId, loading], () => { clearHumans(); void loadHumans() }, { immediate: true })
onBeforeUnmount(() => { generation++; archiveDialog?.hide(); revisionDialog?.hide(); impactDialog?.hide(); clearHumans() })
</script>

<style scoped>
.process-validation-issues { max-height: 32dvh; overflow: auto; }
.process-node-bindings {
  display: flex;
  align-items: flex-start;
  gap: var(--process-field-gap);
}
.process-node-bindings > * {
  min-width: 0;
}
.process-node-bindings > .q-select {
  flex: 2;
}
.process-node-variables {
  flex: 3;
}
@media (max-width: 1023.98px) {
  .process-node-bindings { display: grid; grid-template-columns: minmax(0, 1fr); }
}
.process-editor-workspace { display: grid; grid-template-columns: minmax(0, 1fr); align-items: start; gap: 16px; }
.process-editor-workspace--chat { grid-template-columns: minmax(0, 1fr) minmax(300px, 34%); }
.editor-content { display: flex; flex-direction: column; gap: 16px; min-width: 0; }
/* The dense sharing field loads asynchronously above the diagram. */
.process-sharing-field { display: grid; grid-template-columns: minmax(0, 1fr); grid-template-rows: minmax(40px, auto); }
/* The shared loading view normally occupies 80px. Keep the diagram still
   during a slow download and let errors and actual grants grow as needed. */
.process-sharing-field > :deep(.async-view-state[aria-busy="true"]) { min-height: 40px; padding-block: 8px; }
.process-editor-chat {
  height: min(72dvh, 800px);
  position: sticky;
  top: 16px;
  border: 1px solid color-mix(in srgb, currentColor 20%, transparent);
  border-radius: 10px;
  overflow: hidden;
  container-type: inline-size;
}
.process-mobile-chat { display: flex; flex-direction: column; height: min(88dvh, 800px); width: 560px; }
.process-mobile-chat-host { flex: 1; min-height: 0; padding: 0; }
.process-chat-context { overflow-wrap: anywhere; }
@container (max-width: 440px) {
  .process-editor-chat :deep(.composer-layout) { grid-template-columns: 80px minmax(0, 1fr); }
  .process-editor-chat :deep(.attachment-empty-copy) { display: none; }
}
.editor-workspace { display: grid; grid-template-columns: minmax(0, 1fr); gap: 20px; align-items: start; }
.editor-diagram { min-width: 0; }
.history-workspace { display: grid; grid-template-columns: 240px minmax(0, 1fr); gap: 16px; align-items: start; }
.history-list { min-width: 0; max-height: 640px; }
.history-list :deep(td.history-revision-cell) { padding: 0; }
.history-list :deep(.q-table__top), .history-list :deep(.q-table__bottom) { flex-shrink: 0; }
.history-list :deep(.q-table__control:has(> .q-table__select) > span) { display: none; }
.history-comparison { min-width: 0; }
.history-revision-selected { background: var(--solaire-blue-light); }
:global(body.body--dark) .history-revision-selected { background: var(--solaire-blue-dark); }
.history-state { min-height: 240px; display: flex; justify-content: center; align-items: center; padding: 24px; text-align: center; }
@media (max-width: 1023.98px) {
  .history-workspace { grid-template-columns: minmax(0, 1fr); }
  .history-list { max-height: 340px; }
}
</style>
