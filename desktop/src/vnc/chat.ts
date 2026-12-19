import { sameOrigin } from '../policy.ts'

export interface PrivateChat { room: string; agent: number; contents: Electron.WebContents }

// Runs in the isolated world. The site can describe its current room, but it
// cannot manufacture a trusted click. The server independently checks membership.
function nextChange(previous: string) {
  const selector = '[data-desktop-room][data-desktop-agent]'
  return new Promise<{ target: string; clicked: boolean }>(resolve => {
    const observer = new MutationObserver(() => check())
    const click = (event: MouseEvent) => {
      if (!event.isTrusted || !(event.target instanceof Element)) return
      const button = event.target.closest('[data-desktop-toggle]')
      if (button && button.closest(selector) === document.querySelector(selector)) check(true)
    }
    function check(clicked = false) {
      const chats = document.querySelectorAll<HTMLElement>(selector)
      const chat = chats.length === 1 ? chats[0] : undefined
      const target = chat ? chat.dataset.desktopRoom + '/' + chat.dataset.desktopAgent : ''
      if (target === previous && !clicked) return
      observer.disconnect()
      document.removeEventListener('click', click, true)
      resolve({ target, clicked: clicked && target === previous && Boolean(target) })
    }
    document.addEventListener('click', click, true)
    observer.observe(document.documentElement, { subtree: true, childList: true,
      attributes: true, attributeFilter: ['data-desktop-room', 'data-desktop-agent'] })
    check()
  })
}

export async function watchChat(contents: Electron.WebContents, origin: string, current: () => boolean,
  change: (chat: PrivateChat | undefined, clicked: boolean) => void) {
  let previous = ''
  while (current() && sameOrigin(contents.getURL(), origin)) {
    const event = await contents.executeJavaScriptInIsolatedWorld(1003, [{
      code: '(' + nextChange.toString() + ')(' + JSON.stringify(previous) + ')'
    }])
    if (!current() || !sameOrigin(contents.getURL(), origin)) return
    previous = event.target
    const match = /^([a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12})\/([1-9]\d{0,9})$/.exec(previous)
    change(match ? { contents, room: match[1]!, agent: Number(match[2]) } : undefined, event.clicked)
  }
}
