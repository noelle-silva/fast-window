/**
 * 进程与窗口探针：端口关闭判定、进程树枚举、Win32 顶层可见窗口枚举与进程树终止。
 *
 * 只依赖 Node 标准库与本机 PowerShell（Windows 系统组件），不引入第三方包。
 * 所有 PowerShell 脚本通过 -EncodedCommand 传入，避免中文与引号在命令行解析层被改写。
 */
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import net from 'node:net'

export function isPortListening(port, { host = '127.0.0.1', timeoutMs = 1_000 } = {}) {
  return new Promise(resolve => {
    const socket = net.createConnection({ host, port })
    let settled = false
    const settle = listening => {
      if (settled) return
      settled = true
      socket.destroy()
      resolve(listening)
    }
    socket.setTimeout(timeoutMs)
    socket.once('connect', () => settle(true))
    socket.once('timeout', () => settle(false))
    socket.once('error', () => settle(false))
  })
}

export async function waitForPortClosed(port, { timeoutMs = 15_000, intervalMs = 200 } = {}) {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    if (!(await isPortListening(port))) return true
    await new Promise(resolve => setTimeout(resolve, intervalMs))
  }
  return !(await isPortListening(port))
}

function resolvePowerShell() {
  const explicit = process.env.FAST_WINDOW_POWERSHELL
  if (explicit && fs.existsSync(explicit)) return explicit
  for (const candidate of ['pwsh.exe', 'pwsh', 'powershell.exe', 'powershell']) {
    const probe = spawnSync(candidate, ['-NoProfile', '-NonInteractive', '-Command', '$PSVersionTable.PSVersion.Major'], {
      encoding: 'utf8',
      windowsHide: true,
      timeout: 15_000,
    })
    if (!probe.error && probe.status === 0) return candidate
  }
  return null
}

let cachedPowerShell = null

function powerShellPath() {
  if (cachedPowerShell === null) cachedPowerShell = resolvePowerShell() || ''
  return cachedPowerShell
}

function runPowerShell(script, { timeoutMs = 30_000 } = {}) {
  const executable = powerShellPath()
  if (!executable) throw new Error('未找到可用的 PowerShell，无法执行进程/窗口探针')
  const preamble = [
    '$ErrorActionPreference = "Stop"',
    '[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)',
    '$OutputEncoding = [System.Text.UTF8Encoding]::new($false)',
  ].join('\n')
  const encoded = Buffer.from(`${preamble}\n${script}`, 'utf16le').toString('base64')
  const result = spawnSync(
    executable,
    ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-EncodedCommand', encoded],
    { encoding: 'utf8', windowsHide: true, timeout: timeoutMs, maxBuffer: 32 * 1024 * 1024 },
  )
  if (result.error) throw new Error(`PowerShell 执行失败：${result.error.message}`)
  if (result.status !== 0) {
    throw new Error(`PowerShell 退出码 ${result.status}：${String(result.stderr || '').trim()}`)
  }
  return String(result.stdout || '').trim()
}

function parseJsonArray(text) {
  if (!text) return []
  const parsed = JSON.parse(text)
  if (Array.isArray(parsed)) return parsed
  return [parsed]
}

export function listProcesses() {
  if (process.platform !== 'win32') {
    throw new Error('进程树枚举目前仅支持 Windows')
  }
  const script = [
    '$items = Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId, Name, ExecutablePath, CommandLine',
    'ConvertTo-Json -InputObject @($items) -Compress -Depth 3',
  ].join('\n')
  return parseJsonArray(runPowerShell(script)).map(item => ({
    pid: Number(item.ProcessId),
    parentPid: Number(item.ParentProcessId),
    name: String(item.Name || ''),
    executablePath: String(item.ExecutablePath || ''),
    commandLine: String(item.CommandLine || ''),
  }))
}

/** 从根 PID 出发按父子关系收集整棵进程树（含根）。 */
export function processTree(rootPid, { processes = listProcesses() } = {}) {
  const byParent = new Map()
  for (const entry of processes) {
    if (!byParent.has(entry.parentPid)) byParent.set(entry.parentPid, [])
    byParent.get(entry.parentPid).push(entry)
  }
  const seen = new Set()
  const tree = []
  const queue = [rootPid]
  while (queue.length > 0) {
    const pid = queue.shift()
    if (seen.has(pid)) continue
    seen.add(pid)
    const entry = processes.find(item => item.pid === pid)
    if (!entry) continue
    tree.push(entry)
    for (const child of byParent.get(pid) || []) queue.push(child.pid)
  }
  return tree
}

