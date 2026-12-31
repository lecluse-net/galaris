import axios, { type AxiosInstance, type InternalAxiosRequestConfig, type AxiosError } from 'axios'
import { i18n } from './i18n'

// Use the Nginx API proxy. Requests go through /api in development and production.
const API_URL = '/api'
/** The selected instance backend determines which Work API contract is available. */
const ACCESS_TOKEN_KEY = 'access_token'
const USER_KEY = 'user'
const SESSION_GENERATION_KEY = 'galaris:session-generation'

export const AUTH_TOKEN_CHANGED_EVENT = 'galaris:auth-token-changed'

export interface TokenResponse {
    access_token: string
    token_type: string
}

interface RetryableRequestConfig extends InternalAxiosRequestConfig {
    _deferUpdate?: (event: Event) => void
    _retriedAfterRefresh?: boolean
    _sessionGeneration?: string
}

let refreshInFlight: Promise<string> | null = null
let authQueue: Promise<unknown> = Promise.resolve()
const beforeLogoutHooks = new Set<() => Promise<void>>()
const originalErrorMessages = new WeakMap<Error, string>()

export class SupersededSessionError extends Error {
    constructor() { super('Session changed while the request was running') }
}

export function isCancelledRequest(error: unknown): boolean {
    return error instanceof SupersededSessionError
        || (axios.isAxiosError(error) && error.code === 'ERR_CANCELED')
}

export function sessionGeneration(): string {
    return localStorage.getItem(SESSION_GENERATION_KEY) ?? ''
}

export function invalidateSessionRequests(): void {
    localStorage.setItem(SESSION_GENERATION_KEY, crypto.randomUUID())
    refreshInFlight = null
}

/** Cookie-changing requests must finish in order, including across browser tabs. */
export function withSessionLock<T>(operation: () => Promise<T>): Promise<T> {
    const run = () => typeof navigator !== 'undefined' && navigator.locks
        ? navigator.locks.request('galaris:session-cookie', operation)
        : operation()
    const result = authQueue.then(run, run)
    authQueue = result.catch(() => undefined)
    return result
}

export function registerBeforeLogoutHook(hook: () => Promise<void>): () => void {
    beforeLogoutHooks.add(hook)
    return () => beforeLogoutHooks.delete(hook)
}

export async function runBeforeLogoutHooks(): Promise<void> {
    let timer: ReturnType<typeof setTimeout> | undefined
    try {
        await Promise.race([
            Promise.allSettled([...beforeLogoutHooks].map(hook => Promise.resolve().then(hook))),
            new Promise<void>(resolve => { timer = setTimeout(resolve, 1_000) })
        ])
    } finally {
        clearTimeout(timer)
    }
}

export function getStoredAccessToken(): string | null {
    return localStorage.getItem(ACCESS_TOKEN_KEY)
}

export function saveAccessToken(token: string): void {
    invalidateSessionRequests()
    persistAccessToken(token)
}

function persistAccessToken(token: string): void {
    localStorage.setItem(ACCESS_TOKEN_KEY, token)
    window.dispatchEvent(new CustomEvent<string>(AUTH_TOKEN_CHANGED_EVENT, { detail: token }))
}

export function clearStoredSession(): void {
    invalidateSessionRequests()
    localStorage.removeItem(ACCESS_TOKEN_KEY)
    localStorage.removeItem(USER_KEY)
    window.dispatchEvent(new CustomEvent<null>(AUTH_TOKEN_CHANGED_EVENT, { detail: null }))
}

function validationDetail(value: unknown): string | null {
    if (!value || typeof value !== 'object') return null
    const entry = value as { loc?: unknown, message?: unknown, msg?: unknown }
    const message = typeof entry.message === 'string'
        ? entry.message
        : typeof entry.msg === 'string' ? entry.msg : null
    if (!message) return null
    const location = Array.isArray(entry.loc)
        ? entry.loc.filter(part => typeof part === 'string' || typeof part === 'number').join('.')
        : ''
    return location ? `${location}: ${message}` : message
}

/** Only the API's explanation, without client diagnostics or request metadata. */
export function apiResponseDetail(error: unknown): string | null {
    if (!axios.isAxiosError(error)) return null
    const data = error.response?.data as { detail?: unknown } | undefined
    const detail = data?.detail
    let message = typeof detail === 'string' ? detail.trim().slice(0, 2_000) : ''
    if (!message && Array.isArray(detail)) {
        const messages = detail.map(validationDetail).filter((value): value is string => value !== null)
        if (messages.length) message = messages.join('\n').slice(0, 2_000)
    }
    return message || null
}

