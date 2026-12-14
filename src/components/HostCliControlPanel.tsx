import { useState, useSyncExternalStore } from 'react'
import { Box, Button, Chip, FormControlLabel, Stack, Switch, TextField, Typography } from '@mui/material'
import {
  applyCliControlStatus,
  clearCliControlToken,
  formatCliControlEndpoint,
  generateCliControlToken,
  getCliControlSnapshot,
  isValidCliControlPort,
  setCliControlEnabled,
  setCliControlPort,
  subscribeCliControlStatus,
  type CliControlStatusView,
} from '../host/cliControl'
import { hostToast } from '../host/hostPrimitives'
import { hostButtonSx, hostTextFieldSx } from './hostUiStyles'

type HostCliControlPanelProps = {
  panelSx: (theme: any) => any
}

function chipMeta(status: CliControlStatusView | null): {
  color: 'success' | 'error' | 'default'
  label: string
} {
  if (!status) return { color: 'default', label: '加载中' }
  if (status.listening) {
    const port = status.activePort ?? status.port
    return { color: 'success', label: `运行中 ${formatCliControlEndpoint(port)}` }
  }
  if (status.error) return { color: 'error', label: '启动失败' }
  return { color: 'default', label: '未开启' }
}

function portHelperText(status: CliControlStatusView | null): string {
  if (!status) return '默认 47821'
  if (status.pinnedByLaunchConfig) {
    return `由 ${status.launchConfigFile ?? 'launch.local.json'} 锁定，本面板只读`
  }
  return `默认 ${status.defaultPort}；保存后立即切换监听端口`
}

function CliControlPortRow({
  status,
  busy,
  displayedPort,
  onChange,
  onSave,
}: {
  status: CliControlStatusView | null
  busy: boolean
  displayedPort: string
  onChange: (value: string) => void
  onSave: () => void
}) {
  const locked = busy || !status || status.pinnedByLaunchConfig
  const portValid = isValidCliControlPort(displayedPort)
  const portDirty = status ? Number(displayedPort.trim()) !== status.port : false

  return (
    <Stack direction="row" spacing={1} sx={{ alignItems: 'flex-start', flexWrap: 'wrap' }}>
      <TextField
        size="small"
        label="监听端口"
        value={displayedPort}
        onChange={event => onChange(event.target.value)}
        disabled={locked}
        error={displayedPort.trim() !== '' && !portValid}
        helperText={portHelperText(status)}
        inputProps={{ 'aria-label': '命令行控制服务端口' }}
        sx={{ ...hostTextFieldSx, minWidth: 180 }}
      />
      <Button
        size="small"
        variant="text"
        disabled={locked || !portDirty || !portValid}
        onClick={onSave}
        sx={{ ...hostButtonSx, mt: 0.25 }}
      >
        保存端口
      </Button>
    </Stack>
  )
}

function CliControlTokenSection({
  status,
  busy,
  freshToken,
  onGenerate,
  onClear,
  onCopy,
}: {
  status: CliControlStatusView | null
  busy: boolean
  freshToken: string | null
  onGenerate: () => void
  onClear: () => void
  onCopy: () => void
}) {
  const authEnabled = Boolean(status?.authRequired)
  const label = authEnabled ? `已启用（${status?.tokenPreview ?? ''}）` : '未启用（本机回环免密）'

  return (
    <>
      <Stack direction="row" spacing={1} sx={{ alignItems: 'center', flexWrap: 'wrap' }}>
        <Typography variant="caption" color="text.secondary">
          鉴权令牌：{label}
        </Typography>
        <Button size="small" variant="outlined" disabled={busy || !status} onClick={onGenerate} sx={hostButtonSx}>
          {authEnabled ? '重置令牌' : '生成令牌'}
        </Button>
        {authEnabled ? (
          <Button size="small" variant="text" color="warning" disabled={busy} onClick={onClear} sx={hostButtonSx}>
            清除令牌
          </Button>
        ) : null}
      </Stack>

      {freshToken ? (
        <Stack direction="row" spacing={1} sx={{ alignItems: 'center', flexWrap: 'wrap' }}>
          <Typography variant="caption" sx={{ fontFamily: 'monospace', wordBreak: 'break-all' }}>
            新令牌：{freshToken}
          </Typography>
          <Button size="small" variant="text" onClick={onCopy} sx={hostButtonSx}>
            复制令牌
          </Button>
        </Stack>
      ) : null}
    </>
  )
}

