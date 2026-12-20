import { toRaw } from 'vue'
import {
    hasStoreCatalogueRead, hasStoreCatalogueReader, invalidateStoreCatalogue, loadStoreCatalogue,
    onSessionReadInvalidation, retainStoreCatalogue, withSessionScope,
} from '@/core/util/facade'
import { defineStore } from 'pinia'
import { sessionGeneration } from '@/core/api'
import { useAgentStore } from '@/app/agent'

import {
    skillService,
    type SkillCategory,
    type Skill,
    type SkillCreate,
    type SkillFile,
    type SkillImportResult,
    type SkillRescanResult,
    type SkillUpdate,
} from '../services/skillService'

interface SkillState {
    accessRevision: number
    skills: Skill[]
    categories: SkillCategory[]
    currentSkill: Skill | null
    currentFiles: SkillFile[]
    currentContent: string
    currentPath: string | null
    loading: boolean
    contentLoading: boolean
    error: unknown
}

const selections = new WeakMap<object, symbol>()

export function captureAccess(store: Pick<SkillState, 'accessRevision'>): () => boolean {
    const revision = store.accessRevision, session = sessionGeneration()
    return () => store.accessRevision === revision && session === sessionGeneration()
}

function beginSelection(store: object): () => boolean {
    const selection = Symbol('skill-selection'), session = sessionGeneration()
    selections.set(toRaw(store), selection)
    return () => selections.get(toRaw(store)) === selection && session === sessionGeneration()
}

