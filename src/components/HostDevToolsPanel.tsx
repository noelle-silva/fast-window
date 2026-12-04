import { useEffect, useState } from 'react'
import { Box, Button, Chip, CircularProgress, Stack, TextField, Typography } from '@mui/material'
import { publishHostRelease, type HostReleaseBump } from '../host/hostDevActions'
import {
  loadDevConsolePort,
  loadDevConsoleServerStatus,
  openDevConsole,
  saveDevConsolePort,
  type DevConsolePortView,
  type DevConsoleServerStatus,
} from '../devConsole/devConsoleApi'
import { IS_HOST_DEV_PROFILE } from '../hostProfile'
import { hostToast } from '../host/hostPrimitives'
import { hostButtonSx, hostTextFieldSx } from './hostUiStyles'

type HostDevToolsPanelProps = {
  panelSx: (theme: any) => any
}

const HOST_RELEASE_BUMP_COMMANDS: Array<{ bump: HostReleaseBump; label: string; description: string }> = [
  { bump: 'patch', label: 'Publish Patch', description: '修复版发布，执行 --bump patch' },
  { bump: 'minor', label: 'Publish Minor', description: '功能版发布，执行 --bump minor' },
  { bump: 'major', label: 'Publish Major', description: '大版本发布，执行 --bump major' },
]

function toast(message: string) {
  void hostToast(message)
}

function normalizeVersionInput(value: string): string {
  return value.trim()
}