/** Return a bounded, user-safe detail supplied by the API or HTTP client. */
export function apiErrorDetail(error: unknown): string | null {
    if (!axios.isAxiosError(error)) {
        return error instanceof Error && error.message.trim()
            ? error.message.trim().slice(0, 2_000)
            : null
    }
    if (error.code === 'ERR_CANCELED') return error.message
    const originalMessage = originalErrorMessages.get(error) ?? error.message ?? ''
    let message = apiResponseDetail(error)
    const status = error.response?.status
    const timedOut = error.code === 'ECONNABORTED' || error.code === 'ETIMEDOUT'
    const cause = error.cause instanceof Error ? error.cause.message.trim().slice(0, 500) : ''
    if (!message) {
        if (cause) message = cause
        else if (status) message = i18n.global.t('common.apiError.http')
        else if (timedOut) message = i18n.global.t('common.apiError.timeout')
        else if (error.code === 'ERR_NETWORK' || error.request) message = i18n.global.t('common.apiError.network')
        else return originalMessage.trim().slice(0, 2_000) || null
    }

    const diagnostic: string[] = []
    const config = error.config
    if (config?.url) {
        // Show the route, never URL credentials, query parameters or fragments.
        const combined = /^(?:https?:)?\/\//i.test(config.url)
            ? config.url
            : `${config.baseURL?.replace(/\/$/, '') ?? ''}/${config.url.replace(/^\//, '')}`
        try {
            const path = new URL(combined, 'https://galaris.invalid').pathname
            diagnostic.push(`${(config.method ?? 'get').toUpperCase()} ${path.slice(0, 500)}`)
        } catch { /* A malformed URL must not obscure the original error. */ }
    }
    if (status) diagnostic.push(`HTTP ${status}${error.response?.statusText ? ` ${error.response.statusText}` : ''}`)
    if (error.code) diagnostic.push(error.code)
    if (timedOut && config?.timeout) {
        diagnostic.push(i18n.global.t('common.apiError.timeoutLimit', { seconds: config.timeout / 1_000 }))
    }
    if (!status && typeof navigator !== 'undefined' && navigator.onLine === false) {
        diagnostic.push(i18n.global.t('common.apiError.offline'))
    }
    if (originalMessage.trim()) diagnostic.push(originalMessage.trim().slice(0, 500))
    if (cause && cause !== message && cause !== originalMessage) {
        diagnostic.push(cause)
    }
    return diagnostic.length
        ? i18n.global.t('common.apiError.diagnostic', { message, diagnostic: diagnostic.join(' · ') })
        : message
}

/** Preserve the Axios error and its metadata for all consumers, including raw error.message displays. */
function explainApiError(error: unknown): void {
    if (!axios.isAxiosError(error)) return
    if (!originalErrorMessages.has(error)) originalErrorMessages.set(error, error.message ?? '')
    const detail = apiErrorDetail(error)
    if (detail) error.message = detail
}

// A provider can require a new login while the application session is still valid.
export function requiresExternalLogin(error: unknown): boolean {
    return axios.isAxiosError<{ detail?: { relogin_required?: boolean } }>(error)
        && error.response?.status === 401
        && error.response.data?.detail?.relogin_required === true
}

function isAuthenticationRequest(url?: string): boolean {
    if (!url) return false
    return [
        '/auth/login',
        '/auth/login-json',
        '/auth/register',
        '/auth/invitations/accept',
        '/auth/refresh',
        '/auth/logout'
    ].some(path => url.includes(path))
}

export function refreshAccessToken(): Promise<string> {
    if (refreshInFlight) return refreshInFlight

    const previousToken = getStoredAccessToken()
    const generation = sessionGeneration()
    const request = withSessionLock(async () => {
        if (generation !== sessionGeneration()) throw new SupersededSessionError()
        // Another tab may have renewed the same session while we waited.
        const currentToken = getStoredAccessToken()
        if (currentToken && currentToken !== previousToken) return currentToken
        const response = await axios.post<TokenResponse>(
        `${API_URL}/auth/refresh`,
        undefined,
        {
            withCredentials: true,
            // A document navigation must not discard the in-flight cookie
            // rotation. The server's existing replay policy stays unchanged.
            adapter: 'fetch',
            fetchOptions: { keepalive: true },
            headers: previousToken
                ? { Authorization: `Bearer ${previousToken}` }
                : undefined
        }
        )
        if (generation !== sessionGeneration()) throw new SupersededSessionError()
        persistAccessToken(response.data.access_token)
        return response.data.access_token
    }).catch((error: unknown) => {
        explainApiError(error)
        throw error
    }).finally(() => {
        if (refreshInFlight === request) refreshInFlight = null
    })
    refreshInFlight = request
    return request
}

