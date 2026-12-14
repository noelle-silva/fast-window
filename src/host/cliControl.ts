import { invoke } from '@tauri-apps/api/core'

export type CliControlPortSource = 'launchConfig' | 'hostConfig' | 'default'

export type CliControlStatusView = {
  enabled: boolean
  listening: boolean
  port: number
  activePort?: number
  defaultPort: number
  portSource: CliControlPortSource
  pinnedByLaunchConfig: boolean
  launchConfigFile?: string
  authRequired: boolean
  tokenPreview: string
  error?: string
}

export type CliControlTokenGenerated = {
  token: string
  status: CliControlStatusView
}

export type CliControlStoreSnapshot = {
  loaded: boolean
  status: CliControlStatusView | null
  loadError: string | null
}

const MIN_PORT = 1024
const MAX_PORT = 65535

export function isValidCliControlPort(raw: string): boolean {
  const trimmed = raw.trim()
  if (!/^\d+$/.test(trimmed)) return false
  const value = Number(trimmed)
  return Number.isInteger(value) && value >= MIN_PORT && value <= MAX_PORT
}

export function formatCliControlEndpoint(port: number): string {
  return `127.0.0.1:${port}`
}

export function maskControlToken(token: string): string {
  const trimmed = token.trim()
  if (!trimmed) return '未启用令牌'
  if (trimmed.length <= 10) return '•'.repeat(trimmed.length)
  return `${trimmed.slice(0, 8)}…${trimmed.slice(-4)}`
}

export function normalizeCliControlStatus(raw: Partial<CliControlStatusView> | null | undefined): CliControlStatusView {
  const defaultPort = typeof raw?.defaultPort === 'number' ? raw.defaultPort : 47821
  const port = typeof raw?.port === 'number' ? raw.port : defaultPort
  return {
    enabled: Boolean(raw?.enabled),
    listening: Boolean(raw?.listening),
    port,
    activePort: typeof raw?.activePort === 'number' ? raw.activePort : undefined,
    defaultPort,
    portSource: raw?.portSource ?? 'default',
    pinnedByLaunchConfig: Boolean(raw?.pinnedByLaunchConfig),
    launchConfigFile: raw?.launchConfigFile,
    authRequired: Boolean(raw?.authRequired),
    tokenPreview: typeof raw?.tokenPreview === 'string' ? raw.tokenPreview : '',
    error: typeof raw?.error === 'string' && raw.error.trim() ? raw.error : undefined,
  }
}

export async function loadCliControlStatus(): Promise<CliControlStatusView> {
  const raw = await invoke<CliControlStatusView>('cli_control_status')
  return normalizeCliControlStatus(raw)
}

export async function setCliControlEnabled(enabled: boolean): Promise<CliControlStatusView> {
  const raw = await invoke<CliControlStatusView>('cli_control_set_enabled', { enabled })
  return normalizeCliControlStatus(raw)
}

export async function setCliControlPort(port: number): Promise<CliControlStatusView> {
  const raw = await invoke<CliControlStatusView>('cli_control_set_port', { port })
  return normalizeCliControlStatus(raw)
}

export async function setCliControlToken(token: string): Promise<CliControlStatusView> {
  const raw = await invoke<CliControlStatusView>('cli_control_set_token', { token })
  return normalizeCliControlStatus(raw)
}

export async function generateCliControlToken(): Promise<CliControlTokenGenerated> {
  const res = await invoke<CliControlTokenGenerated>('cli_control_generate_token')
  return {
    token: res.token,
    status: normalizeCliControlStatus(res.status),
  }
}

export async function clearCliControlToken(): Promise<CliControlStatusView> {
  const raw = await invoke<CliControlStatusView>('cli_control_clear_token')
  return normalizeCliControlStatus(raw)
}

// 基于 useSyncExternalStore 的外部状态容器：无需在业务组件里使用 useEffect 触发首次加载。
let currentSnapshot: CliControlStoreSnapshot = {
  loaded: false,
  status: null,
  loadError: null,
}
let inflightLoad: Promise<void> | null = null
const listeners = new Set<() => void>()

function emitSnapshot(next: CliControlStoreSnapshot) {
  currentSnapshot = next
  for (const listener of listeners) listener()
}

export function refreshCliControlStatus(): Promise<void> {
  if (inflightLoad) return inflightLoad
  inflightLoad = loadCliControlStatus()
    .then(status => {
      emitSnapshot({ loaded: true, status, loadError: null })
    })
    .catch(error => {
      emitSnapshot({
        loaded: true,
        status: currentSnapshot.status,
        loadError: String(error?.message || error || '读取命令行控制服务状态失败'),
      })
    })
    .finally(() => {
      inflightLoad = null
    })
  return inflightLoad
}

export function applyCliControlStatus(status: CliControlStatusView) {
  emitSnapshot({ loaded: true, status, loadError: null })
}

export function subscribeCliControlStatus(listener: () => void): () => void {
  listeners.add(listener)
  if (!currentSnapshot.loaded && !inflightLoad) {
    void refreshCliControlStatus()
  }
  return () => {
    listeners.delete(listener)
  }
}

export function getCliControlSnapshot(): CliControlStoreSnapshot {
  return currentSnapshot
}
