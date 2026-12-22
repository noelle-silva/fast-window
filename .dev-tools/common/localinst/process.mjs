import { spawn, spawnSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'

const IS_WINDOWS = process.platform === 'win32'

export function terminateProcessTree(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return false
  if (IS_WINDOWS) {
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

export function spawnManagedProcess(command, args, { cwd, env, logFile, maxBufferChars = 256 * 1024 } = {}) {
  let logStream = null
  if (logFile) {
    fs.mkdirSync(path.dirname(logFile), { recursive: true })
    logStream = fs.createWriteStream(logFile, { flags: 'a' })
  }

  const child = spawn(command, args, {
    cwd,
    env: env ?? process.env,
    stdio: ['ignore', 'pipe', 'pipe'],
    windowsHide: true,
  })

  let stdoutBuf = ''
  let stderrBuf = ''
  let exitInfo = null
  const append = (current, chunk) => {
    const next = current + chunk
    return next.length > maxBufferChars ? next.slice(next.length - maxBufferChars) : next
  }

  child.stdout?.setEncoding('utf8')
  child.stdout?.on('data', (chunk) => {
    stdoutBuf = append(stdoutBuf, chunk)
    logStream?.write(chunk)
  })
  child.stderr?.setEncoding('utf8')
  child.stderr?.on('data', (chunk) => {
    stderrBuf = append(stderrBuf, chunk)
    logStream?.write(chunk)
  })

  const exitPromise = new Promise((resolve) => {
    child.once('error', (error) => {
      exitInfo = { code: null, signal: null, error }
      logStream?.end()
      resolve(exitInfo)
    })
    child.once('exit', (code, signal) => {
      exitInfo = { code, signal, error: null }
      logStream?.end()
      resolve(exitInfo)
    })
  })

  return {
    child,
    pid: child.pid,
    stdout() {
      return stdoutBuf
    },
    stderr() {
      return stderrBuf
    },
    exited() {
      return exitInfo !== null
    },
    exitInfo() {
      return exitInfo
    },
    async waitExit({ timeoutMs = 30_000 } = {}) {
      if (exitInfo !== null) return exitInfo
      let timer = null
      try {
        return await Promise.race([
          exitPromise,
          new Promise((_, reject) => {
            timer = setTimeout(
              () => reject(new Error(`等待进程退出超时（${timeoutMs}ms，pid=${child.pid ?? 'none'}）`)),
              timeoutMs,
            )
          }),
        ])
      } finally {
        if (timer) clearTimeout(timer)
      }
    },
    async stop({ timeoutMs = 10_000 } = {}) {
      if (exitInfo !== null) return exitInfo
      if (child.pid) {
        if (IS_WINDOWS) {
          terminateProcessTree(child.pid)
        } else {
          try {
            child.kill('SIGTERM')
          } catch {
            // Process may have already exited.
          }
          const graceful = await Promise.race([exitPromise, delay(Math.min(2_000, timeoutMs)).then(() => null)])
          if (graceful !== null) return graceful
          terminateProcessTree(child.pid)
        }
      }
      return await Promise.race([
        exitPromise,
        delay(timeoutMs).then(() => exitInfo ?? { code: null, signal: 'TIMEOUT', error: null }),
      ])
    },
  }
}

export async function waitForCondition(
  description,
  probe,
  { timeoutMs = 30_000, intervalMs = 150 } = {},
) {
  const deadline = Date.now() + timeoutMs
  let lastObservation = null
  while (Date.now() < deadline) {
    try {
      const value = await probe()
      if (value) return value
      lastObservation = value
    } catch (error) {
      lastObservation = String(error?.message || error)
    }
    await delay(intervalMs)
  }
  throw new Error(
    `等待「${description}」超时（${timeoutMs}ms）；最后状态：${JSON.stringify(lastObservation)}`,
  )
}

export async function waitForHttpJson(
  url,
  { timeoutMs = 30_000, intervalMs = 150, headers = {}, requestTimeoutMs = 5_000 } = {},
) {
  return waitForCondition(
    `HTTP JSON ${url}`,
    async () => {
      const response = await fetch(url, {
        cache: 'no-store',
        headers,
        signal: AbortSignal.timeout(requestTimeoutMs),
      })
      if (!response.ok) return null
      return await response.json()
    },
    { timeoutMs, intervalMs },
  )
}

let cachedPowerShell = null

function resolvePowerShell() {
  const explicit = process.env.FAST_WINDOW_POWERSHELL
  if (explicit && fs.existsSync(explicit)) return explicit
  for (const candidate of ['pwsh.exe', 'pwsh', 'powershell.exe', 'powershell']) {
    const probe = spawnSync(
      candidate,
      ['-NoProfile', '-NonInteractive', '-Command', '$PSVersionTable.PSVersion.Major'],
      {
        encoding: 'utf8',
        windowsHide: true,
        timeout: 15_000,
        env: process.env,
      },
    )
    if (!probe.error && probe.status === 0) return candidate
  }
  return ''
}

function powerShellPath() {
  if (cachedPowerShell === null) cachedPowerShell = resolvePowerShell()
  return cachedPowerShell
}

/**
 * Run a Windows PowerShell probe strictly using the verifier's own clean process.env
 * (NEVER an isolated sentinel HOME/USERPROFILE/APPDATA env).
 */
export function runCleanPowerShell(script, { timeoutMs = 30_000, extraEnv = {} } = {}) {
  const executable = powerShellPath()
  if (!executable) throw new Error('未找到可用的 PowerShell，无法执行 Windows 进程/窗口探针')
  const preamble = [
    '$ErrorActionPreference = "Stop"',
    '[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)',
    '$OutputEncoding = [System.Text.UTF8Encoding]::new($false)',
  ].join('\n')
  const encoded = Buffer.from(`${preamble}\n${script}`, 'utf16le').toString('base64')
  const result = spawnSync(
    executable,
    ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-EncodedCommand', encoded],
    {
      encoding: 'utf8',
      windowsHide: true,
      timeout: timeoutMs,
      maxBuffer: 32 * 1024 * 1024,
      env: { ...process.env, ...extraEnv },
    },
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
  return Array.isArray(parsed) ? parsed : [parsed]
}

export function listProcesses() {
  if (!IS_WINDOWS) throw new Error('进程树枚举目前仅支持 Windows')
  const script = [
    '$items = Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId, Name, ExecutablePath, CommandLine',
    'ConvertTo-Json -InputObject @($items) -Compress -Depth 3',
  ].join('\n')
  return parseJsonArray(runCleanPowerShell(script)).map((item) => ({
    pid: Number(item.ProcessId),
    parentPid: Number(item.ParentProcessId),
    name: String(item.Name || ''),
    executablePath: String(item.ExecutablePath || ''),
    commandLine: String(item.CommandLine || ''),
  }))
}

export function processTree(rootPid, { processes = listProcesses() } = {}) {
  const byParent = new Map()
  for (const entry of processes) {
    if (!byParent.has(entry.parentPid)) byParent.set(entry.parentPid, [])
    byParent.get(entry.parentPid).push(entry)
  }
  const seen = new Set()
  const tree = []
  const queue = [Number(rootPid)]
  while (queue.length > 0) {
    const pid = queue.shift()
    if (seen.has(pid)) continue
    seen.add(pid)
    const entry = processes.find((item) => item.pid === pid)
    if (!entry) continue
    tree.push(entry)
    for (const child of byParent.get(pid) || []) queue.push(child.pid)
  }
  return tree
}

export function processesMentioning(fragment) {
  const needle = String(fragment || '').toLowerCase()
  if (!needle) return []
  return listProcesses().filter(
    (entry) =>
      entry.executablePath.toLowerCase().includes(needle) ||
      entry.commandLine.toLowerCase().includes(needle),
  )
}

const NON_UI_WINDOW_CLASSES = new Set([
  'Tao Thread Event Target',
  'UAC Input Indicator',
  'UAC_InputIndicatorOverlayWnd',
  'IME',
  'MSCTFIME UI',
])

export function listVisibleTopLevelWindows() {
  if (!IS_WINDOWS) throw new Error('Win32 窗口枚举仅支持 Windows')
  const script = String.raw`
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;

public static class FwLocalInstWindowProbe
{
    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr hWnd, StringBuilder lpString, int nMaxCount);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassName(IntPtr hWnd, StringBuilder lpClassName, int nMaxCount);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
}
'@
$items = New-Object System.Collections.ArrayList
$callback = [FwLocalInstWindowProbe+EnumWindowsProc]{
    param([IntPtr]$hWnd, [IntPtr]$lParam)
    if ([FwLocalInstWindowProbe]::IsWindowVisible($hWnd)) {
        $buffer = New-Object System.Text.StringBuilder 512
        [void][FwLocalInstWindowProbe]::GetWindowText($hWnd, $buffer, 512)
        $className = New-Object System.Text.StringBuilder 512
        [void][FwLocalInstWindowProbe]::GetClassName($hWnd, $className, 512)
        [uint32]$processId = 0
        [void][FwLocalInstWindowProbe]::GetWindowThreadProcessId($hWnd, [ref]$processId)
        [void]$items.Add([pscustomobject]@{
            handle = $hWnd.ToInt64()
            pid = $processId
            title = $buffer.ToString()
            className = $className.ToString()
        })
    }
    return $true
}
[void][FwLocalInstWindowProbe]::EnumWindows($callback, [IntPtr]::Zero)
ConvertTo-Json -InputObject @($items) -Compress -Depth 3
`
  return parseJsonArray(runCleanPowerShell(script)).map((item) => ({
    handle: Number(item.handle),
    pid: Number(item.pid),
    title: String(item.title || ''),
    className: String(item.className || ''),
  }))
}

export function visibleHostWindowsForPids(pids) {
  const wanted = new Set([...pids].map(Number))
  return listVisibleTopLevelWindows().filter(
    (win) => wanted.has(win.pid) && !NON_UI_WINDOW_CLASSES.has(String(win.className || '')),
  )
}