export default function HostDevToolsPanel({ panelSx }: HostDevToolsPanelProps) {
  const [publishing, setPublishing] = useState(false)
  const [versionInput, setVersionInput] = useState('')
  const [openingConsole, setOpeningConsole] = useState(false)
  const [serverStatus, setServerStatus] = useState<DevConsoleServerStatus | null>(null)
  const [portView, setPortView] = useState<DevConsolePortView | null>(null)
  const [portInput, setPortInput] = useState('')
  const [savingPort, setSavingPort] = useState(false)

  useEffect(() => {
    void loadDevConsoleServerStatus()
      .then(setServerStatus)
      .catch(() => setServerStatus(null))
    void loadDevConsolePort()
      .then(view => {
        setPortView(view)
        setPortInput(String(view.port))
      })
      .catch(() => setPortView(null))
  }, [])

  if (!IS_HOST_DEV_PROFILE) return null

  const pendingPort = Number(portInput.trim())
  const portDirty = portView ? pendingPort !== portView.port : false
  const portValid =
    Number.isInteger(pendingPort) &&
    pendingPort >= 1024 &&
    pendingPort <= 65535
  // 端口由启动配置按分支指定时，宿主配置改不动它：输入与保存一起锁住，
  // 让人在面板里改一个永远不生效的值，比不给改更糟。
  const portPinned = portView?.source === 'launchConfig'

  async function savePort() {
    if (!portValid) {
      toast('端口需为 1024-65535 之间的整数')
      return
    }
    setSavingPort(true)
    try {
      const view = await saveDevConsolePort(pendingPort)
      setPortView(view)
      setPortInput(String(view.port))
      toast(`已保存端口 ${view.port}，重启宿主后生效`)
    } catch (error: any) {
      toast(String(error?.message || error || '保存端口失败'))
    } finally {
      setSavingPort(false)
    }
  }

  async function openConsole() {
    setOpeningConsole(true)
    try {
      await openDevConsole()
    } catch (error: any) {
      toast(String(error?.message || error || '打开 Dev 控制台失败'))
    } finally {
      setOpeningConsole(false)
    }
  }

  async function runPublishBump(bump: HostReleaseBump) {
    setPublishing(true)
    try {
      toast(`开始发布宿主：${bump}`)
      await publishHostRelease({ type: 'bump', bump })
      toast(`宿主发布完成：${bump}`)
    } catch (error: any) {
      toast(String(error?.message || error || '宿主发布失败'))
    } finally {
      setPublishing(false)
    }
  }

  async function runPublishVersion() {
    const version = normalizeVersionInput(versionInput)
    if (!version) {
      toast('请先输入版本号')
      return
    }
    setPublishing(true)
    try {
      toast(`开始发布宿主：${version}`)
      await publishHostRelease({ type: 'version', version })
      toast(`宿主发布完成：${version}`)
    } catch (error: any) {
      toast(String(error?.message || error || '宿主发布失败'))
    } finally {
      setPublishing(false)
    }
  }

  return (
    <Stack spacing={1.25}>
      <Box sx={panelSx}>
        <Typography variant="body2" sx={{ fontWeight: 700 }}>
          Dev 工具
        </Typography>
        <Typography variant="caption" color="text.secondary" sx={{ display: 'block' }}>
          仅 dev 宿主显示。命令会打开可见终端执行，结束后 5 秒自动关闭。
        </Typography>
      </Box>

      <Box sx={theme => ({ ...panelSx(theme), display: 'flex', flexDirection: 'column', gap: 1 })}>
        <Box>
          <Typography variant="body2" sx={{ fontWeight: 700 }}>
            Dev 控制台
          </Typography>
          <Typography variant="caption" color="text.secondary" sx={{ display: 'block' }}>
            独立窗口，输入短命令调度宿主下的应用；同时开放本地脚本入口。
          </Typography>
        </Box>

        <Stack direction="row" spacing={1} sx={{ alignItems: 'center', flexWrap: 'wrap' }}>
          <Button
            size="small"
            variant="contained"
            disabled={openingConsole}
            onClick={() => void openConsole()}
            sx={hostButtonSx}
          >
            打开 Dev 控制台
          </Button>
          <Chip
            size="small"
            variant="outlined"
            color={serverStatus?.listening ? 'success' : serverStatus?.error ? 'error' : 'default'}
            label={
              serverStatus?.listening
                ? `脚本入口 127.0.0.1:${serverStatus.port}`
                : serverStatus?.error
                  ? '脚本入口启动失败'
                  : '脚本入口未启动'
            }
            title={serverStatus?.error}
          />
        </Stack>

        <Stack direction="row" spacing={1} sx={{ alignItems: 'flex-start', flexWrap: 'wrap' }}>
          <TextField
            size="small"
            label="脚本入口端口"
            value={portInput}
            onChange={event => setPortInput(event.target.value)}
            placeholder={String(portView?.defaultPort ?? 47821)}
            disabled={savingPort || !portView || portPinned}
            error={portInput.trim() !== '' && !portValid}
            helperText={
              portPinned
                ? `由 ${portView?.launchConfigFile ?? 'launch.local.json'} 按分支指定，本面板不可改`
                : portView
                  ? `默认 ${portView.defaultPort}；fw-dev 需设为同一个值`
                  : '仅在 dev 宿主可配置'
            }
            inputProps={{ 'aria-label': 'Dev 控制台端口' }}
            sx={{ ...hostTextFieldSx, minWidth: 180 }}
          />
          <Button
            size="small"
            variant="text"
            disabled={savingPort || !portView || portPinned || !portDirty || !portValid}
            onClick={() => void savePort()}
            sx={{ ...hostButtonSx, mt: 0.25 }}
          >
            保存端口
          </Button>
        </Stack>

        {portPinned ? (
          <Typography variant="caption" color="text.secondary" sx={{ display: 'block' }}>
            要换这个分支的端口，请改启动配置里的 devConsolePort。
          </Typography>
        ) : null}

        {portView && portView.activePort && portView.activePort !== portView.port ? (
          <Typography variant="caption" color="warning.main" sx={{ display: 'block' }}>
            当前仍在 {portView.activePort} 上监听，重启宿主后切到 {portView.port}。
          </Typography>
        ) : null}
      </Box>

      <Box sx={theme => ({ ...panelSx(theme), display: 'flex', flexDirection: 'column', gap: 1 })}>
        <Box>
          <Typography variant="body2" sx={{ fontWeight: 700 }}>
            发布宿主发行版
          </Typography>
          <Typography variant="caption" color="text.secondary" sx={{ display: 'block' }}>
            执行 pnpm run host:publish，并发布 MSI 与宿主更新目录。发布前请确认 token、仓库和工作区状态。
          </Typography>
        </Box>

        <Stack direction="row" spacing={1} sx={{ flexWrap: 'wrap' }}>
          {HOST_RELEASE_BUMP_COMMANDS.map(command => (
            <Button
              key={command.bump}
              size="small"
              variant="contained"
              disabled={publishing}
              onClick={() => void runPublishBump(command.bump)}
              sx={hostButtonSx}
              aria-label={command.description}
            >
              {command.label}
            </Button>
          ))}
        </Stack>

        <Stack direction="row" spacing={1} sx={{ alignItems: 'flex-start', flexWrap: 'wrap' }}>
          <TextField
            size="small"
            label="指定版本"
            value={versionInput}
            onChange={event => setVersionInput(event.target.value)}
            placeholder="例如 1.8.3"
            disabled={publishing}
            helperText="执行 --version x.y.z"
            inputProps={{ 'aria-label': '宿主发布指定版本号' }}
            sx={{ ...hostTextFieldSx, minWidth: 180 }}
          />
          <Button
            size="small"
            variant="text"
            disabled={publishing || !normalizeVersionInput(versionInput)}
            onClick={() => void runPublishVersion()}
            sx={{ ...hostButtonSx, mt: 0.25 }}
          >
            Publish Version
          </Button>
        </Stack>

        {publishing ? (
          <Box sx={{ display: 'flex', alignItems: 'center', gap: 1 }}>
            <CircularProgress size={16} />
            <Typography variant="caption" color="text.secondary">
              宿主发布命令运行中，可在弹出的终端查看进度。
            </Typography>
          </Box>
        ) : null}
      </Box>
    </Stack>
  )
}
