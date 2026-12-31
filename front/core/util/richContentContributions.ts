import type { RichContentContribution } from './richText'

export let contributions: RichContentContribution[] = []
export function configureRichContent(items: RichContentContribution[]) {
  contributions = [...items].sort((left, right) => Number(left.fallback ?? false) - Number(right.fallback ?? false))
}
