import { defineStore } from 'pinia'
import { sessionGeneration } from '@/core/api'
import { invalidateStoreCatalogue, loadStoreCatalogue, withSessionScope } from '@/core/util/facade'
import { categoryService } from '../services/categoryService'
import type { GoalCategory } from '../types'

export const useGoalCategoryStore = withSessionScope(defineStore('goal-categories', {
  state: () => ({ categories: [] as GoalCategory[], loading: false, error: false }),
  actions: {
    load(force = false): Promise<void> {
      return loadStoreCatalogue(this, 'categories', async current => {
        this.error = false
        try {
          const rows = await categoryService.list()
          if (current()) this.categories = rows
        } catch (error) {
          if (!current()) return
          this.error = true
          throw error
        }
      }, force, () => { this.categories = [] })
    },
    replace(category: GoalCategory): void {
      invalidateStoreCatalogue(this, 'categories', true)
      this.categories = [...this.categories.filter(row => row.id !== category.id), category]
        .sort((left, right) => left.label.localeCompare(right.label))
    },
    async create(label: string): Promise<GoalCategory> {
      const session = sessionGeneration()
      const row = await categoryService.create(label)
      if (session === sessionGeneration()) this.replace(row)
      return row
    },
    async update(id: number, label: string): Promise<GoalCategory> {
      const session = sessionGeneration()
      const row = await categoryService.update(id, label)
      if (session === sessionGeneration()) this.replace(row)
      return row
    },
    async remove(id: number): Promise<void> {
      const session = sessionGeneration()
      await categoryService.delete(id)
      if (session !== sessionGeneration()) return
      invalidateStoreCatalogue(this, 'categories', true)
      this.categories = this.categories.filter(row => row.id !== id)
    },
  },
}), { flags: { load: 'loading' } })