export const useSkillStore = withSessionScope(defineStore('skill', {
    state: (): SkillState => ({
        accessRevision: 0,
        skills: [],
        categories: [],
        currentSkill: null,
        currentFiles: [],
        currentContent: '',
        currentPath: null,
        loading: false,
        contentLoading: false,
        error: null,
    }),
    getters: {
        agents: () => useAgentStore().skillAgents,
        getById: state => (id: number): Skill | undefined => state.skills.find(skill => skill.id === id),
    },
    actions: {
        async setSkillEnabled(skill: Skill, enabled: boolean): Promise<void> {
            const current = captureAccess(this)
            const result = await skillService.setSkillEnabled(skill.id, enabled, skill.revision)
            if (current()) this._replaceSkill(result.data)
        },
        _replaceSkill(skill: Skill): void {
            invalidateStoreCatalogue(this, 'skills', true)
            const index = this.skills.findIndex(item => item.id === skill.id)
            if (index === -1) this.skills.push(skill)
            else this.skills.splice(index, 1, skill)
            if (this.currentSkill?.id === skill.id) this.currentSkill = skill
        },
        retainCatalogue(): () => void {
            const skills = retainStoreCatalogue(this, 'skills')
            const categories = retainStoreCatalogue(this, 'categories')
            return () => { skills(); categories() }
        },
        fetchSkills(force = false): Promise<void> {
            return loadStoreCatalogue(this, 'skills', async (current, signal) => {
                const { data } = await skillService.getSkills(signal)
                if (current()) this.skills = data
            }, force, () => { this.skills = [] })
        },
        retainAgents(): () => void {
            return retainStoreCatalogue(useAgentStore(), 'skill-agents')
        },
        fetchAgents(force = false): Promise<void> {
            return useAgentStore().loadSkillAgents(async signal => (await skillService.getAgents(signal)).data, force)
        },
        fetchCategories(force = false): Promise<void> {
            return loadStoreCatalogue(this, 'categories', async (current, signal) => {
                const { data } = await skillService.getCategories(signal)
                if (current()) this.categories = data
            }, force, () => { this.categories = [] })
        },
        async refreshCategories(): Promise<void> {
            if (!hasStoreCatalogueReader(this, 'categories')) {
                invalidateStoreCatalogue(this, 'categories')
                this.categories = []
            } else {
                await this.fetchCategories(true).catch(() => undefined)
            }
        },
        async refreshCatalogue(): Promise<void> {
            if (hasStoreCatalogueReader(this, 'skills')) {
                await Promise.all([this.fetchSkills(true), this.fetchCategories(true)])
            } else {
                invalidateStoreCatalogue(this, 'skills')
                invalidateStoreCatalogue(this, 'categories')
                this.skills = []
                this.categories = []
            }
        },
        async createCategory(label: string): Promise<SkillCategory> {
            const current = captureAccess(this)
            const result = (await skillService.createCategory(label)).data
            if (!current()) return result.category
            invalidateStoreCatalogue(this, 'categories', true)
            this.categories.push(result.category)
            this.categories.sort((left, right) => left.label.localeCompare(right.label))
            return result.category
        },
        async updateCategory(id: number, label: string): Promise<SkillCategory> {
            const current = captureAccess(this)
            const result = (await skillService.updateCategory(id, label)).data
            if (!current()) return result.category
            invalidateStoreCatalogue(this, 'categories', true)
            invalidateStoreCatalogue(this, 'skills', true)
            const index = this.categories.findIndex(category => category.id === id)
            if (index !== -1) this.categories.splice(index, 1, result.category)
            for (const skill of this.skills) {
                if (skill.category_id === id) skill.category_label = result.category.label
            }
            this.categories.sort((left, right) => left.label.localeCompare(right.label))
            return result.category
        },
        async deleteCategory(id: number): Promise<void> {
            const current = captureAccess(this)
            await skillService.deleteCategory(id)
            if (!current()) return
            invalidateStoreCatalogue(this, 'categories', true)
            invalidateStoreCatalogue(this, 'skills', true)
            this.categories = this.categories.filter(category => category.id !== id)
            for (const skill of this.skills) {
                if (skill.category_id === id) {
                    skill.category_id = null
                    skill.category_label = null
                }
            }
        },
        async assignCategory(
            skillId: number,
            categoryId: number | null,
        ): Promise<Skill> {
            const current = captureAccess(this)
            const previousCategoryId = this.skills.find(skill => skill.id === skillId)?.category_id
            const result = (await skillService.assignCategory(skillId, categoryId)).data
            if (!current()) return result.skill
            this._replaceSkill(result.skill)

            if (previousCategoryId !== undefined && previousCategoryId !== result.skill.category_id) {
                const previousCategory = this.categories.find(
                    category => category.id === previousCategoryId
                )
                if (previousCategory) {
                    previousCategory.skill_count = Math.max(0, previousCategory.skill_count - 1)
                }
                const nextCategory = this.categories.find(
                    category => category.id === result.skill.category_id
                )
                if (nextCategory) nextCategory.skill_count += 1
            }

            return result.skill
        },
        async createSkill(data: SkillCreate): Promise<Skill> {
            const current = captureAccess(this)
            this.loading = true
            try {
                const skill = (await skillService.createSkill(data)).data
                if (!current()) return skill
                this._replaceSkill(skill)
                if (skill.category_id != null) await this.refreshCategories()
                return skill
            } catch (error) {
                this.error = error
                console.error('Error creating skill:', error)
                throw error
            } finally {
                this.loading = false
            }
        },
        async updateSkill(id: number, data: SkillUpdate): Promise<Skill> {
            const current = captureAccess(this)
            this.loading = true
            try {
                const skill = (await skillService.updateSkill(id, data)).data
                if (!current()) return skill
                this._replaceSkill(skill)
                if ('category_id' in data) await this.refreshCategories()
                return skill
            } catch (error) {
                this.error = error
                console.error('Error updating skill:', error)
                throw error
            } finally {
                this.loading = false
            }
        },
        async deleteSkill(id: number): Promise<void> {
            const current = captureAccess(this)
            this.loading = true
            try {
                await skillService.deleteSkill(id)
                if (!current()) return
                invalidateStoreCatalogue(this, 'skills', true)
                this.skills = this.skills.filter(skill => skill.id !== id)
                if (this.currentSkill?.id === id) this.clearCurrent()
                await this.refreshCategories()
            } catch (error) {
                this.error = error
                console.error('Error deleting skill:', error)
                throw error
            } finally {
                this.loading = false
            }
        },
        async importSkill(
            file: File,
            options: { code?: string; label?: string; overwrite?: boolean },
            refreshCounts = true,
        ): Promise<SkillImportResult> {
            const current = captureAccess(this)
            this.loading = true
            try {
                const result = (await skillService.importSkill(file, options)).data
                if (!current()) return result
                this._replaceSkill(result.skill)
                if (refreshCounts) await this.refreshCategories()
                return result
            } catch (error) {
                this.error = error
                console.error('Error importing skill:', error)
                throw error
            } finally {
                this.loading = false
            }
        },
        async rescan(): Promise<SkillRescanResult> {
            const current = captureAccess(this)
            this.loading = true
            try {
                const result = (await skillService.rescan()).data
                if (current()) await this.refreshCatalogue()
                return result
            } catch (error) {
                this.error = error
                console.error('Error rescanning skill directory:', error)
                throw error
            } finally {
                this.loading = false
            }
        },
        async openSkill(skill: Skill): Promise<boolean> {
            const current = beginSelection(this)
            this.currentSkill = skill
            this.currentFiles = []
            this.currentContent = ''
            this.currentPath = null
            this.contentLoading = true
            this.error = null
            try {
                const files = (await skillService.getFiles(skill.id)).data
                if (!current()) return false
                const main = files.find(file => file.path === 'SKILL.md' && file.text)
                const content = main ? (await skillService.getFileContent(skill.id, main.path)).data.content : ''
                if (!current()) return false
                this.currentFiles = files
                this.currentPath = main?.path ?? null
                this.currentContent = content
                return true
            } catch (error) {
                if (!current()) return false
                this.error = error
                console.error('Error opening skill:', error)
                throw error
            } finally {
                if (current()) this.contentLoading = false
            }
        },
        async openFile(file: SkillFile): Promise<void> {
            const current = beginSelection(this), skillId = this.currentSkill?.id
            this.currentPath = file.path
            this.currentContent = ''
            this.error = null
            if (!file.text || skillId === undefined) {
                this.contentLoading = false
                return
            }
            this.contentLoading = true
            try {
                const result = await skillService.getFileContent(skillId, file.path)
                if (current()) this.currentContent = result.data.content
            } catch (error) {
                if (!current()) return
                this.error = error
                console.error('Error reading skill file:', error)
                throw error
            } finally {
                if (current()) this.contentLoading = false
            }
        },
        clearCurrent(): void {
            selections.delete(toRaw(this))
            this.currentSkill = null
            this.currentFiles = []
            this.currentContent = ''
            this.currentPath = null
            this.contentLoading = false
        },
    },
}), {
    flags: { fetchSkills: 'loading', createSkill: 'loading', updateSkill: 'loading',
        deleteSkill: 'loading', importSkill: 'loading', rescan: 'loading' },
    reset(store) {
        const revision = store.accessRevision + 1
        selections.delete(toRaw(store))
        store.$reset()
        store.accessRevision = revision
    },
    subscribe(store, reset) {
        function refreshAgents(accessChanged = false): void {
            const agents = useAgentStore()
            if (!hasStoreCatalogueRead(agents, 'skill-agents')) return
            const active = hasStoreCatalogueReader(agents, 'skill-agents')
            if (!active || accessChanged) agents.clearSkillAgents()
            if (active) void store.fetchAgents(true).catch(() => undefined)
        }
        const privileges = onSessionReadInvalidation('privileges', () => {
            reset()
            refreshAgents(true)
        })
        const selections = onSessionReadInvalidation('agent-selection', () => refreshAgents())
        return () => { privileges(); selections() }
    },
})