function redirectToGuestHome(): void {
    if (window.location.pathname !== '/') {
        window.location.href = '/'
    }
}

const api: AxiosInstance = axios.create({
    baseURL: API_URL,
    withCredentials: true,
    // Axios defaults to no deadline. Slow local processing must be allowed to
    // finish; callers use AbortSignal for explicit cancellation.
    headers: {
        'Content-Type': 'application/json'
    }
})

// A direct link can mount a reader before the initial cookie exchange has
// completed. Wait for that exchange only. The caller can still abort, and
// public routes and failures keep their usual HTTP response handling.
function waitForRestoration(refresh: Promise<string>, signal: RetryableRequestConfig['signal']): Promise<void> {
    return new Promise(resolve => {
        function finish(): void {
            signal?.removeEventListener?.('abort', finish)
            resolve()
        }
        if (signal?.aborted) return finish()
        signal?.addEventListener?.('abort', finish, { once: true })
        refresh.then(finish, finish)
    })
}

// Add the JWT to authenticated requests.
api.interceptors.request.use(async (config: RetryableRequestConfig) => {
    if (config._sessionGeneration !== undefined && config._sessionGeneration !== sessionGeneration()) {
        throw new SupersededSessionError()
    }
    config._sessionGeneration = sessionGeneration()
    let token = getStoredAccessToken()
    if (!token && refreshInFlight && config.method === 'get' && !config.headers.Authorization
        && !isAuthenticationRequest(config.url) && config.url !== '/auth/registration-status') {
        await waitForRestoration(refreshInFlight, config.signal)
        if (config._sessionGeneration !== sessionGeneration()) throw new SupersededSessionError()
        token = getStoredAccessToken()
    }
    // Let the browser generate the multipart boundary. Keeping the instance-wide
    // application/json header would serialize FormData and drop uploaded files.
    if (config.data instanceof FormData) {
        config.headers.delete('Content-Type')
        config._deferUpdate = event => event.preventDefault()
        window.addEventListener('galaris:before-update', config._deferUpdate)
    }
    if (token) {
        config.headers.Authorization = `Bearer ${token}`
    }
    return config
})

function finishTransfer(config?: RetryableRequestConfig): void {
    if (config?._deferUpdate) {
        window.removeEventListener('galaris:before-update', config._deferUpdate)
        delete config._deferUpdate
    }
}

// Handle expired sessions.
api.interceptors.response.use(
    (response) => {
        const config = response.config as RetryableRequestConfig
        finishTransfer(config)
        if (!isAuthenticationRequest(config.url) && config._sessionGeneration !== sessionGeneration()) {
            throw new SupersededSessionError()
        }
        return response
    },
    async (error: AxiosError) => {
        const config = error.config as RetryableRequestConfig | undefined
        finishTransfer(config)
        if (config?._sessionGeneration !== undefined && config._sessionGeneration !== sessionGeneration()) {
            return Promise.reject(new SupersededSessionError())
        }
        if (
            error.response?.status === 401
            && config
            && !requiresExternalLogin(error)
            && !config._retriedAfterRefresh
            && !isAuthenticationRequest(config.url)
        ) {
            config._retriedAfterRefresh = true
            const generation = sessionGeneration()
            try {
                // A slower request can report the same expired token after a
                // sibling already completed the renewal for this generation.
                const active = getStoredAccessToken()
                const used = config.headers.Authorization
                const missedRefresh = used == null ? config.method === 'get'
                    : typeof used === 'string' && used.startsWith('Bearer ') && used !== `Bearer ${active}`
                const token = active && config._sessionGeneration === generation && missedRefresh
                    ? active : await refreshAccessToken()
                if (generation !== sessionGeneration()) throw new SupersededSessionError()
                config.headers.Authorization = `Bearer ${token}`
            } catch (refreshError) {
                if (generation === sessionGeneration() && axios.isAxiosError(refreshError) && refreshError.response?.status === 401) {
                    clearStoredSession()
                    redirectToGuestHome()
                }
                return Promise.reject(refreshError)
            }
            return api.request(config)
        }
        explainApiError(error)
        return Promise.reject(error)
    }
)

export default api
export { api }