/**
 * 枚举 Win32 顶层可见窗口。
 *
 * 判定口径：EnumWindows + IsWindowVisible，标题与所属 PID 一并带回；
 * 「目标进程树 0 个可见窗口」由调用方按 PID 过滤后断言。
 */
export function listVisibleTopLevelWindows() {
  if (process.platform !== 'win32') {
    throw new Error('Win32 窗口枚举仅支持 Windows')
  }
  const script = String.raw`
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;

public static class FwWindowProbe
{
    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr hWnd);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern int GetWindowText(IntPtr hWnd, StringBuilder lpString, int nMaxCount);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern int GetClassName(IntPtr hWnd, StringBuilder lpClassName, int nMaxCount);

    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
}
'@
$items = New-Object System.Collections.ArrayList
$callback = [FwWindowProbe+EnumWindowsProc]{
    param([IntPtr]$hWnd, [IntPtr]$lParam)
    if ([FwWindowProbe]::IsWindowVisible($hWnd)) {
        $buffer = New-Object System.Text.StringBuilder 512
        [void][FwWindowProbe]::GetWindowText($hWnd, $buffer, 512)
        $className = New-Object System.Text.StringBuilder 512
        [void][FwWindowProbe]::GetClassName($hWnd, $className, 512)
        [uint32]$processId = 0
        [void][FwWindowProbe]::GetWindowThreadProcessId($hWnd, [ref]$processId)
        [void]$items.Add([pscustomobject]@{
            handle = $hWnd.ToInt64()
            pid = $processId
            title = $buffer.ToString()
            className = $className.ToString()
        })
    }
    return $true
}
[void][FwWindowProbe]::EnumWindows($callback, [IntPtr]::Zero)
ConvertTo-Json -InputObject @($items) -Compress -Depth 3
`
  return parseJsonArray(runPowerShell(script)).map(item => ({
    handle: Number(item.handle),
    pid: Number(item.pid),
    title: String(item.title || ''),
    className: String(item.className || ''),
  }))
}

export function visibleWindowsForPids(pids) {
  const wanted = new Set([...pids].map(Number))
  return listVisibleTopLevelWindows().filter(window => wanted.has(window.pid))
}

/**
 * 已知的非宿主 UI 辅助窗口。
 *
 * 它们由宿主进程树创建、带 WS_VISIBLE 样式，但并不构成用户可见的宿主界面：
 * - `Tao Thread Event Target`：tao 的事件分发 helper，固定 15x15、位于 (0,0)；
 * - `UAC Input Indicator*`：Windows 输入指示器浮层，可能由 WebView2 的输入线程承载。
 * 真实宿主窗口（主窗口、浏览器窗口、对话框）不在此名单内，照常参与静默断言。
 */
const NON_HOST_WINDOW_CLASSES = new Set([
  'Tao Thread Event Target',
  'UAC Input Indicator',
  'UAC_InputIndicatorOverlayWnd',
])

export function isHostUiWindow(window) {
  return !NON_HOST_WINDOW_CLASSES.has(String(window.className || ''))
}

/** 只保留构成宿主界面的可见窗口；静默断言使用这一口径。 */
export function visibleHostWindowsForPids(pids) {
  return visibleWindowsForPids(pids).filter(isHostUiWindow)
}

export function terminateProcessTree(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return false
  if (process.platform === 'win32') {
    const result = spawnSync('taskkill', ['/PID', String(pid), '/T', '/F'], {
      encoding: 'utf8',
      windowsHide: true,
    })
    return result.status === 0
  }
  try {
    process.kill(pid, 'SIGKILL')
    return true
  } catch {
    return false
  }
}

export function processesMentioning(fragment) {
  const needle = String(fragment || '').toLowerCase()
  if (!needle) return []
  return listProcesses().filter(entry =>
    entry.executablePath.toLowerCase().includes(needle)
    || entry.commandLine.toLowerCase().includes(needle),
  )
}
