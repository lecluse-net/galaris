import { onScopeDispose, provide } from 'vue'
import { signedInAvatarKey } from '@/core/util/facade'
import { observeUserAvatarChanges } from '@/core/util/composition/people/userAvatarEvents'
import { useAuthStore } from './stores/authStore'

export function provideSignedInAvatar(): void {
  const auth = useAuthStore()
  provide(signedInAvatarKey, () => auth.user)
  onScopeDispose(observeUserAvatarChanges(async () => {
    if (auth.isAuthenticated) await auth.fetchCurrentUser()
  }, 'self'))
}