export default function HostCliControlPanel({ panelSx }: HostCliControlPanelProps) {
  const snapshot = useSyncExternalStore(subscribeCliControlStatus, getCliControlSnapshot)
  const status = snapshot.status
  const [portDraft, setPortDraft] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [freshToken, setFreshToken] = useState<string | null>(null)

  const displayedPort = portDraft ?? (status ? String(status.port) : '')
  const chip = chipMeta(status)
  const toggleDisabled = busy || !status || status.pinnedByLaunchConfig

  async function runAction(action: () => Promise<void>, fallbackError: string) {
    setBusy(true)
    try {
      await action()
    } catch (error: any) {
      void hostToast(String(error?.message || error || fallbackError))
    } finally {
      setBusy(false)
    }
  }

  function onToggleEnabled(next: boolean) {
    void runAction(async () => {
      applyCliControlStatus(await setCliControlEnabled(next))
      void hostToast(next ? '已开启命令行控制服务' : '已关闭命令行控制服务')
    }, '切换命令行控制服务失败')
  }

  function onSavePort() {
    if (!isValidCliControlPort(displayedPort)) {
      void hostToast('端口需为 1024-65535 之间的整数')
      return
    }
    void runAction(async () => {
      const updated = await setCliControlPort(Number(displayedPort.trim()))
      applyCliControlStatus(updated)
      setPortDraft(null)
      void hostToast(`已保存控制端口 ${updated.port}`)
    }, '保存控制端口失败')
  }

  function onGenerateToken() {
    void runAction(async () => {
      const res = await generateCliControlToken()
      applyCliControlStatus(res.status)
      setFreshToken(res.token)
      void hostToast('已生成新的持久化控制令牌并即时生效')
    }, '生成令牌失败')
  }

  function onClearToken() {
    void runAction(async () => {
      applyCliControlStatus(await clearCliControlToken())
      setFreshToken(null)
      void hostToast('已清除控制令牌（当前仅限本机回环免密访问）')
    }, '清除令牌失败')
  }

  function onCopyToken() {
    if (!freshToken) return
    void navigator.clipboard
      .writeText(freshToken)
      .then(() => hostToast('已复制控制令牌到剪贴板'))
      .catch(() => hostToast('复制失败，请手动选中复制'))
  }

  return (
    <Box sx={theme => ({ ...panelSx(theme), display: 'flex', flexDirection: 'column', gap: 1 })}>
      <Box>
        <Typography variant="body2" sx={{ fontWeight: 700 }}>
          命令行控制服务（FastWindow CLI / fwin）
        </Typography>
        <Typography variant="caption" color="text.secondary" sx={{ display: 'block' }}>
          开启后开放本机回环 HTTP 控制面，支持正式版使用 fwin 命令行与 AI 代理管理应用、快捷命令、商店、服务配置与宿主设置。
        </Typography>
      </Box>

      <Stack direction="row" spacing={1} sx={{ alignItems: 'center', justifyContent: 'space-between', flexWrap: 'wrap' }}>
        <FormControlLabel
          sx={{ m: 0 }}
          control={
            <Switch
              checked={Boolean(status?.enabled)}
              disabled={toggleDisabled}
              onChange={event => onToggleEnabled(event.target.checked)}
              inputProps={{ 'aria-label': '命令行控制服务' }}
            />
          }
          label={status?.enabled ? '已开启' : '已关闭'}
        />
        <Chip size="small" variant="outlined" color={chip.color} label={chip.label} title={status?.error} />
      </Stack>

      <CliControlPortRow
        status={status}
        busy={busy}
        displayedPort={displayedPort}
        onChange={setPortDraft}
        onSave={onSavePort}
      />

      <CliControlTokenSection
        status={status}
        busy={busy}
        freshToken={freshToken}
        onGenerate={onGenerateToken}
        onClear={onClearToken}
        onCopy={onCopyToken}
      />

      {status?.error ? (
        <Typography variant="caption" color="error" sx={{ display: 'block' }}>
          {status.error}
        </Typography>
      ) : null}
    </Box>
  )
}
