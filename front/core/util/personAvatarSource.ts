import { computed, inject, type InjectionKey } from 'vue'

interface SignedInAvatar {
  id: number
  avatar_url?: string | null
}

export const signedInAvatarKey: InjectionKey<() => SignedInAvatar | null> = Symbol('signed-in-avatar')

/** Reuse authorized URLs from the view, except when Pinia has the current user's newer profile. */
export function usePersonAvatarUrl(
  userId: () => number | null | undefined,
  fallback: () => string | null | undefined,
) {
  const signedIn = inject(signedInAvatarKey, () => null)
  return computed(() => {
    const user = signedIn()
    return user && user.id === userId() && user.avatar_url !== undefined ? user.avatar_url : fallback() ?? null
  })
}
