<template>
  <q-page
    class="messenger-page"
    :class="{ 'messenger-page--dark': $q.dark.isActive, 'q-dark': $q.dark.isActive, 'messenger-page--home': !store.selectedRoom }"
    :style-fn="chatPageStyle"
  >
    <q-banner v-if="store.status && !store.enabled" class="bg-warning text-dark q-ma-md" rounded>{{ t('chat.disabled') }}</q-banner>
    <q-inner-loading :showing="store.loading" />
    <div ref="messengerGrid" v-if="store.enabled" class="messenger-grid" :class="{ 'messenger-grid--empty': !store.selectedRoom, 'messenger-grid--resizing': resizingColumns, 'messenger-grid--document': integratedWorkspace }" :style="messengerGridStyle">
      <main v-if="!store.selectedRoom" class="chat-home q-pa-md">
        <PageHeader help-key="chat" :help-text="t('contextHelpPages.chat')" :icon="navigationIcon('forum')" :title="t('nav.chat')" :description="t('nav.chat_desc')" />
        <q-tabs v-if="showHomeTabs" v-model="homeTab" active-color="primary" align="justify" dense no-caps class="chat-home-tabs q-mb-md" :aria-label="t('nav.chat')">
          <q-tab id="chat-home-conversations-tab" name="conversations" :label="t('chat.conversations')" aria-controls="chat-home-conversations" />
          <q-tab id="chat-home-agents-tab" name="agents" :label="t('chat.home.agentsTab')" aria-controls="chat-home-agents" />
        </q-tabs>
        <div class="chat-home-content">
          <section id="chat-home-conversations" v-show="!showHomeTabs || homeTab === 'conversations'"
            :role="showHomeTabs ? 'tabpanel' : undefined"
            :aria-labelledby="showHomeTabs ? 'chat-home-conversations-tab' : undefined"
            :aria-label="showHomeTabs ? undefined : t('chat.conversations')">
            <div class="chat-home-list-header">
              <h2>{{ t('chat.conversations') }}</h2>
              <q-btn v-if="store.viewerAgentId === null" :outline="!homeUnreadOnly" color="primary" no-caps :aria-label="t('chat.home.unreadConversations')" :aria-pressed="homeUnreadOnly" @click="toggleUnreadConversations">
                <span>{{ t('chat.home.unreadConversations') }}</span>
                <q-badge v-if="inboxStore.unreadCount > 0" color="secondary" class="q-ml-sm" :label="inboxStore.unreadCount > 99 ? '99+' : String(inboxStore.unreadCount)" />
                <q-tooltip>{{ t('chat.home.unreadHint') }}</q-tooltip>
              </q-btn>
            </div>
            <RoomList :search-value="roomSearch" cards :show-filters="!homeUnreadOnly" :rooms="homeRooms" :can-create="canCreateRoom" :can-impersonate="canImpersonate" :viewer-agent-id="store.viewerAgentId" :viewer-agents="viewerAgents" :include-external="store.includeExternalRooms" :include-archived="store.includeArchivedRooms" :has-more="false" :loading-more="loadingHomeRooms" :error="homeRoomsError" @select="selectRoom" @changed="roomUpdated" @search="searchRooms" @toggle-external="toggleExternalRooms" @toggle-archived="toggleArchivedRooms" @view-agent="changeViewerAgent">
              <template #participant-filter>
                <ChatParticipantFilter v-model="homeParticipant" :viewer-agent-id="store.viewerAgentId" />
              </template>
            </RoomList>
            <div v-if="homeRoomsError" role="alert" class="q-mt-md">
              {{ t('chat.error') }} <q-btn outline color="primary"  :label="t('chat.home.retry')" @click="homeRoomsRevision++" />
            </div>
            <ListPagination v-model:page="homeRoomsPage" v-model:page-size="homeRoomsPageSize" :total="homeRoomsTotal" :loading="loadingHomeRooms" :label="t('chat.home.conversationPages')" :page-size-label="t('chat.home.perPage')" />
          </section>
          <section v-if="canCreateRoom" id="chat-home-agents" v-show="!showHomeTabs || homeTab === 'agents'"
            :role="showHomeTabs ? 'tabpanel' : undefined" :aria-labelledby="showHomeTabs ? 'chat-home-agents-tab' : undefined">
            <ChatWelcome :agents="homeAgents" :working-agent-ids="workingAgentIds" :can-create="canCreateRoom" :loading="loadingRecipients" :error="recipientsError" @create="openCreate" @retry="recipientsRevision++">
              <template #pagination><ListPagination v-model:page="agentsPage" v-model:page-size="agentsPageSize" :total="agentsTotal" :loading="loadingRecipients" :label="t('chat.home.agentPages')" :page-size-label="t('chat.home.perPage')" /></template>
            </ChatWelcome>
          </section>
        </div>
      </main>
      <section v-if="store.selectedRoom" class="chat-workspace" :class="{ 'mobile-hidden': $q.screen.lt.md && mobileView !== 'conversation' }">
        <div ref="documentWorkspace" class="chat-workspace-content" :class="{ 'chat-workspace-content--document': integratedWorkspace, 'chat-workspace-content--rows': effectiveDocumentLayout === 'rows', 'chat-workspace-content--resizing': resizingDocument }" :style="documentWorkspaceStyle">
      <main ref="conversationPane" class="conversation-pane">
        <template v-if="store.selectedRoom">
          <q-toolbar class="conversation-toolbar">
            <q-btn v-if="!integratedWorkspace && $q.screen.lt.md" flat round dense icon="arrow_back" :aria-label="t('chat.details')" @click="mobileView = 'details'" />
            <InternalAgentAvatar :agent-id="store.selectedRoom.agent_id" :name="store.selectedRoom.agent_name" size="36px" class="q-ml-xs" />
            <q-toolbar-title class="conversation-title">{{ store.selectedRoom.label }}</q-toolbar-title>
            <StatusBadge
              v-if="deepRoom?.enabled" role="status" class="q-mr-sm"
              tone="active" :label="t('chat.deep.mode')"
              :title="canWriteSelectedRoom ? t('chat.deep.toggleHint', { command: '@deep' }) : undefined"
            />
            <q-btn flat round dense size="xs" icon="content_copy" class="room-id-copy" :aria-label="t('chat.copyRoomId')" :title="store.selectedRoom.id" @click="copyRoomId"><q-tooltip>{{ store.selectedRoom.id }}</q-tooltip></q-btn><q-badge v-if="store.selectedRoom.source" outline color="grey-7" :label="t(sourceTranslationKey(store.selectedRoom.source))" /><q-chip v-if="!canWriteSelectedRoom" dense outline color="grey-7" icon="lock" class="read-only-chip">{{ t('chat.readOnly') }}</q-chip><q-btn v-if="(inboxStore.pushSupported && inboxStore.pushAvailable) || canWriteSelectedRoom" flat round :icon="store.selectedRoom.muted ? 'notifications_off' : 'notifications'" :aria-label="t('chat.notifications.settings')">
              <q-tooltip>{{ t('chat.notifications.settings') }}</q-tooltip>
              <q-menu>
                <q-list style="min-width: 260px">
                  <q-item v-if="inboxStore.pushSupported && inboxStore.pushAvailable" clickable v-close-popup :disable="inboxStore.loading" @click="toggleDeviceNotifications">
                    <q-item-section avatar><q-icon name="devices" /></q-item-section>
                    <q-item-section>{{ t(inboxStore.subscribed ? 'chat.notifications.disableDevice' : 'chat.notifications.enableDevice') }}</q-item-section>
                  </q-item>
                  <q-item v-if="canWriteSelectedRoom" clickable v-close-popup @click="toggleMute">
                    <q-item-section avatar><q-icon :name="store.selectedRoom.muted ? 'notifications_active' : 'notifications_off'" /></q-item-section>
                    <q-item-section>{{ t(store.selectedRoom.muted ? 'chat.notifications.enableConversation' : 'chat.notifications.disableConversation') }}</q-item-section>
                  </q-item>
                </q-list>
              </q-menu>
            </q-btn><q-btn v-if="canCustomizeSelectedRoom" flat round icon="settings" :aria-label="t('chat.roomPreferences.open')" @click="preferencesDialog=true" /><VoiceCallPanel v-if="store.viewerAgentId === null && store.selectedRoom.agent_active && canCall && store.callAvailable" :room-id="store.selectedRoom.id" :language="locale" :active-call-id="store.activeCall?.call_id" :stopping-call-id="store.stoppingCallId" :ended-call-id="store.endedCallId" :mobile="$q.screen.lt.md" @error="reportError" @starting="store.prepareCallStart" @stopping="store.markCallStopping" @ended="refreshAfterCallEnded" /></q-toolbar>
          <div class="message-scroll-zone">
            <q-scroll-area ref="messageScrollArea" class="message-scroll" @scroll="onMessageScroll" @wheel.passive="beginConversationHistoryNavigation" @touchstart.passive="beginConversationHistoryNavigation"><div v-if="store.loadingOlderMessages" class="history-loader"><q-spinner color="primary" size="20px" /></div><MessageTimeline ref="messageTimeline" :room-id="store.selectedRoom.id" :messages="store.messages" :activity="store.activity" :live-round="store.liveRound" :pending-transcriptions="store.pendingVoiceTranscriptions" :deep-submissions="deepRoom?.submissions" :deep-events="deepEvents" :can-fork-deep="canCreateRoom" :forking-deep="forkingDeep" @deep-fork="forkDeep" @deep-stop="stopDeep" @deep-inspect="deep.openActivity" :agent-id="store.selectedRoom.agent_id" :agent-name="store.selectedRoom.agent_name" :loading="store.loadingSelectedRoom" :viewer-agent-id="store.viewerAgentId" :show-agent-avatars="!store.selectedRoom.source" :allow-reply="canWriteSelectedRoom" @controlled="store.refreshSelected" :can-insert-mcp-table="canInsertMcpTable" @insert-mcp-table="insertMcpTable" :can-read-documents="canReadDocuments" :can-edit-documents="canEditDocuments" @open-document="openConversationDocument" @open-repository="openRepository" @open-directory="openDirectory" @reply="message => replyingTo = message" @topic-changed="refreshMessageTopics" @history-navigation="beginConversationHistoryNavigation" @block-rendered="scrollRenderedConversationToBottom" @layout-changed="keepConversationAtBottom" @message-visible="markVisibleMessageRead" /></q-scroll-area>
            <ScrollToBottomButton :visible="showScrollToBottom" @click="scrollConversationToBottom" />
          </div>
          <template v-if="canWriteSelectedRoom"><q-separator /><Composer ref="composer" :before-send="prepareMessage" :room-id="store.selectedRoom.id" :agent-id="store.selectedRoom.agent_id" :sending="store.sending" :commands="composerCommands" :deep-mode="deepRoom?.enabled" :reply-to="replyingTo" :topic-id="selectedTopicId" :can-select-topic="canSelectTopic" :max-attachment-bytes="store.status?.max_attachment_bytes ?? 0" @send="sendMessage" @cancel-reply="replyingTo=null" @update:topic-id="selectedTopicId=$event" @error="reportError" /></template>
        </template>
      </main>
          <div v-if="integratedWorkspace" class="document-resizer" :class="{ 'document-resizer--rows': effectiveDocumentLayout === 'rows' }"
            role="separator" tabindex="0" :aria-label="t(selectedCodeId ? 'code.resize' : 'chat.resizeDocument')"
            :aria-orientation="effectiveDocumentLayout === 'rows' ? 'horizontal' : 'vertical'"
            :aria-valuenow="documentChatRatio" :aria-valuemin="documentRatioLimits[0]" :aria-valuemax="documentRatioLimits[1]"
            @pointerdown="startDocumentResize" @pointermove="moveDocumentResize" @pointerup="finishDocumentResize"
            @pointercancel="finishDocumentResize" @lostpointercapture="finishDocumentResize" @keydown="resizeDocumentWithKeyboard"
          ><span class="column-resizer-handle"><q-icon name="drag_indicator" size="16px" /></span></div>
          <ChatDocumentPane v-if="integratedDocument" ref="documentPane" :document="integratedDocument" :agent-id="selectedDocumentAgentId" :editable="canEditDocuments"
            :initial-document="selectedDocumentSeed" :can-go-back="!documentNavigationBusy && documentHistory.canGoBack.value" :can-go-forward="!documentNavigationBusy && documentHistory.canGoForward.value"
            @back="navigateDocumentHistory(-1)" @forward="navigateDocumentHistory(1)" @available="onDocumentAvailable" @unavailable="displayedDocumentId = null" @deleted="onDocumentDeleted" @close="selectedDocument = null">
            <template #actions>
              <q-btn flat round dense icon="view_column" :aria-label="t('chat.documentColumns')" :aria-pressed="effectiveDocumentLayout === 'columns'" :color="effectiveDocumentLayout === 'columns' ? 'primary' : undefined" @click="documentLayout = 'columns'"><q-tooltip>{{ t('chat.documentColumns') }}</q-tooltip></q-btn>
              <q-btn flat round dense icon="view_agenda" :aria-label="t('chat.documentRows')" :aria-pressed="effectiveDocumentLayout === 'rows'" :color="effectiveDocumentLayout === 'rows' ? 'primary' : undefined" @click="documentLayout = 'rows'"><q-tooltip>{{ t('chat.documentRows') }}</q-tooltip></q-btn>
            </template>
          </ChatDocumentPane>
          <CodeWorkspacePane v-if="!$q.screen.lt.md && selectedCodeId" :workspace-id="selectedCodeId" @hide="selectedWorkTarget = null">
            <template #actions>
              <q-btn flat round dense icon="view_column" :aria-label="t('code.columns')" :aria-pressed="effectiveDocumentLayout === 'columns'" @click="documentLayout = 'columns'" />
              <q-btn flat round dense icon="view_agenda" :aria-label="t('code.rows')" :aria-pressed="effectiveDocumentLayout === 'rows'" @click="documentLayout = 'rows'" />
            </template>
          </CodeWorkspacePane>
        </div>
      </section>
      <div
        v-if="store.selectedRoom && sidebarVisible"
        class="column-resizer"
        role="separator"
        tabindex="0"
        aria-orientation="vertical"
        :aria-label="t('chat.resizeColumns')"
        :aria-valuenow="Math.round(conversationRatio)"
        @pointerdown="startColumnResize"
        @pointermove="moveColumnResize"
        @pointerup="finishColumnResize"
        @pointercancel="finishColumnResize"
        @lostpointercapture="finishColumnResize"
        @keydown="resizeColumnsWithKeyboard"
      ><span class="column-resizer-handle"><q-icon name="drag_indicator" size="16px" /></span></div>
      <aside v-if="store.selectedRoom" id="chat-details" v-show="!$q.screen.lt.md || sidebarVisible" class="details-pane">
        <q-toolbar v-if="$q.screen.lt.md && store.selectedRoom" class="sidebar-mobile-toolbar"><q-btn flat round dense icon="arrow_back" :aria-label="t('chat.backToConversation')" @click="mobileView='conversation'" /><q-toolbar-title>{{ t('chat.details') }}</q-toolbar-title></q-toolbar>
        <q-toolbar class="sidebar-home-toolbar">
          <q-btn
            outline rounded color="primary"
            :to="{ path: route.path, query: { ...route.query, room: undefined }, hash: route.hash }"
            :aria-label="t('chat.home.back')"
          >
            <q-icon name="arrow_back" aria-hidden="true" />
            <q-icon name="grid_view" class="q-ml-xs" aria-hidden="true" />
            <q-tooltip>{{ t('chat.home.back') }}</q-tooltip>
          </q-btn>
        </q-toolbar>
        <ContextHelp help-key="chat" :text="t('contextHelpPages.chat')" />
        <q-list id="chat-sidebar-content" v-show="sidebarVisible || !store.selectedRoom" class="sidebar-accordion" :class="{ 'sidebar-accordion--empty': !store.selectedRoom }">
          <q-expansion-item v-if="store.selectedRoom" v-model="conversationsExpanded" dense-toggle expand-separator icon="forum" :label="t('chat.conversations')" class="sidebar-accordion-item" :class="{ 'sidebar-accordion-item--open': conversationsExpanded }" header-class="sidebar-accordion-header">
            <template #header>
              <q-item-section avatar><q-icon name="forum" /></q-item-section>
              <q-item-section>{{ t('chat.conversations') }}</q-item-section>
              <q-item-section side>
                <div class="row no-wrap">
                  <q-btn flat round dense icon="filter_list" class="room-list-options" :color="roomFiltersVisible ? 'primary' : undefined" :aria-label="t('chat.listOptions')" :aria-expanded="roomFiltersVisible" aria-controls="chat-room-filters" @click.stop="toggleRoomFilters" @keydown.stop><q-tooltip>{{ t('chat.listOptions') }}</q-tooltip></q-btn>
                  <q-btn v-if="canCreateRoom" flat round dense color="primary" icon="add" :aria-label="t('chat.newRoom')" @click.stop="openCreate()" @keydown.stop><q-tooltip>{{ t('chat.newRoom') }}</q-tooltip></q-btn>
                </div>
              </q-item-section>
            </template>
            <div class="sidebar-section-content"><RoomList :search-value="roomSearch" :show-filters="roomFiltersVisible" :rooms="store.rooms" :selected-id="store.selectedRoom?.id" :can-create="canCreateRoom" :can-impersonate="canImpersonate" :viewer-agent-id="store.viewerAgentId" :viewer-agents="viewerAgents" :include-external="store.includeExternalRooms" :include-archived="store.includeArchivedRooms" :has-more="store.hasMoreRooms" :loading-more="store.loadingMoreRooms" @select="selectRoom" @changed="roomUpdated" @search="searchRooms" @toggle-external="toggleExternalRooms" @toggle-archived="toggleArchivedRooms" @load-more="loadMoreRooms" @view-agent="changeViewerAgent" @create="openCreate" /></div>
          </q-expansion-item>
          <q-expansion-item v-if="deepRoom?.submissions.length || deepError" dense-toggle expand-separator icon="timeline" :label="t('chat.deep.activity')" class="sidebar-accordion-item" header-class="sidebar-accordion-header">
            <div v-if="deepError" role="alert" class="q-pa-sm">{{ t('chat.deep.unavailable') }}</div>
            <q-tabs v-else v-model="deepFilter" dense align="left">
              <q-tab name="all" :label="t('chat.deep.all')" />
              <q-tab name="running" :label="t('chat.deep.running')" />
              <q-tab name="errors" :label="t('chat.deep.errors')" />
              <q-tab name="approvals" :label="t('chat.deep.approval')" />
            </q-tabs>
            <q-list dense>
              <q-item v-for="item in deepActivityItems" :key="item.id" clickable @click="goToDeep(item.message_id, item.id)">
                <q-item-section>
                  <q-item-label lines="1">{{ deepInputLabels[item.message_id] || t('chat.deep.activity') }}</q-item-label>
                  <q-item-label caption>{{ t(`chat.deep.${item.state}`) }}</q-item-label>
                </q-item-section>
              </q-item>
            </q-list>
          </q-expansion-item>
          <q-expansion-item v-if="store.selectedRoom" v-model="documentsExpanded" dense-toggle expand-separator icon="description" :label="t('chat.workingDocuments')" class="sidebar-accordion-item" :class="{ 'sidebar-accordion-item--open': documentsExpanded }" header-class="sidebar-accordion-header">
            <template #header>
              <q-item-section avatar><q-icon name="description" /></q-item-section>
              <q-item-section>{{ t('chat.workingDocuments') }}</q-item-section>
              <q-item-section v-if="canReadDocuments && store.viewerAgentId === null" side>
                <q-btn flat round dense icon="search" :aria-label="t('chat.searchDocuments')" @click.stop="documentSearchOpen = true" @keydown.stop>
                  <q-tooltip>{{ t('chat.searchDocuments') }}</q-tooltip>
                </q-btn>
              </q-item-section>
              <q-item-section v-if="canReadDocuments && canEditDocuments" side>
                <q-btn flat round dense color="primary" icon="add" :aria-label="t('chat.createDocument')" @click.stop="conversationDocumentsPanel?.openCreateDocument()" @keydown.stop>
                  <q-tooltip>{{ t('chat.createDocument') }}</q-tooltip>
                </q-btn>
              </q-item-section>
            </template>
            <div class="sidebar-section-content"><ConversationDocumentsPanel embedded :displayed-document-id="selectedDocument?.id === displayedDocumentId ? displayedDocumentId : null" @has-items="documentsExpanded = $event" @open="openConversationDocument" @deleted="onDocumentDeleted" ref="conversationDocumentsPanel" :room-id="store.selectedRoom.id" :from-message-id="visibleFromMessageId" :conversation-agent-id="store.selectedRoom.agent_id" :viewer-agent-id="store.viewerAgentId" :can-read="canReadDocuments" :can-edit="canEditDocuments" /></div>
          </q-expansion-item>
          <q-expansion-item v-if="store.selectedRoom && privilegeStore.hasPrivilege('CODE_ACCESS')" v-model="repositoriesExpanded" dense-toggle expand-separator icon="code" :label="t('code.repositories')" class="sidebar-accordion-item" :class="{ 'sidebar-accordion-item--open': repositoriesExpanded }" header-class="sidebar-accordion-header">
            <template #header>
              <q-item-section avatar><q-icon name="code" /></q-item-section>
              <q-item-section>{{ t('code.repositories') }}</q-item-section>
              <q-item-section v-if="store.viewerAgentId === null" side>
                <q-btn flat round dense icon="refresh" :aria-label="t('code.refreshRepositories')" :loading="repositoryBrowser?.loading" @click.stop="refreshRepositories" @keydown.stop>
                  <q-tooltip>{{ t('code.refreshRepositories') }}</q-tooltip>
                </q-btn>
              </q-item-section>
            </template>
            <div class="sidebar-section-content">
              <RepositoryBrowser v-if="repositoriesExpanded" ref="repositoryBrowser" :room-id="store.selectedRoom.id" :repositories="repositories" :active-path="activeRepositoryPath" :can-discover="store.viewerAgentId === null" @open="openRepository" @discover-open="openDetectedRepository" />
            </div>
          </q-expansion-item>
          <q-expansion-item v-if="store.selectedRoom" v-model="workItemsExpanded" dense-toggle expand-separator icon="account_tree" :label="t('chat.work_items')" class="sidebar-accordion-item" :class="{ 'sidebar-accordion-item--open': workItemsExpanded }" header-class="sidebar-accordion-header">
            <div class="sidebar-section-content"><AgentWorkItemsPanel @has-items="workItemsExpanded = $event" ref="agentWorkItemsPanel" embedded :room-id="store.selectedRoom.id" :from-message-id="visibleFromMessageId" :conversation-agent-id="store.selectedRoom.agent_id" :viewer-agent-id="store.viewerAgentId" :can-read="canReadWorkItems" /></div>
          </q-expansion-item>
          <q-expansion-item v-if="store.selectedRoom" v-model="processesExpanded" dense-toggle expand-separator icon="schema" :label="t('chat.processes')" class="sidebar-accordion-item" :class="{ 'sidebar-accordion-item--open': processesExpanded }" header-class="sidebar-accordion-header">
            <div class="sidebar-section-content"><ConversationProcessesPanel @has-items="processesExpanded = $event" ref="conversationProcessesPanel" :room-id="store.selectedRoom.id" :from-message-id="visibleFromMessageId" :viewer-agent-id="store.viewerAgentId" :can-read="canReadProcesses" /></div>
          </q-expansion-item>
        </q-list>
      </aside>
    </div>

    <RoomCreateDialog v-if="createDialog" v-model="createDialog" :agents="recipients.agents" :initial-agent-id="initialAgentId" :saving="creatingRoom" :can-edit-topic="canEditConversationTopic" @create="createRoom" />
    <RoomPreferencesDialog v-if="preferencesDialog" v-model="preferencesDialog" :room="store.selectedRoom" :saving="savingRoomPreferences" :archiving="archivingRoom" :can-edit-topic="canEditConversationTopic" @save="saveRoomPreferences" @archive="setRoomArchived" />
    <ConversationDocumentDialog ref="mobileDocument" v-model="mobileDocumentOpen" :document-id="selectedDocument?.id ?? null"
      :agent-id="selectedDocumentAgentId" :title="selectedDocument?.title ?? t('chat.workingDocument')" :editable="canEditDocuments" @changed="displayedDocumentId = $event.id" @unavailable="displayedDocumentId = null" @deleted="onDocumentDeleted" />
    <ChatDocumentSearchDialog v-if="documentSearchMounted && canReadDocuments && store.viewerAgentId === null" v-model="documentSearchOpen" @select="openLibraryDocument" />
    <q-dialog v-model="mobileCodeOpen" maximized>
      <q-card><CodeWorkspacePane v-if="selectedCodeId" :workspace-id="selectedCodeId" @hide="selectedWorkTarget = null" /></q-card>
    </q-dialog>
  </q-page>
