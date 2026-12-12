<template>
  <section>
    <div class="row items-center">
      <h3 class="text-subtitle1 text-weight-bold q-ma-none col">{{ t('project.detail.related') }} ({{ task.relations.length + task.topics.length }})</h3>
      <q-btn v-if="task.can_write" dense color="primary" :icon="adding ? 'close' : 'add'"
        :label="adding ? t('common.cancel') : t('project.detail.add')" :aria-expanded="adding" @click="adding = !adding" />
    </div>
    <div class="q-gutter-y-sm">
      <q-list separator>
        <q-item dense class="q-px-none" v-for="link in task.relations" :key="link.relation_type + link.target_id">
          <q-item-section>
            <q-item-label caption>{{ t('project.relation.' + link.relation_type) }}</q-item-label>
            <a :href="'/project/' + link.target_id" @click="openTask(link.target_id, $event)">#{{ link.target_id }} {{ link.title }}</a>
          </q-item-section>
          <q-item-section v-if="task.can_write" side>
            <q-btn flat round icon="link_off" color="negative" :disable="busy" :aria-label="t('project.detail.unlink', { name: link.title })"
              @click="remove('unlink', link.title, { target_id: link.target_id, relation_type: link.relation_type })" />
          </q-item-section>
        </q-item>
        <q-item dense class="q-px-none" v-for="topic in task.topics" :key="topic.id">
          <q-item-section>
            <q-item-label caption>{{ t('project.topic') }}</q-item-label>
            <router-link :to="'/topic/' + topic.id">{{ topic.title }}</router-link>
          </q-item-section>
          <q-item-section v-if="task.can_write" side>
            <q-btn flat round icon="link_off" color="negative" :disable="busy" :aria-label="t('project.detail.unlink', { name: topic.title })"
              @click="remove('untopic', topic.title, { topic_id: topic.id })" />
          </q-item-section>
        </q-item>
      </q-list>
      <template v-if="task.can_write && adding">
        <q-form class="row q-col-gutter-sm" @submit="link">
          <q-select v-model="relation" class="col-12 col-md-4" outlined dense emit-value map-options :label="t('project.detail.relation')"
            :options="relationTypes.map(value => ({ value, label: t('project.relation.' + value) }))" />
          <q-input v-model.number="target" class="col-12 col-md-4" outlined dense required type="number" min="1" :label="t('project.detail.number')" />
          <div><q-btn color="primary" type="submit" :disable="busy || !target || target === task.id" :label="t('project.detail.addLink')" /></div>
        </q-form>
        <q-form v-if="access.hasAnyPrivilege([privileges.TOPIC_ACCESS, privileges.TOPIC_EDIT])" class="row q-col-gutter-sm" @submit="addTopic">
          <TopicSelect v-model="topicId" class="col-12 col-md-8" outlined dense :label="t('project.topic')" :exclude-ids="task.topics.map(topic => topic.id)" />
          <div><q-btn color="primary" type="submit" :disable="busy || !topicId" :label="t('project.detail.addTopic')" /></div>
        </q-form>
      </template>
    </div>
  </section>
</template>

<script setup lang="ts">
import { useTaskLink } from '../useTaskDialog'
import { ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { showConfirmationDialog } from '@/core/util'
import { TopicSelect } from '@/app/topic'
import type { ProjectDetail } from '../service'
import { relationTypes, type TaskMutation, type RelationType } from '../detailTypes'

const { task, busy, mutate } = defineProps<{ task: ProjectDetail; busy: boolean; mutate: TaskMutation }>()
const { t } = useI18n()
const openTask = useTaskLink()
const access = usePrivilegeStore()
const adding = ref(false)
const relation = ref<RelationType>('RELATED')
const target = ref<number | null>(null), topicId = ref<string | null>(null)

async function link() {
  if (await mutate('link', { target_id: target.value, relation_type: relation.value })) target.value = null
}

async function addTopic() {
  if (await mutate('topic', { topic_id: topicId.value })) topicId.value = null
}

function remove(action: 'unlink' | 'untopic', name: string, fields: Record<string, unknown>) {
  showConfirmationDialog({ message: t('project.detail.unlink', { name }), color: 'negative' })
    .onOk(() => { void mutate(action, fields) })
}
</script>
