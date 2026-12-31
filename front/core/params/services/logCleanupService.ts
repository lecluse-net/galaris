export interface CleanupContribution { key: string; run: () => Promise<unknown> }
let contributions: CleanupContribution[] = []
export function configureLogCleanup(items: CleanupContribution[]) {
  contributions = items
}

export const logCleanupService = {
  async cleanup(target: string): Promise<void> {
    const matches = contributions.filter(contribution => contribution.key === target)
    if (matches.length !== 1) throw new Error(`Unknown or ambiguous cleanup contribution: ${target}`)
    await matches[0]!.run()
  },
}