</template>

<script setup lang="ts">
import { ContextHelp, PageHeader, StatusBadge } from '@/core/util'
import { navigationIcon } from '@/core/navigation'
import { computed, nextTick, onBeforeUnmount, onMounted, provide, ref, shallowRef, useTemplateRef, watch } from 'vue'
import { copyToClipboard, useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'
import { useRoute, useRouter } from 'vue-router'
import { apiErrorDetail, sessionGeneration } from '@/core/api'
import { websocket } from '@/core/websocket'
import { privileges } from '@/core/authorize'
import { usePrivilegeStore } from '@/core/authorize/facade'
import RoomList from '../components/RoomList.vue'; import MessageTimeline from '../components/MessageTimeline.vue'; import Composer from '../components/Composer.vue'; import AgentWorkItemsPanel from '../components/AgentWorkItemsPanel.vue'; import VoiceCallPanel from '../components/VoiceCallPanel.vue'; import InternalAgentAvatar from '../components/InternalAgentAvatar.vue'
import { defineAsyncView } from '@/core/util/facade'
const RoomPreferencesDialog = defineAsyncView(() => import('../components/RoomPreferencesDialog.vue'))
import ScrollToBottomButton from '../components/ScrollToBottomButton.vue'
import { useDeepConversation } from '../useDeepConversation'
const RoomCreateDialog = defineAsyncView(() => import('../components/RoomCreateDialog.vue'))
import ChatWelcome from '../components/ChatWelcome.vue'
import ChatParticipantFilter from '../components/ChatParticipantFilter.vue'
import { useChatHomeActivity } from '../useChatHomeActivity'
import ConversationDocumentsPanel from '../components/ConversationDocumentsPanel.vue'
import ConversationDocumentDialog from '../components/ConversationDocumentDialog.vue'
import ConversationProcessesPanel from '../components/ConversationProcessesPanel.vue'
import ChatDocumentPane from '../components/ChatDocumentPane.vue'
import { CodeWorkspacePane, RepositoryBrowser, codeService, codeErrorTranslationKey, useCodeStore, type CodeWorkspace } from '../code'
const ChatDocumentSearchDialog = defineAsyncView(() => import('../components/ChatDocumentSearchDialog.vue'))
import { ListPagination, documentNavigationKey, resolveWorkingDocument, useDocumentHistory, type WorkingDocumentReference, type WorkingDocumentSnapshot } from '@/core/util'
import type { ChatParticipant, ConversationDocumentReference } from '../types'
import { useChatInboxStore } from '../stores/inbox'
import { sourceTranslationKey } from '../sourcePresentation'
import { useChatStore } from '../stores/chat'; import { chatService as service } from '../services/chatService'; import type { ChatViewerAgent, MessageTopicChange, MessengerMessage, MessengerRoom, ReasoningEffort, RecipientCatalog } from '../types'
import { useConversationVisibility } from '../useConversationVisibility'

const $q=useQuasar(); const {t,locale}=useI18n(); const route=useRoute(); const store=useChatStore(); const inboxStore=useChatInboxStore(); const privilegeStore=usePrivilegeStore(); const mobileView=ref<'conversation'|'details'>('details'); const createDialog=ref(false); const creatingRoom=ref(false); const preferencesDialog=ref(false); const savingRoomPreferences=ref(false); const archivingRoom=ref(false); const conversationsExpanded=ref(false); const workItemsExpanded=ref(false); const documentsExpanded=ref(false); const processesExpanded=ref(false); const recipients=ref<RecipientCatalog>({agents:[]}); const viewerAgents=ref<ChatViewerAgent[]>([]); const roomSearch=ref(''); const replyingTo=ref<MessengerMessage|null>(null); const selectedTopicId=ref<string|null>(null)
const roomFiltersVisible = ref(false)
const deep = useDeepConversation(() => {
  const room = store.selectedRoom
  return room && room.source === null && room.kind === 'direct' && store.viewerAgentId === null ? room.id : null
})
const { room: deepRoom, events: deepEvents, error: deepError } = deep
const forkingDeep = ref<string | null>(null)
const composerCommands = computed(() => deepRoom.value?.enabled
  && deepRoom.value.submissions.some(submission => submission.can_steer)
  ? [...store.commands, 'steer' as const] : store.commands)
const deepFilter = ref('all')
const messageTimeline = ref<InstanceType<typeof MessageTimeline> | null>(null)
const deepInputLabels = computed(() => Object.fromEntries(store.messages.map(item => [item.id, item.text])))
const deepActivityItems = computed(() => [...(deepRoom.value?.submissions ?? [])].reverse().filter(item => {
  if (deepFilter.value === 'running') return ['running', 'queued', 'steering'].includes(item.state)
  if (deepFilter.value === 'approvals') return item.approvals.length > 0
  return deepFilter.value !== 'errors' || item.state === 'failed' || item.state === 'interrupted'
}))

async function goToDeep(messageId: string, submissionId: string): Promise<void> {
  const roomId = store.selectedRoom?.id
  deep.openActivity(submissionId)
  mobileView.value = 'conversation'
  beginConversationHistoryNavigation()
  while (store.hasOlderMessages) {
    await nextTick()
    if (store.selectedRoom?.id !== roomId) return
    if (await messageTimeline.value?.goToDeepSubmission(submissionId)) return
    if (store.messages.some(message => message.id === messageId)) break
    const size = store.messages.length
    await store.loadOlderMessages()
    if (store.selectedRoom?.id !== roomId || store.messages.length === size) return
  }
  await nextTick()
  if (!await messageTimeline.value?.goToDeepSubmission(submissionId)) {
    await messageTimeline.value?.goToMessage(messageId)
  }
}

async function stopDeep(submissionId: string): Promise<void> {
  const roomId = store.selectedRoom?.id
  if (!roomId) return
  await report(async () => {
    await service.stopDeep(roomId, submissionId)
    if (store.selectedRoom?.id === roomId) deep.scheduleRefresh()
  })
}
async function forkDeep(submissionId: string): Promise<void> {
  const roomId = store.selectedRoom?.id
  if (!roomId || !canCreateRoom.value || forkingDeep.value) return
  forkingDeep.value = submissionId
  try {
    const branch = await service.forkDeep(roomId, submissionId)
    if (requestedRoomId(route.query.room) === roomId && store.viewerAgentId === null) {
      await selectRoom(branch)
    }
    homeRoomsRevision.value++
    await store.loadRooms()
  } catch (error) {
    reportError(error)
  } finally {
    forkingDeep.value = null
  }
}
const router = useRouter()
let chatReady = false
const initializingChat = ref(true)
let roomSelectionRequest = 0
let roomNavigationRequest = 0
function requestedRoomId(value: unknown): string | null {
  return typeof value === 'string' && value.length > 0 ? value : null
}
const removeRoomNavigationGuard = router.beforeEach(async (to, from) => {
  const request = ++roomNavigationRequest
  if (!chatReady || from.path !== route.path || to.path !== from.path
    || requestedRoomId(to.query.room) === requestedRoomId(from.query.room)) return
  const saved = await flushDisplayedDocument()
  if (request !== roomNavigationRequest) return
  if (!saved) {
    $q.notify({ type: 'negative', message: t('documents.autosaveError') })
    return false
  }
})
const initialAgentId = ref<number | null>(null)
const homeTab = ref<'conversations' | 'agents'>('conversations')
const homeParticipant = ref<ChatParticipant | null>(null)
const loadingRecipients = ref(false)
const recipientsError = ref(false)
const recipientsRevision = ref(0)
const homeAgents = ref<RecipientCatalog['agents']>([])
const agentsPage = ref(1)
const agentsPageSize = ref(50)
const agentsTotal = ref(0)
const homeRooms = ref<MessengerRoom[]>([])
const homeUnreadOnly = ref(false)
const homeRoomsPage = ref(1)
const homeRoomsPageSize = ref(50)
const homeRoomsTotal = ref(0)
const loadingHomeRooms = ref(false)
const homeRoomsError = ref(false)
const homeRoomsRevision = ref(0)
watch(agentsPageSize, () => { agentsPage.value = 1 }, { flush: 'sync' })
watch([homeRoomsPageSize, homeUnreadOnly, roomSearch, homeParticipant, () => store.viewerAgentId, () => store.includeExternalRooms, () => store.includeArchivedRooms], () => { homeRoomsPage.value = 1 }, { flush: 'sync' })
watch(() => store.viewerAgentId, () => {
  homeUnreadOnly.value = false
  homeParticipant.value = null
  homeTab.value = 'conversations'
}, { flush: 'sync' })
function toggleUnreadConversations(): void {
  roomSearch.value = ''
  homeUnreadOnly.value = !homeUnreadOnly.value
}
function toggleRoomFilters(): void {
  roomFiltersVisible.value = !roomFiltersVisible.value
  if (roomFiltersVisible.value) conversationsExpanded.value = true
  else if (!store.rooms.length) conversationsExpanded.value = false
}
type WorkTarget = { kind: 'document'; reference: WorkingDocumentReference } | { kind: 'code'; id: string }
const selectedWorkTarget = ref<WorkTarget | null>(null)
const selectedDocument = computed({
  get: () => selectedWorkTarget.value?.kind === 'document' ? selectedWorkTarget.value.reference : null,
  set: (reference: WorkingDocumentReference | null) => { selectedWorkTarget.value = reference ? { kind: 'document', reference } : null },
})
const selectedCodeId = computed(() => selectedWorkTarget.value?.kind === 'code' ? selectedWorkTarget.value.id : null)
const codeStore = useCodeStore()
const activeRepositoryPath = computed(() => codeStore.editors.find(item => item.session.workspace.id === selectedCodeId.value)?.session.workspace.label ?? null)
const repositories = ref<CodeWorkspace[]>([])
const repositoriesExpanded = ref(false)
const repositoryBrowser = ref<InstanceType<typeof RepositoryBrowser> | null>(null)
function refreshRepositories(): void {
  if (!repositoriesExpanded.value) repositoriesExpanded.value = true
  else void repositoryBrowser.value?.refresh()
}
const integratedWorkspace = computed(() => !$q.screen.lt.md && selectedWorkTarget.value !== null)
const mobileCodeOpen = computed({ get: () => $q.screen.lt.md && selectedCodeId.value !== null,
  set: (open: boolean) => { if (!open) selectedWorkTarget.value = null },
})
const selectedDocumentAgentId = ref<number | null>(null)
const selectedDocumentSeed = shallowRef<WorkingDocumentSnapshot | null>(null)
const documentHistory = useDocumentHistory({
  active: () => integratedDocument.value !== null,
  navigate: async (id, position) => {
    await navigateChatDocument(id, position)
    return selectedDocument.value?.id === id
  },
})
const documentNavigationBusy = ref(false)
let pendingHistoryPosition: number | undefined
const displayedDocumentId = ref<string | null>(null)
const documentPane = ref<InstanceType<typeof ChatDocumentPane> | null>(null)
const canInsertMcpTable = computed(() => store.viewerAgentId === null
  && Boolean(displayedDocumentId.value && documentPane.value?.canAppendHtml()))
async function insertMcpTable(html: string): Promise<void> {
  const pane = documentPane.value
  if (!pane || !canInsertMcpTable.value || !pane.appendHtml(html)) return
  if (!await pane.flush()) {
    $q.notify({ type: 'warning', message: t('chat.mcpResult.draft') })
  }
}
const mobileDocument = ref<InstanceType<typeof ConversationDocumentDialog> | null>(null)
watch([() => selectedDocument.value?.id, selectedDocumentAgentId], () => { displayedDocumentId.value = null }, { flush: 'sync' })
const documentSearchOpen = ref(false)
const documentSearchMounted = ref(false)
watch(documentSearchOpen, open => { if (open) documentSearchMounted.value = true })
const documentLayout = ref<'columns' | 'rows'>('columns')
const integratedDocument = computed(() => !$q.screen.lt.md && canReadDocuments.value ? selectedDocument.value : null)
const mobileDocumentOpen = computed({
  get: () => $q.screen.lt.md && canReadDocuments.value && selectedDocument.value !== null,
  set: (open: boolean) => { if (!open && $q.screen.lt.md) selectedDocument.value = null },
})
const documentWorkspace = ref<HTMLElement | null>(null)
const documentWorkspaceWidth = ref(0)
const minimumDocumentWidth = 560
const minimumChatWidth = 320
const effectiveDocumentLayout = computed(() => documentLayout.value === 'columns'
  && documentWorkspaceWidth.value < minimumChatWidth + 8 + minimumDocumentWidth ? 'rows' : documentLayout.value)
watch(documentWorkspace, (element, _previous, onCleanup) => {
  if (!element) return
  const measure = () => { documentWorkspaceWidth.value = element.getBoundingClientRect().width }
  const observer = new ResizeObserver(measure)
  observer.observe(element)
  measure()
  onCleanup(() => observer.disconnect())
}, { flush: 'post' })
const documentRatios = ref({ columns: 50, rows: 50 })
const documentRatioLimits = computed<[number, number]>(() => {
  if (effectiveDocumentLayout.value === 'rows') return [20, 80]
  const available = Math.max(1, documentWorkspaceWidth.value - 8)
  const maximum = Math.max(0, Math.min(80, (available - minimumDocumentWidth) / available * 100))
  return [Math.min(maximum, Math.max(20, minimumChatWidth / available * 100)), maximum]
})
const documentChatRatio = computed(() => {
  const [minimum, maximum] = documentRatioLimits.value
  return Math.min(maximum, Math.max(minimum, documentRatios.value[effectiveDocumentLayout.value]))
})
const documentWorkspaceStyle = computed(() => ({
  '--chat-share': `${documentChatRatio.value}fr`,
  '--document-share': `${100 - documentChatRatio.value}fr`,
  '--document-min-width': `${minimumDocumentWidth}px`,
}))
const resizingDocument = ref(false)
let documentResize: { pointerId: number; coordinate: number; ratio: number } | null = null
watch(effectiveDocumentLayout, () => { documentResize = null; resizingDocument.value = false })
function setDocumentChatRatio(value: number): void {
  const [minimum, maximum] = documentRatioLimits.value
  documentRatios.value[effectiveDocumentLayout.value] = Math.min(maximum, Math.max(minimum, value))
}
function startDocumentResize(event: PointerEvent): void {
  if (event.button !== 0 || !event.isPrimary) return
  documentResize = { pointerId: event.pointerId, coordinate: effectiveDocumentLayout.value === 'rows' ? event.clientY : event.clientX, ratio: documentChatRatio.value }
  resizingDocument.value = true
  const target = event.currentTarget as HTMLElement
  target.focus({ preventScroll: true })
  target.setPointerCapture(event.pointerId)
  event.preventDefault()
}
function moveDocumentResize(event: PointerEvent): void {
  const bounds = documentWorkspace.value?.getBoundingClientRect()
  if (!documentResize || documentResize.pointerId !== event.pointerId || !bounds) return
  const rows = effectiveDocumentLayout.value === 'rows'
  const distance = (rows ? event.clientY : event.clientX) - documentResize.coordinate
  setDocumentChatRatio(documentResize.ratio + distance / Math.max(1, (rows ? bounds.height : bounds.width) - 8) * 100)
}
function finishDocumentResize(event: PointerEvent): void {
  if (documentResize?.pointerId !== event.pointerId) return
  documentResize = null
  resizingDocument.value = false
  const target = event.currentTarget as HTMLElement
  if (target.hasPointerCapture(event.pointerId)) target.releasePointerCapture(event.pointerId)
}
function resizeDocumentWithKeyboard(event: KeyboardEvent): void {
  const [decrease, increase] = effectiveDocumentLayout.value === 'rows' ? ['ArrowUp', 'ArrowDown'] : ['ArrowLeft', 'ArrowRight']
  if (![decrease, increase, 'Home', 'End'].includes(event.key)) return
  event.preventDefault()
  setDocumentChatRatio(event.key === 'Home' ? 20 : event.key === 'End' ? 80 : documentChatRatio.value + (event.key === decrease ? -2 : 2))
}
const sidebarVisible = computed(() => !$q.screen.lt.md || mobileView.value === 'details')
async function openLibraryDocument(document: WorkingDocumentReference): Promise<void> {
  const request = ++documentDisplayRequest
  const roomId = store.selectedRoom?.id
  if (documentPane.value && !await documentPane.value.flush()) return
  if (mobileDocumentOpen.value && !await mobileDocument.value?.flush()) return
  if (request !== documentDisplayRequest || store.selectedRoom?.id !== roomId) return
  selectedDocumentAgentId.value = null
  selectedDocumentSeed.value = null
  pendingHistoryPosition = undefined
  selectedDocument.value = document
  mobileView.value = 'conversation'
}
async function openConversationDocument(document: Pick<ConversationDocumentReference, 'id' | 'label'>): Promise<void> {
  const request = ++documentDisplayRequest
  const roomId = store.selectedRoom?.id
  if (documentPane.value && !await documentPane.value.flush()) return
  if (mobileDocumentOpen.value && !await mobileDocument.value?.flush()) return
  if (request !== documentDisplayRequest || store.selectedRoom?.id !== roomId) return
  selectedDocumentAgentId.value = store.viewerAgentId ?? store.selectedRoom?.agent_id ?? null
  selectedDocumentSeed.value = null
  pendingHistoryPosition = undefined
  selectedDocument.value = { id: document.id, title: document.label }
  mobileView.value = 'conversation'
}
function onDocumentDeleted(documentId: string): void {
  documentHistory.forget(documentId)
  if (selectedDocument.value?.id !== documentId) return
  selectedDocument.value = null
  displayedDocumentId.value = null
  conversationDocumentsPanel.value?.removeDocument(documentId)
}
let documentDisplayRequest = 0
let documentPageDisposed = false
watch(() => store.selectedRoom?.id, () => { documentDisplayRequest += 1; documentNavigationBusy.value = false; documentHistory.reset() }, { flush: 'sync' })
watch(selectedWorkTarget, () => {
  documentDisplayRequest += 1
  documentNavigationBusy.value = false
  if (!selectedDocument.value) { documentHistory.reset(); pendingHistoryPosition = undefined; selectedDocumentSeed.value = null }
  if (selectedWorkTarget.value?.kind !== 'code') codeStore.hide()
}, { flush: 'sync' })
function onDocumentAvailable(id: string): void {
  if (id !== selectedDocument.value?.id) return
  displayedDocumentId.value = id
  documentHistory.record(id, pendingHistoryPosition)
  pendingHistoryPosition = undefined
}
async function flushDisplayedDocument(): Promise<boolean> {
  if (documentPane.value && !await documentPane.value.flush()) return false
  if (mobileDocumentOpen.value && !await mobileDocument.value?.flush()) return false
  return true
}
async function navigateChatDocument(id: string, historyPosition?: number): Promise<void> {
  if (!canReadDocuments.value || !store.selectedRoom) return
  const request = ++documentDisplayRequest, roomId = store.selectedRoom.id
  if (selectedDocument.value?.id === id) { documentHistory.record(id, historyPosition); documentNavigationBusy.value = false; return }
  const current = () => !documentPageDisposed && request === documentDisplayRequest && store.selectedRoom?.id === roomId && canReadDocuments.value
  documentNavigationBusy.value = true
  try {
    if (!await flushDisplayedDocument() || !current()) return
    const detail = await resolveWorkingDocument(id)
    if (!current() || !await flushDisplayedDocument() || !current()) return
    selectedDocumentSeed.value = detail.item
    selectedDocumentAgentId.value = detail.agentId
    pendingHistoryPosition = historyPosition
    selectedDocument.value = { id, title: detail.item.title }
    // The seed is already resolved; commit the visit before the router guard completes.
    documentHistory.record(id, historyPosition)
    pendingHistoryPosition = undefined
    mobileView.value = 'conversation'
  } catch (error) { if (current()) reportError(error) }
  finally { if (current()) documentNavigationBusy.value = false }
}
async function navigateDocumentHistory(direction: -1 | 1): Promise<void> {
  if (documentNavigationBusy.value) return
  const target = documentHistory.target(direction)
  if (target) await documentHistory.go(direction)
}
provide(documentNavigationKey, id => navigateChatDocument(id))
onBeforeUnmount(() => { documentPageDisposed = true; ++documentDisplayRequest })
async function openDirectory(uri: string, messageId: string): Promise<void> {
  const roomId = store.selectedRoom?.id
  if (!roomId || store.viewerAgentId !== null || !privilegeStore.hasPrivilege('CODE_ACCESS')) return
  await openRepository(uri, undefined, undefined, () => service.messageDirectoryRepository(roomId, messageId, uri))
}
async function openDetectedRepository(path: string): Promise<void> {
  const roomId = store.selectedRoom?.id
  if (!roomId || store.viewerAgentId !== null || !privilegeStore.hasPrivilege('CODE_ACCESS')) return
  await openRepository(path, undefined, undefined, () => codeService.register(roomId, path))
}
async function openRepository(id: string, file?: string, view?: string, resolve?: () => Promise<CodeWorkspace>): Promise<void> {
  const roomId = store.selectedRoom?.id
  const request = ++documentDisplayRequest
  try {
    if (documentPane.value && !await documentPane.value.flush()) return
    if (mobileDocumentOpen.value && !await mobileDocument.value?.flush()) return
    if (resolve) {
      const workspace = await resolve()
      if (request !== documentDisplayRequest || store.selectedRoom?.id !== roomId) return
      id = workspace.id
      repositories.value = [workspace, ...repositories.value.filter(item => item.id !== id)]
    }
    await codeStore.open(id, file, view)
    if (request !== documentDisplayRequest || store.selectedRoom?.id !== roomId) return
    selectedWorkTarget.value = { kind: 'code', id }
    mobileView.value = 'conversation'
  } catch (error) { $q.notify({ type: 'negative', message: t(codeErrorTranslationKey(error)) }) }
}
const repositorySequences = new Map<string, bigint>()
function onRepositoryShow(event: { data?: { room_id?: string; workspace_id?: string; file?: string; view?: string; sequence?: string } }): void {
  const room = store.selectedRoom
  if (!room || room.source || event.data?.room_id !== room.id || !event.data.workspace_id || store.viewerAgentId !== null) return
  if (!event.data.sequence || !/^\d+$/.test(event.data.sequence)) return
  const sequence = BigInt(event.data.sequence)
  if (sequence <= (repositorySequences.get(room.id) ?? 0n)) return
  repositorySequences.set(room.id, sequence)
  void openRepository(event.data.workspace_id, event.data.file, event.data.view)
  void codeService.list(room.id).then(items => { if (store.selectedRoom?.id === room.id) repositories.value = items }).catch(() => undefined)
}
watch(() => store.selectedRoom?.id, (roomId, _, onCleanup) => {
  repositories.value = []
  let stale = false
  onCleanup(() => { stale = true })
  if (roomId && privilegeStore.hasPrivilege('CODE_ACCESS')) void codeService.list(roomId).then(items => { if (!stale) repositories.value = items }).catch(() => undefined)
})
async function onDocumentShow(event: { data?: { room_id?: string; document_id?: string } }): Promise<void> {
  const room = store.selectedRoom
  const id = event.data?.document_id
  if (!room || room.source || event.data?.room_id !== room.id || !id || !canReadDocuments.value) return
  const request = ++documentDisplayRequest
  try {
    if (documentPane.value && !await documentPane.value.flush()) return
    if (mobileDocumentOpen.value && !await mobileDocument.value?.flush()) return
    if (request !== documentDisplayRequest || store.selectedRoom?.id !== room.id) return
    // Load through the existing viewer-authorized editor; the event grants no access.
    selectedDocumentAgentId.value = store.viewerAgentId ?? room.agent_id
    selectedDocumentSeed.value = null
    pendingHistoryPosition = undefined
    selectedDocument.value = { id, title: t('chat.workingDocument') }
    mobileView.value = 'conversation'
  } catch (error) {
    reportError(error)
  }
}
onMounted(() => websocket.onEvent('chat', 'document_show', onObservedEvent))
onMounted(() => websocket.onEvent('chat', 'repository_show', onRepositoryShow))
onBeforeUnmount(() => {
  codeStore.hide()
  websocket.offEvent('chat', 'repository_show', onRepositoryShow)
  documentDisplayRequest += 1
  websocket.offEvent('chat', 'document_show', onObservedEvent)
})
const conversationSurfaceVisible=computed(() => !$q.screen.lt.md || mobileView.value === 'conversation' || integratedDocument.value !== null)
const conversationPane = useTemplateRef<HTMLElement>('conversationPane')
const composer = useTemplateRef('composer')

function pasteIntoConversation(event: ClipboardEvent): void {
  if (event.defaultPrevented || !event.clipboardData?.files.length || !conversationSurfaceVisible.value) return
  const target = event.target
  if (!(target instanceof Element) || target.closest('input, textarea, select, [contenteditable], [role="textbox"]')) return
  // The browser targets the body when the user clicks a message without focusing a control.
  if (target !== document.body && !conversationPane.value?.contains(target)) return
  if (document.querySelector('[aria-modal="true"]')) return
  composer.value?.pasteAttachments(event)
}

const { markVisibleMessageRead } = useConversationVisibility({
  roomId: () => store.selectedRoom?.id ?? null,
  visible: () => conversationSurfaceVisible.value,
  canRead: () => !store.loadingSelectedRoom && store.viewerAgentId === null,
  markRead: id => store.markSelectedRoomRead(id),
  setDisplayedRoom: id => store.setDisplayedRoom(id),
})
type MessageScrollArea = { getScroll: () => { verticalSize: number }; setScrollPosition: (axis: 'vertical', offset: number, duration?: number) => void; setScrollPercentage: (axis: 'vertical', offset: number, duration?: number) => void }
type MessageScrollInfo = { verticalPosition: number; verticalSize: number; verticalContainerSize: number }
type BottomScrollablePanelHandle = { scrollToBottom: () => void }
const messageScrollArea=ref<MessageScrollArea|null>(null)
const agentWorkItemsPanel=ref<BottomScrollablePanelHandle|null>(null)
const conversationProcessesPanel=ref<BottomScrollablePanelHandle|null>(null)
const conversationDocumentsPanel=ref<(BottomScrollablePanelHandle & { openCreateDocument: () => void; removeDocument: (documentId: string) => void })|null>(null)
const messengerGrid=ref<HTMLElement|null>(null)
const conversationRatio=ref(68)
const resizingColumns=ref(false)
const showScrollToBottom=ref(false)
let resizingPointerId:number|null=null
let historyScrollEnabled=false
let restoringHistoryPosition=false
let followingConversationBottom=false
let historyNavigationRequested=false
let conversationScrollRevision=0
const conversationBottomThreshold=24
function chatPageStyle(offset:number,height:number):{height:string;minHeight:string}{const availableHeight=Math.max(0,height-offset);return{height:`${availableHeight}px`,minHeight:`${availableHeight}px`}}
const messengerGridStyle=computed(()=>store.selectedRoom ? {'--conversation-width':`clamp(420px, calc(${conversationRatio.value}% - ${8*conversationRatio.value/100}px), calc(100% - 328px))`} : undefined)
const visibleFromMessageId=computed(()=>store.messages.find(message=>!message.id.startsWith('pending:'))?.id ?? null)
function columnRatioLimits():[number,number]{const width=Math.max(1,(messengerGrid.value?.getBoundingClientRect().width??0)-8);const minimumConversation=Math.min(420,width*.6);const minimumDetails=Math.min(320,width*.4);return[minimumConversation/width*100,(width-minimumDetails)/width*100]}
function setConversationRatio(value:number){const[min,max]=columnRatioLimits();conversationRatio.value=Math.min(max,Math.max(min,value))}
function resizeColumnsAt(clientX:number){const bounds=messengerGrid.value?.getBoundingClientRect();if(!bounds)return;const available=Math.max(1,bounds.width-8);setConversationRatio((clientX-bounds.left)/available*100)}
function startColumnResize(event:PointerEvent){if($q.screen.lt.md)return;resizingPointerId=event.pointerId;resizingColumns.value=true;(event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);resizeColumnsAt(event.clientX);event.preventDefault()}
function moveColumnResize(event:PointerEvent){if(resizingPointerId!==event.pointerId)return;resizeColumnsAt(event.clientX)}
function finishColumnResize(event:PointerEvent){if(resizingPointerId!==event.pointerId)return;const target=event.currentTarget as HTMLElement;if(target.hasPointerCapture(event.pointerId))target.releasePointerCapture(event.pointerId);resizingPointerId=null;resizingColumns.value=false}
function resizeColumnsWithKeyboard(event:KeyboardEvent){if(event.key!=='ArrowLeft'&&event.key!=='ArrowRight')return;event.preventDefault();setConversationRatio(conversationRatio.value+(event.key==='ArrowLeft'?-2:2))}
const canManagePrivilege=computed(()=>privilegeStore.hasPrivilege(privileges.CHAT_MANAGE)); const canSend=computed(()=>privilegeStore.hasPrivilege(privileges.CHAT_SEND)); const canCall=computed(()=>privilegeStore.hasPrivilege(privileges.CHAT_CALL)); const canImpersonate=computed(()=>privilegeStore.hasPrivilege(privileges.CHAT_IMPERSONATE)); const canCreateRoom=computed(()=>canManagePrivilege.value&&store.viewerAgentId===null&&store.status?.chat_enabled===true); const canCustomizeSelectedRoom=computed(()=>store.viewerAgentId===null&&store.selectedRoom!==null); const canWriteSelectedRoom=computed(()=>canSend.value&&store.viewerAgentId===null&&store.selectedRoom?.writable===true); const canReadWorkItems=computed(()=>privilegeStore.hasPrivilege(privileges.WORK_ACCESS)||privilegeStore.hasPrivilege(privileges.WORK_EDIT)); const canReadDocuments=computed(()=>privilegeStore.hasPrivilege(privileges.DOCUMENT_ACCESS)||privilegeStore.hasPrivilege(privileges.DOCUMENT_EDIT)||privilegeStore.hasPrivilege(privileges.DOCUMENT_ADMIN)); const canEditDocuments=computed(()=>privilegeStore.hasPrivilege(privileges.DOCUMENT_EDIT)&&store.viewerAgentId===null); const canReadProcesses=computed(()=>privilegeStore.hasPrivilege(privileges.PROCESS_READ)||privilegeStore.hasPrivilege(privileges.PROCESS_LAUNCH)||privilegeStore.hasPrivilege(privileges.PROCESS_ADMIN)); const canSelectTopic=computed(()=>privilegeStore.hasPrivilege(privileges.TOPIC_ACCESS)||privilegeStore.hasPrivilege(privileges.TOPIC_EDIT))
const canEditConversationTopic=computed(()=>privilegeStore.hasPrivilege(privileges.TOPIC_EDIT)&&store.viewerAgentId===null)
// A deep link resolves its conversation before the home catalogues are needed.
// Once initialized, the home remains available after errors or a viewer change.
const homeVisible = computed(() => !store.selectedRoom && (!initializingChat.value || !requestedRoomId(route.query.room)))
const showHomeTabs = computed(() => $q.screen.lt.md && canCreateRoom.value)
const workingAgentIds = useChatHomeActivity(() => canCreateRoom.value && homeVisible.value, () => canReadWorkItems.value)
watch([canCreateRoom, homeVisible, recipientsRevision, agentsPage, agentsPageSize], ([canCreate, showHome], _, onCleanup) => {
  let cancelled = false
  onCleanup(() => { cancelled = true })
  loadingRecipients.value = false
  if (!canCreate || !showHome) return
  loadingRecipients.value = true
  recipientsError.value = false
  void service.recipientPage(agentsPage.value, agentsPageSize.value).then(result => {
    if (cancelled) return
    agentsTotal.value = result.total
    if (result.total <= 50) agentsPageSize.value = 50
    agentsPage.value = Math.min(agentsPage.value, Math.max(1, Math.ceil(result.total / agentsPageSize.value)))
    homeAgents.value = result.agents
  }).catch(() => {
    if (!cancelled) recipientsError.value = true
  }).finally(() => {
    if (!cancelled) loadingRecipients.value = false
  })
}, { immediate: true })
watch([() => store.enabled, homeVisible, () => store.rooms, roomSearch, homeParticipant,
  () => store.viewerAgentId, () => store.includeExternalRooms, () => store.includeArchivedRooms,
  homeRoomsPage, homeRoomsPageSize, homeRoomsRevision, homeUnreadOnly], (_, __, onCleanup) => {
  let cancelled = false
  onCleanup(() => { cancelled = true })
  loadingHomeRooms.value = false
  if (!store.enabled || !homeVisible.value) return
  loadingHomeRooms.value = true
  homeRoomsError.value = false
  homeRooms.value = []
  void service.rooms(homeRoomsPage.value, homeRoomsPageSize.value, roomSearch.value,
    store.viewerAgentId, homeUnreadOnly.value ? false : store.includeExternalRooms,
    !homeUnreadOnly.value && store.includeArchivedRooms, null, null, homeUnreadOnly.value, homeParticipant.value?.value).then(result => {
    if (cancelled) return
    homeRoomsTotal.value = result.total
    if (result.total <= 50) homeRoomsPageSize.value = 50
    homeRoomsPage.value = Math.min(homeRoomsPage.value, Math.max(1, Math.ceil(result.total / homeRoomsPageSize.value)))
    homeRooms.value = result.items
  }).catch(() => {
    if (!cancelled) homeRoomsError.value = true
  }).finally(() => {
    if (!cancelled) loadingHomeRooms.value = false
  })
}, { immediate: true })
watch([() => store.selectedRoom?.id, () => store.viewerAgentId], () => {
  selectedWorkTarget.value = null
  documentSearchOpen.value = false
})
watch(canReadDocuments, allowed => {
  if (!allowed && selectedWorkTarget.value?.kind === 'document') selectedDocument.value = null
  if (!allowed) documentSearchOpen.value = false
})
async function report(action:()=>Promise<void>){try{await action()}catch(error){$q.notify({type:'negative',message:apiErrorDetail(error) ?? t('chat.error')})}}
function reportError(error:unknown){$q.notify({type:'negative',message:apiErrorDetail(error) ?? t('chat.error')})}
async function copyRoomId():Promise<void>{const roomId=store.selectedRoom?.id;if(!roomId)return;try{await copyToClipboard(roomId);$q.notify({type:'positive',icon:'content_copy',message:t('chat.roomIdCopied'),timeout:1600})}catch{$q.notify({type:'negative',message:t('chat.copyRoomIdError')})}}
function refreshAfterCallEnded(){void store.refreshSelected().catch(()=>undefined)}
function refreshMessageTopics(change:MessageTopicChange){store.applyMessageTopicChange(change);void report(()=>store.refreshSelected())}
function nextAnimationFrame():Promise<void>{return new Promise<void>(resolve=>window.requestAnimationFrame(()=>resolve()))}
async function scrollInitialConversationToBottom(revision:number):Promise<void>{await nextTick();for(let attempt=0;attempt<3;attempt+=1){await nextAnimationFrame();if(revision!==conversationScrollRevision)return;const scroll=messageScrollArea.value;if(!scroll)return;scroll.setScrollPosition('vertical',scroll.getScroll().verticalSize,0)}}
function scrollConversationToBottom():void{conversationScrollRevision+=1;followingConversationBottom=true;historyNavigationRequested=false;showScrollToBottom.value=false;const scroll=messageScrollArea.value;if(scroll)scroll.setScrollPosition('vertical',scroll.getScroll().verticalSize,0)}
function beginConversationHistoryNavigation():void{conversationScrollRevision+=1;followingConversationBottom=false;historyScrollEnabled=true;historyNavigationRequested=true}
function keepConversationAtBottom():void{if(!followingConversationBottom)return;window.requestAnimationFrame(()=>{if(followingConversationBottom)messageScrollArea.value?.setScrollPercentage('vertical',1,0)})}
async function scrollRenderedConversationToBottom():Promise<void>{const revision=++conversationScrollRevision;followingConversationBottom=true;historyScrollEnabled=false;historyNavigationRequested=false;showScrollToBottom.value=false;await scrollInitialConversationToBottom(revision);await nextAnimationFrame();if(revision!==conversationScrollRevision)return;historyScrollEnabled=true}
async function scrollInitialChatZonesToBottom():Promise<void>{await scrollRenderedConversationToBottom();agentWorkItemsPanel.value?.scrollToBottom();conversationProcessesPanel.value?.scrollToBottom();conversationDocumentsPanel.value?.scrollToBottom()}
async function searchRooms(value:string){roomSearch.value=value;await report(()=>store.loadRooms(value))}
async function toggleExternalRooms(value:boolean){await report(()=>store.loadRooms(roomSearch.value,value))}
async function toggleArchivedRooms(value:boolean){await report(()=>store.loadRooms(roomSearch.value,store.includeExternalRooms,value))}
function loadMoreRooms(){void report(()=>store.loadMoreRooms())}
async function changeViewerAgent(value:number|null){replyingTo.value=null;selectedTopicId.value=null;await report(()=>store.setViewerAgent(value));mobileView.value='details'}
function roomUpdated(room: MessengerRoom): void {
  if (store.viewerAgentId !== null) return
  if (store.selectedRoom?.id === room.id) store.selectedRoom = room
  store.rooms = store.rooms.map(value => value.id === room.id ? room : value).filter(value => store.includeArchivedRooms || !value.archived)
  homeRooms.value = homeRooms.value.map(value => value.id === room.id ? room : value).filter(value => store.includeArchivedRooms || !value.archived)
  homeRoomsRevision.value++
  void report(() => store.loadRooms())
}
async function selectRoom(room: MessengerRoom): Promise<void> {
  if (requestedRoomId(route.query.room) === room.id) {
    mobileView.value = 'conversation'
    return
  }
  await report(async () => {
    await router.push({ path: route.path, query: { ...route.query, room: room.id }, hash: route.hash })
  })
}
async function selectRequestedRoom(initial = false): Promise<boolean> {
  const request = ++roomSelectionRequest
  const roomId = requestedRoomId(route.query.room)
  if (!roomId && initial) return false
  let room: MessengerRoom | null
  try {
    room = roomId ? store.rooms.find(item => item.id === roomId) ?? await service.room(roomId, store.viewerAgentId) : null
  } catch (error) {
    if (!documentPageDisposed && request === roomSelectionRequest && requestedRoomId(route.query.room) === roomId) throw error
    return false
  }
  if (documentPageDisposed || request !== roomSelectionRequest || requestedRoomId(route.query.room) !== roomId) return false
  followingConversationBottom = true
  historyScrollEnabled = false
  showScrollToBottom.value = false
  replyingTo.value = null
  selectedTopicId.value = null
  mobileView.value = room ? 'conversation' : 'details'
  await store.selectRoom(room)
  if (room && store.selectedRoom?.id === room.id) await scrollInitialChatZonesToBottom()
  return room !== null
}
async function prepareMessage(): Promise<boolean> {
  const roomId = store.selectedRoom?.id
  if (documentPane.value && !await documentPane.value.flush()) {
    $q.notify({type:'negative', message:t('documents.autosaveError')})
    return false
  }
  return store.selectedRoom?.id === roomId
}
async function sendMessage(text:string,files:File[]|undefined,reasoningEffortOverride:ReasoningEffort|undefined,workRequested:boolean,acknowledge:(accepted:boolean)=>void,resourceUris:string[],draft:{revision:number;clientMessageId:string}|undefined,expectedDeep:boolean){
  let accepted = false
  const roomId = store.selectedRoom?.id
  try {
    const documentId = integratedDocument.value?.id === displayedDocumentId.value
      ? displayedDocumentId.value : null
    accepted = await store.send(text,files,replyingTo.value?.id ?? null,selectedTopicId.value,reasoningEffortOverride ?? null,workRequested,documentId,locale.value,documentId ? documentPane.value?.captureFocus() ?? null : null, codeStore.active?.loaded && !codeStore.active.error ? selectedCodeId.value : null,resourceUris,draft,null,canSelectTopic.value ? 'composer_with_topic' : 'composer',expectedDeep)
    if (accepted && store.selectedRoom?.id === roomId) { replyingTo.value=null;selectedTopicId.value=null;deep.scheduleRefresh() }
  } catch (error) {
    if (deep.applyModeConflict(roomId, error)) {
      if (store.selectedRoom?.id === roomId) $q.notify({ type: 'warning', message: t('chat.deep.modeChanged') })
    } else reportError(error)
  }
  finally { acknowledge(accepted) }
}
async function onMessageScroll(info:MessageScrollInfo){const atBottom=info.verticalSize-info.verticalContainerSize-info.verticalPosition<=conversationBottomThreshold;showScrollToBottom.value=historyScrollEnabled&&!atBottom;if(!historyScrollEnabled||restoringHistoryPosition)return;if(atBottom&&(info.verticalPosition>120||!store.hasOlderMessages))void store.loadRecentMessages().catch(()=>undefined);if(!historyNavigationRequested||info.verticalPosition>120||store.loadingOlderMessages||!store.hasOlderMessages)return;restoringHistoryPosition=true;const roomId=store.selectedRoom?.id;const previousSize=info.verticalSize;const previousPosition=info.verticalPosition;try{await store.loadOlderMessages();await nextTick();if(store.selectedRoom?.id!==roomId)return;const currentSize=messageScrollArea.value?.getScroll().verticalSize ?? previousSize;messageScrollArea.value?.setScrollPosition('vertical',previousPosition+currentSize-previousSize);await nextAnimationFrame();await nextAnimationFrame()}finally{restoringHistoryPosition=false}}
async function openCreate(agentId?:number){if(!canCreateRoom.value)return;await report(async()=>{const result=agentId === undefined ? await service.recipients() : {agents:homeAgents.value};if(!canCreateRoom.value)return;recipients.value=result;initialAgentId.value=result.agents.some(agent=>agent.agent_id===agentId)?agentId??null:null;createDialog.value=true})}
async function createRoom(agentId:number,label:string,topicId:string|null,showLastMessage:boolean){creatingRoom.value=true;try{await report(async()=>{const room=await service.createRoom(agentId,label,topicId,showLastMessage);createDialog.value=false;await store.loadRooms();await selectRoom(room)})}finally{creatingRoom.value=false}}
async function saveRoomPreferences(label:string,showLastMessage:boolean,topicId:string|null){savingRoomPreferences.value=true;try{await store.updateRoomPreferences(label,showLastMessage);if(canEditConversationTopic.value&&topicId!==store.selectedRoom?.topic_id)await store.updateRoomTopic(topicId);preferencesDialog.value=false}catch(error){reportError(error)}finally{savingRoomPreferences.value=false}}
async function setRoomArchived(archived: boolean): Promise<void> {
  archivingRoom.value = true
  try {
    await store.setRoomArchived(archived)
    void inboxStore.refreshSummary().catch(() => undefined)
    preferencesDialog.value = false
    $q.notify({ type: 'positive', message: t(archived ? 'chat.roomPreferences.archived' : 'chat.roomPreferences.unarchived') })
  } catch (error) {
    reportError(error)
  } finally {
    archivingRoom.value = false
  }
}
async function toggleMute(){if(!store.selectedRoom)return;await report(async()=>{await service.setMuted(store.selectedRoom!.id,!store.selectedRoom!.muted);await store.refreshSelected()})}
async function toggleDeviceNotifications():Promise<void>{try{if(inboxStore.subscribed){await inboxStore.disablePush();$q.notify({type:'positive',message:t('chat.notifications.disabled')});return}const enabled=await inboxStore.enablePush();if(enabled)$q.notify({type:'positive',message:t('chat.notifications.enabled')});else if(inboxStore.permission==='denied')$q.notify({type:'warning',message:t('chat.notifications.denied')})}catch(error){reportError(error)}}
watch(() => store.rooms.length > 0, value => { conversationsExpanded.value = value || roomFiltersVisible.value }, { immediate: true })
watch(() => store.selectedRoom?.id ?? null, () => { selectedTopicId.value=null })
watch(
  () => route.query.room,
  value => {
    if (chatReady && store.enabled && store.selectedRoom?.id !== requestedRoomId(value)) {
      void report(() => selectRequestedRoom().then(() => undefined))
    }
  },
)
onMounted(() => {
  document.addEventListener('paste', pasteIntoConversation)
  void report(async () => {
    await store.initialize()
    if (documentPageDisposed) return
    if (canImpersonate.value) {
      const session = sessionGeneration()
      const current = () => !documentPageDisposed && canImpersonate.value && session === sessionGeneration()
      void service.viewerAgents().then(agents => {
        if (current()) viewerAgents.value = agents
      }).catch(error => { if (current()) reportError(error) })
    }
    chatReady = true
    const requestedRoomSelected = await selectRequestedRoom(true)
    if (!requestedRoomSelected && !requestedRoomId(route.query.room) && store.selectedRoom) {
      await router.replace({ path: route.path, query: { ...route.query, room: store.selectedRoom.id }, hash: route.hash })
      mobileView.value = 'conversation'
      await scrollInitialChatZonesToBottom()
    }
  }).finally(() => { initializingChat.value = false })
})
onBeforeUnmount(() => {
  document.removeEventListener('paste', pasteIntoConversation)
  chatReady = false
  ++roomSelectionRequest
  ++roomNavigationRequest
  removeRoomNavigationGuard()
  store.releaseSelectedRoom()
})
function onObservedEvent(event: { data?: { room_id?: string; document_id?: string } }): void { void onDocumentShow(event).catch(error => console.error('Live refresh failed', error)) }
</script>

<style scoped src="../conversationBackground.css"></style>

<style scoped>
.messenger-page :deep(:is(.disabled, [disabled])),
.messenger-page :deep(:is(.disabled, [disabled]) *) {
  cursor: default !important;
}

.messenger-page {
  --chat-surface: #fff;
  --chat-surface-raised: #fbfcfe;
  --chat-surface-soft: #f5f7fa;
  --chat-surface-hover: #f4f6fa;
  --chat-surface-selected: #e9efff;
  --chat-surface-sent: #e6efff;
  --chat-parameters-bg: #fff;
  --chat-border: rgba(35, 46, 66, .08);
  --chat-received-border: rgba(86, 105, 137, .2);
  --chat-border-strong: rgba(35, 46, 66, .14);
  --chat-text: #252b36;
  --chat-text-secondary: #596274;
  --chat-text-muted: #7c8798;
  --chat-text-subtle: #98a2b3;
  --chat-work-text-muted: #596274;
  --chat-work-text-subtle: #667085;
  --chat-shadow: rgba(35, 46, 66, .12);
  --chat-danger-soft: rgba(193, 0, 21, .05);
  --chat-thinking-bg: #fff2ce;
  --chat-thinking-text: #8c6417;
  overflow: hidden;
  color: var(--chat-text);
  background: var(--chat-page-bg);
  color-scheme: light;
}

.messenger-page--dark {
  --chat-surface: #1b1e23;
  --chat-surface-raised: #24282f;
  --chat-surface-soft: #22262c;
  --chat-surface-hover: #292d34;
  --chat-surface-selected: #253452;
  --chat-surface-sent: #1f365c;
  --chat-parameters-bg: #171a1f;
  --chat-border: rgba(255, 255, 255, .09);
  --chat-received-border: rgba(176, 191, 218, .22);
  --chat-border-strong: rgba(255, 255, 255, .15);
  --chat-text: #e7ebf2;
  --chat-text-secondary: #c3ccda;
  --chat-text-muted: #a2adbd;
  --chat-text-subtle: #8490a2;
  --chat-work-text-muted: #cbd3df;
  --chat-work-text-subtle: #b4bfce;
  --chat-shadow: rgba(0, 0, 0, .38);
  --chat-danger-soft: rgba(255, 82, 82, .08);
  --chat-thinking-bg: #40371f;
  --chat-thinking-text: #f0cf84;
  color-scheme: dark;
}

.messenger-grid {
  display: grid;
  grid-template-columns: var(--conversation-width, clamp(420px, calc(68% - 5.44px), calc(100% - 328px))) 8px minmax(320px, 1fr);
  height: 100%;
}
.messenger-grid--empty { display: block; width: 100%; min-width: 0; }
.messenger-page--home { background: var(--galaris-page-background); }
.chat-home { height: 100%; overflow-y: auto; }
.chat-home-content { min-width: 0; }
.chat-home-list-header { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 12px; margin-bottom: 12px; }
.chat-home-list-header h2 { margin: 0; font-size: 1.15rem; font-weight: 600; line-height: 1.4; }
.messenger-grid--resizing { cursor: col-resize; user-select: none; }
.messenger-grid--document { grid-template-columns: minmax(0, var(--conversation-width)) 8px minmax(240px, 1fr); }
.chat-workspace { display: flex; min-width: 0; min-height: 0; height: 100%; flex-direction: column; overflow: hidden; }
.chat-workspace-content { display: grid; flex: 1; min-height: 0; min-width: 0; grid-template-columns: minmax(0, 1fr); grid-template-rows: minmax(0, 1fr); }
.chat-workspace-content--document { grid-template-columns: minmax(0, var(--chat-share)) 8px minmax(var(--document-min-width), var(--document-share)); }
.chat-workspace-content--document.chat-workspace-content--rows { grid-template-columns: minmax(0, 1fr); grid-template-rows: minmax(0, var(--chat-share)) 8px minmax(0, var(--document-share)); }
.chat-workspace-content--resizing { user-select: none; cursor: col-resize; }
.chat-workspace-content--resizing.chat-workspace-content--rows { cursor: row-resize; }
.chat-workspace-content .conversation-pane { min-height: 0; }
.chat-workspace-content--document .conversation-toolbar { overflow-x: auto; }
.chat-workspace-content--document :deep(.composer-shell) { flex: 0 1 auto; min-height: 0; max-height: 45%; overflow: auto; }
.conversation-pane,
.details-pane { position: relative; display: flex; min-width: 0; height: 100%; flex-direction: column; overflow: hidden; }
.conversation-pane { background: var(--chat-page-bg); }
.column-resizer, .document-resizer { position: relative; z-index: 2; height: 100%; cursor: col-resize; touch-action: none; outline: none; background: color-mix(in srgb, var(--chat-border) 44%, transparent); }
.column-resizer::before, .document-resizer::before { position: absolute; inset: 0 auto 0 3px; width: 2px; background: var(--chat-border-strong); content: ""; transition: background-color .15s ease; }
.column-resizer:hover::before,
.column-resizer:focus-visible::before,
.messenger-grid--resizing .column-resizer::before,
.document-resizer:hover::before,
.document-resizer:focus-visible::before,
.chat-workspace-content--resizing .document-resizer::before { background: var(--q-primary); }
.column-resizer-handle { position: absolute; top: 50%; left: 50%; z-index: 1; display: flex; width: 20px; height: 42px; align-items: center; justify-content: center; transform: translate(-50%, -50%); border: 1px solid var(--chat-border-strong); border-radius: 10px; color: var(--chat-text-muted); background: var(--chat-surface-raised); box-shadow: 0 2px 8px var(--chat-shadow); }
.document-resizer--rows { cursor: row-resize; }
.document-resizer--rows::before { inset: 3px 0 auto; width: auto; height: 2px; }
.document-resizer--rows .column-resizer-handle { transform: translate(-50%, -50%) rotate(90deg); }
.details-pane { color: var(--chat-text); background: var(--chat-surface); }
.conversation-toolbar { flex: 0 0 auto; min-height: 54px; color: var(--chat-text); background: var(--chat-surface); border-bottom: 1px solid var(--chat-border); }
.conversation-title { color: var(--chat-text-secondary); font-size: .9rem; font-weight: 550; }
.room-id-copy { min-width: 22px; min-height: 22px; color: var(--chat-text-subtle); }
.room-id-copy :deep(.q-icon) { font-size: 13px; }
.room-id-copy:hover,
.room-id-copy:focus-visible { color: var(--q-primary); }
.message-scroll-zone { position: relative; flex: 1 1 auto; min-width: 0; min-height: 0; }
.message-scroll { width: 100%; height: 100%; min-width: 0; min-height: 0; }
.message-scroll :deep(.q-scrollarea__container) { overflow-x: hidden; overflow-anchor: none; }
.message-scroll :deep(.q-scrollarea__content) { width: 100%; min-width: 0 !important; max-width: 100%; }
.message-scroll :deep(.q-scrollarea__bar--h),
.message-scroll :deep(.q-scrollarea__thumb--h) { display: none; }
.history-loader { display: flex; justify-content: center; padding: 7px; background: var(--chat-page-bg); }
.sidebar-mobile-toolbar { flex: 0 0 auto; min-height: 48px; background: var(--chat-surface); border-bottom: 1px solid var(--chat-border); }
.sidebar-mobile-toolbar .q-toolbar__title { font-size: .9rem; font-weight: 600; }
.sidebar-home-toolbar { flex: 0 0 auto; }
.sidebar-accordion { display: flex; flex: 1 1 auto; min-height: 0; flex-direction: column; overflow: hidden; background: var(--chat-surface); }
.sidebar-accordion--empty { width: 100%; }
.sidebar-accordion-item { flex: 0 0 auto; min-height: 0; color: var(--chat-text); background: var(--chat-surface); }
.sidebar-accordion-item--open { flex: 1 1 0; overflow: hidden; }
.conversations-section { display: flex; flex-direction: column; }
.sidebar-accordion-item--open:deep(.q-expansion-item__container) { display: flex; height: 100%; min-height: 0; flex-direction: column; }
.sidebar-accordion-item--open:deep(.q-expansion-item__content) { flex: 1 1 auto; min-height: 0; overflow: hidden; }
.sidebar-accordion:deep(.sidebar-accordion-header) { min-height: 44px; padding: 0 12px; color: var(--chat-text-secondary); background: var(--chat-page-bg); font-size: .78rem; font-weight: 600; }
.sidebar-accordion:deep(.q-item__section--avatar) { min-width: 34px; color: var(--q-primary); }
.sidebar-section-content { display: flex; width: 100%; max-width: 100%; height: 100%; min-width: 0; min-height: 0; flex-direction: column; overflow: hidden; border-top: 1px solid var(--chat-border); }
.sidebar-empty { display: flex; align-items: center; justify-content: center; flex-direction: column; gap: 8px; padding: 20px; color: var(--chat-text-subtle); text-align: center; font-size: .75rem; }
.read-only-chip { flex: 0 0 auto; font-size: .67rem; }
.mobile-hidden { display: none; }

@media (min-width: 1024px) {
  .sidebar-home-toolbar { min-height: 80px; }
}

@media (max-width: 1023.98px) {
  .conversation-toolbar { min-height: 48px; }
  .messenger-grid { display: block; }
  .messenger-grid--document { display: grid; grid-template-columns: minmax(0, 1fr); grid-template-rows: minmax(0, 1fr) minmax(120px, 30%); }
  .messenger-grid--empty { display: block; }
  .column-resizer { display: none; }
  .conversation-pane,
  .details-pane { width: 100%; border: 0; }
}
</style>
